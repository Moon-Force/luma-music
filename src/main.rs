#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Luma Music v1.0-rc1 — 动态 LLM 特效本地音乐播放器
//!
//! 核心架构（v1.3）：
//! - 单进程有限专用线程：UI/Render + Audio RT(纯消费) + Audio Decode&DSP + Analysis + LLM&Cache Worker + Library Worker
//! - 统一 `DisplayList` + `cosmic-text` memmap 字体：沉浸模式（wgpu 6 槽位 HDR）与纯净模式（0 MB 显存 CPU 光栅）共享一套 UI
//! - 流式 NDJSON + State-Preserving Reconciler + `play_epoch` 1.5s 防抖 + 三层缓存 + 熔断预算护栏

mod audio;
mod cover;
mod gfx;
mod telemetry;
mod ui;
mod webview_ui;
mod win32;

use audio::{analyze_track_offline, AudioCommand, AudioEngine, AudioEvent};
use cover::{load_lyrics_for_track, load_or_cache_cover, scan_paths_for_tracks, CoverArt};
use crossbeam_channel::{unbounded, Receiver, Sender};
use gfx::{EguiRenderFrame, GfxStage, StageRenderParams};
use luma_core::{
    adjust_oklab, build_dynamic_user_prompt, compose_offline_lyric_visual, detect_lyric_motif,
    export_m3u8, find_palette, generate_local_rule_scene, lerp_oklab, lyrics_content_hash,
    parse_lrc, parse_m3u8_bytes, AlbumTheme, AppConfig, AppPaths, CacheManager, CueAction,
    CuratedPalette, DirectorMode, EnvelopeFollower, FeedbackEntry, FeedbackKind, LibraryIndex,
    LyricVisualScene, LyricsDoc, PlayQueue, PrivacyMode, QualityTier, ReplayGainMode,
    ResourceGovernor, SanitizeContext, SceneReconciler, SceneScript, SignalRecording,
    SignalSnapshot, SpringSmoother, SurfaceMode, TokenLedger, TrackAnalysis, TrackEntry,
    VisualMotif, WasapiMode, CURATED_PALETTES, PROMPT_VERSION,
};
use luma_llm::{
    check_github_latest_release, repair_ndjson_retry, run_local_llama_sidecar,
    run_multi_agent_director, stream_ndjson_direct_cancellable, CloudDirectorConfig, StreamResult,
};
use std::collections::HashSet;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use telemetry::Telemetry;
use ui::canvas_render::CanvasRenderCache;
use ui::cpu_raster::{DisplayList, DisplayRasterizer};
use ui::egui_ui::{build_egui_frame, init_egui_fonts, CoverTextureCache, EguiFrameInput, EguiFrameOutput};
use ui::{build_ui_display_list, HitZone, Rect, UiAction, UiFrameInput, WindowMode};
use webview_ui::{all_web_palettes, WebIpcEvent, WebPalette, WebUiHost};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{CursorIcon, ResizeDirection, Window, WindowId};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

struct DirectTrackJob {
    epoch: u64,
    track: TrackEntry,
    raw_lrc: String,
    lyrics: LyricsDoc,
    cover_palette: Option<&'static str>,
    custom_mood: Option<String>,
    force_regenerate: bool,
    config: AppConfig,
    api_key: Option<String>,
    max_particles: u32,
    is_prefetch: bool,
    active_lyric_hint: usize,
}

enum DirectorJob {
    DirectTrack(Box<DirectTrackJob>),
    CheckUpdates,
}

enum DirectorMsg {
    AnalysisReady {
        epoch: u64,
        analysis: TrackAnalysis,
        lyrics: LyricsDoc,
    },
    CachedSceneHit {
        epoch: u64,
        script: SceneScript,
    },
    StreamLine {
        epoch: u64,
        line: String,
    },
    StreamFinished {
        epoch: u64,
        ledger: TokenLedger,
        toast: String,
    },
    SidecarSceneReady {
        epoch: u64,
        script: SceneScript,
        toast: String,
    },
    Toast(String),
}

enum LibraryJob {
    ScanPaths(Vec<PathBuf>),
}

enum LibraryMsg {
    TracksScanned(Vec<TrackEntry>),
}

struct SmoothedSignals {
    energy: SpringSmoother,
    centroid: SpringSmoother,
    bass: EnvelopeFollower,
    mid: EnvelopeFollower,
    high: EnvelopeFollower,
    beat: EnvelopeFollower,
}

impl SmoothedSignals {
    fn new() -> Self {
        Self {
            energy: SpringSmoother::new(0.0, 28.0, 0.85),
            centroid: SpringSmoother::new(0.35, 18.0, 0.90),
            bass: EnvelopeFollower::new(0.012, 0.14),
            mid: EnvelopeFollower::new(0.018, 0.16),
            high: EnvelopeFollower::new(0.015, 0.12),
            beat: EnvelopeFollower::new(0.006, 0.22),
        }
    }

    fn snap_on_seek(&mut self, raw: &SignalSnapshot) {
        self.energy.snap_toward(raw.energy, 0.75);
        self.centroid.snap_toward(raw.centroid, 0.75);
    }

    fn step(&mut self, raw: SignalSnapshot, dt: f32, reduce_motion: bool) -> SignalSnapshot {
        let damp = if reduce_motion { 0.35 } else { 1.0 };
        SignalSnapshot {
            rms: raw.rms,
            peak: raw.peak,
            bass: self.bass.update(raw.bass * damp, dt),
            low_mid: raw.low_mid,
            mid: self.mid.update(raw.mid * damp, dt),
            high_mid: raw.high_mid,
            high: self.high.update(raw.high * damp, dt),
            energy: self.energy.update(raw.energy, dt),
            centroid: self.centroid.update(raw.centroid, dt),
            flatness: raw.flatness,
            flux: raw.flux,
            beat_pulse: raw.beat_pulse * damp,
            beat_env: self.beat.update(raw.beat_env * damp, dt),
            beat_phase: raw.beat_phase,
            bpm: raw.bpm,
            bpm_norm: raw.bpm_norm,
            beat_confidence: raw.beat_confidence,
            key_major: raw.key_major,
            chroma: raw.chroma,
            bands: raw.bands,
            segment_progress: raw.segment_progress,
            line_progress: raw.line_progress,
            word_progress: raw.word_progress,
            lyric_line_norm: raw.lyric_line_norm,
            play_time_sec: raw.play_time_sec,
        }
    }
}

struct PendingLlmDebounce {
    epoch: u64,
    ready_at: Instant,
    custom_mood: Option<String>,
    force_regenerate: bool,
}

struct LumaApp {
    paths: AppPaths,
    config: AppConfig,
    cache: Arc<CacheManager>,
    ledger: TokenLedger,
    api_key: Option<String>,
    smoke_exit_secs: Option<f32>,
    screenshot_path: Option<PathBuf>,
    cli_session_flags: bool,
    initial_inputs: Vec<PathBuf>,

    // 严格声明顺序：web_ui 与 gfx 必须在 window 之前声明，确保先释放 WebView2/DXGI 再销毁 HWND
    web_ui: Option<WebUiHost>,
    web_ipc_tx: Sender<WebIpcEvent>,
    web_ipc_rx: Receiver<WebIpcEvent>,
    cover_rev: u64,
    web_state_dirty: bool,
    last_web_state_push: Instant,
    last_web_tick_push: Instant,
    gfx: Option<GfxStage>,
    audio: Option<AudioEngine>,
    window: Option<Arc<Window>>,
    hwnd: isize,
    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    cover_cache: CoverTextureCache,
    canvas_cache: CanvasRenderCache,
    egui_wants_keyboard: bool,
    rasterizer: DisplayRasterizer,
    display_list: DisplayList,
    hit_zones: Vec<HitZone>,
    seek_bar: Rect,
    volume_bar: Rect,
    glass_rect0: Rect,
    glass_rect1: Rect,
    glass_radius0: f32,
    glass_radius1: f32,
    split_scrim: f32,
    lyrics_on_right: bool,
    ui_dirty: bool,

    // Workers
    dir_tx: Sender<DirectorJob>,
    dir_rx: Receiver<DirectorMsg>,
    prefetch_tx: Sender<DirectorJob>,
    active_epoch: Arc<AtomicU64>,
    lib_tx: Sender<LibraryJob>,
    lib_rx: Receiver<LibraryMsg>,

    // Playback & EFX state
    queue: PlayQueue,
    play_epoch: u64,
    pending_llm: Option<PendingLlmDebounce>,
    current_analysis: Option<TrackAnalysis>,
    current_lyrics: LyricsDoc,
    current_raw_lrc: String,
    current_cover: Option<CoverArt>,
    reconciler: SceneReconciler,
    current_palette: CuratedPalette,
    fired_cues: HashSet<usize>,
    cue_pulse: f32,
    burst_impulse: f32,
    active_echo: Option<(String, Instant)>,
    active_motif: VisualMotif,
    target_motif: VisualMotif,
    motif_strength: f32,
    motif_target_strength: f32,
    motif_hold_until: Option<Instant>,
    motif_locked: bool,
    last_scanned_lyric_idx: Option<usize>,
    active_visual: Option<LyricVisualScene>,
    target_visual: Option<LyricVisualScene>,
    visual_key: String,
    visual_alpha: f32,
    initial_prompt: Option<String>,
    initial_seek_ms: Option<u64>,
    sigrec_active: Option<SignalRecording>,

    // UI & Interaction state
    window_mode: WindowMode,
    minimized: bool,
    modifiers: ModifiersState,
    cursor_pos: (f32, f32),
    last_mouse_move: Instant,
    last_drag_click: Option<Instant>,
    dragging_seek: bool,
    dragging_volume: bool,
    muted: bool,
    pre_mute_volume: f32,
    controls_alpha: f32,
    cover_scale: f32,
    vinyl_angle: f32,
    lyric_scroll_pos: f32,
    show_hud: bool,
    show_ai_popover: bool,
    show_library: bool,
    show_settings: bool,
    mood_focused: bool,
    mood_text: String,
    ime_preedit: String,
    library_scroll: usize,
    toast: Option<(String, Instant)>,

    // Timing & Governor
    start_time: Instant,
    last_frame: Instant,
    last_ui_refresh: Instant,
    last_power_check: Instant,
    on_battery: bool,
    sys_reduce_motion: bool,
    governor: ResourceGovernor,
    smooth: SmoothedSignals,
    telemetry: Telemetry,
}

impl LumaApp {
    #[allow(clippy::too_many_arguments)]
    fn new(
        paths: AppPaths,
        config: AppConfig,
        initial_inputs: Vec<PathBuf>,
        smoke_exit_secs: Option<f32>,
        screenshot_path: Option<PathBuf>,
        cli_session_flags: bool,
        open_ai: bool,
        open_library: bool,
        open_settings: bool,
        start_light: bool,
        start_motif: Option<VisualMotif>,
        initial_prompt: Option<String>,
        initial_seek_ms: Option<u64>,
    ) -> Self {
        let cache = Arc::new(CacheManager::new(paths.clone(), config.cache_limit_mb));
        let ledger = TokenLedger::load(&paths.ledger_file());
        let api_key = win32::load_api_key(&paths.secrets_file());

        // 启动专职前景 LLM 导演 Worker（带原子代际抢占取消，绝不被下一曲预取堵塞）
        let (dir_tx, dir_job_rx) = unbounded::<DirectorJob>();
        let (dir_msg_tx, dir_rx) = unbounded::<DirectorMsg>();
        let active_epoch = Arc::new(AtomicU64::new(0));
        let worker_cache = Arc::clone(&cache);
        let worker_paths = paths.clone();
        let worker_epoch = Arc::clone(&active_epoch);
        let fg_tx = dir_msg_tx.clone();
        let _ = thread::Builder::new()
            .name("luma-llm-fg".into())
            .spawn(move || {
                director_worker(dir_job_rx, fg_tx, worker_cache, worker_paths, Some(worker_epoch))
            });

        // 启动独立低优先级下一曲预取 Worker（永不阻塞前台切歌与按 I 自由创作）
        let (prefetch_tx, prefetch_job_rx) = unbounded::<DirectorJob>();
        let pre_cache = Arc::clone(&cache);
        let pre_paths = paths.clone();
        let _ = thread::Builder::new()
            .name("luma-llm-prefetch".into())
            .spawn(move || {
                win32::set_current_thread_below_normal();
                director_worker(prefetch_job_rx, dir_msg_tx, pre_cache, pre_paths, None)
            });

        // 启动低优先级曲库扫描 Worker
        let (lib_tx, lib_job_rx) = unbounded::<LibraryJob>();
        let (lib_msg_tx, lib_rx) = unbounded::<LibraryMsg>();
        let lib_paths = paths.clone();
        let _ = thread::Builder::new()
            .name("luma-library-io".into())
            .spawn(move || library_worker(lib_job_rx, lib_msg_tx, lib_paths));

        let mut queue = PlayQueue::new(0x104A_2026);
        if let Some(idx) = LibraryIndex::load(&paths.library_index()) {
            // 自动过滤已删除/移动的失效临时文件路径，防止启动弹出错误提示
            let valid: Vec<TrackEntry> = idx.tracks.into_iter().filter(|t| t.path.exists()).collect();
            if !valid.is_empty() {
                queue.set_tracks(valid, 0);
            }
        }

        let mut default_scene = default_synth_scene();
        let initial_palette = if start_light {
            default_scene.theme.surface_mode = SurfaceMode::Light;
            default_scene.theme.palette.id = "paper_sumi_light".into();
            default_scene.base_layers[0].layer_type = "ink_bleed".into();
            CURATED_PALETTES[18]
        } else {
            CURATED_PALETTES[0]
        };
        let pre_vol = config.volume.max(0.2);
        let now = Instant::now();
        let (web_ipc_tx, web_ipc_rx) = unbounded::<WebIpcEvent>();
        let egui_ctx = egui::Context::default();
        init_egui_fonts(&egui_ctx);
        Self {
            paths,
            config,
            cache,
            ledger,
            api_key,
            smoke_exit_secs,
            screenshot_path,
            cli_session_flags,
            initial_inputs,
            web_ui: None,
            web_ipc_tx,
            web_ipc_rx,
            cover_rev: 0,
            web_state_dirty: true,
            last_web_state_push: now,
            last_web_tick_push: now,
            window: None,
            hwnd: 0,
            egui_ctx,
            egui_state: None,
            cover_cache: CoverTextureCache::default(),
            canvas_cache: CanvasRenderCache::default(),
            egui_wants_keyboard: false,
            gfx: None,
            audio: None,
            rasterizer: DisplayRasterizer::new(),
            display_list: DisplayList::default(),
            hit_zones: Vec::new(),
            seek_bar: Rect::default(),
            volume_bar: Rect::default(),
            glass_rect0: Rect::default(),
            glass_rect1: Rect::default(),
            glass_radius0: 20.0,
            glass_radius1: 16.0,
            split_scrim: 0.0,
            lyrics_on_right: true,
            ui_dirty: true,
            dir_tx,
            dir_rx,
            prefetch_tx,
            active_epoch,
            lib_tx,
            lib_rx,
            queue,
            play_epoch: 0,
            pending_llm: None,
            current_analysis: None,
            current_lyrics: LyricsDoc::default(),
            current_raw_lrc: String::new(),
            current_cover: None,
            reconciler: SceneReconciler::new(default_scene),
            current_palette: initial_palette,
            fired_cues: HashSet::new(),
            cue_pulse: 0.0,
            burst_impulse: 0.0,
            active_echo: None,
            active_motif: start_motif.unwrap_or(VisualMotif::Ambient),
            target_motif: start_motif.unwrap_or(VisualMotif::Ambient),
            motif_strength: if start_motif.is_some() { 0.95 } else { 0.0 },
            motif_target_strength: if start_motif.is_some() { 0.95 } else { 0.0 },
            motif_hold_until: None,
            motif_locked: start_motif.is_some(),
            last_scanned_lyric_idx: None,
            active_visual: None,
            target_visual: None,
            visual_key: String::new(),
            visual_alpha: 0.0,
            initial_prompt,
            initial_seek_ms,
            sigrec_active: None,
            window_mode: WindowMode::Immersive,
            minimized: false,
            modifiers: ModifiersState::empty(),
            cursor_pos: (0.0, 0.0),
            last_mouse_move: now,
            last_drag_click: None,
            dragging_seek: false,
            dragging_volume: false,
            muted: false,
            pre_mute_volume: pre_vol,
            controls_alpha: 1.0,
            cover_scale: 1.0,
            vinyl_angle: 0.0,
            lyric_scroll_pos: 0.0,
            show_hud: false,
            show_ai_popover: open_ai,
            show_library: open_library,
            show_settings: open_settings,
            mood_focused: false,
            mood_text: String::new(),
            ime_preedit: String::new(),
            library_scroll: 0,
            toast: None,
            start_time: now,
            last_frame: now,
            last_ui_refresh: now,
            last_power_check: now,
            on_battery: win32::is_on_battery(),
            sys_reduce_motion: win32::system_prefers_reduced_motion(),
            governor: ResourceGovernor::new(),
            smooth: SmoothedSignals::new(),
            telemetry: Telemetry::new(),
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now() + Duration::from_secs(4)));
        self.ui_dirty = true;
    }

    fn effective_reduce_motion(&self) -> bool {
        self.config
            .reduce_motion_override
            .unwrap_or(self.sys_reduce_motion)
    }

    fn prefer_light_surface(&self) -> bool {
        self.config.user_surface_pref == "light"
    }

    fn save_config(&self) {
        if !self.cli_session_flags {
            let _ = self.config.save_atomic(&self.paths.config_file());
        }
    }

    /// 规范退出流程：先等待 GPU 空闲并释放 DXGI SwapChain，再停止音频并关闭窗口。
    fn shutdown(&mut self, event_loop: &ActiveEventLoop) {
        win32::unregister_global_hotkeys(self.hwnd);
        win32::remove_tray_icon(self.hwnd);
        self.save_config();
        self.web_ui = None;
        if let Some(gfx) = self.gfx.take() {
            gfx.wait_idle_and_drop();
        }
        self.audio = None;
        self.window = None;
        event_loop.exit();
    }

    fn sync_web_cover(&mut self) {
        self.cover_rev = self.cover_rev.wrapping_add(1);
        if let Some(wu) = &self.web_ui {
            wu.update_cover(self.current_cover.as_ref());
        }
        self.web_state_dirty = true;
    }

    fn init_immersive_renderer(&mut self) {
        let Some(win) = self.window.as_ref().map(Arc::clone) else {
            return;
        };
        if self.window_mode == WindowMode::Immersive {
            if self.web_ui.is_none() {
                let wv_dir = self.paths.root.join("webview2");
                match WebUiHost::new(&win, wv_dir, self.web_ipc_tx.clone()) {
                    Ok(host) => {
                        host.update_cover(self.current_cover.as_ref());
                        self.gfx = None;
                        self.web_ui = Some(host);
                        self.web_state_dirty = true;
                        return;
                    }
                    Err(e) => {
                        eprintln!("[Luma] WebView2 初始化回退至 DX12 舞台: {e}");
                    }
                }
            } else {
                return;
            }
        }
        if self.gfx.is_none() {
            let pdir = self.paths.primitives_dir();
            match GfxStage::new(win, self.governor.tier, Some(&pdir)) {
                Ok(stage) => self.gfx = Some(stage),
                Err(e) => {
                    eprintln!("[Luma] GPU 初始化失败，自动降级纯净 CPU 渲染模式: {e}");
                    self.config.pure_mode = true;
                }
            }
        }
    }

    fn poll_web_ipc(&mut self, event_loop: &ActiveEventLoop) {
        let events: Vec<WebIpcEvent> = self.web_ipc_rx.try_iter().collect();
        for ev in events {
            match ev {
                WebIpcEvent::Ready => {
                    if let Some(wu) = &mut self.web_ui {
                        wu.ready = true;
                        wu.update_cover(self.current_cover.as_ref());
                    }
                    self.web_state_dirty = true;
                }
                WebIpcEvent::Ui(act) => {
                    self.handle_ui_action(act, event_loop);
                    self.web_state_dirty = true;
                }
                WebIpcEvent::SetVolume(v) => {
                    self.apply_volume(v);
                    self.web_state_dirty = true;
                }
                WebIpcEvent::VolumeRel(d) => {
                    self.apply_volume(self.config.volume + d);
                    self.web_state_dirty = true;
                }
                WebIpcEvent::SeekRel(delta) => {
                    if let Some(audio) = &self.audio {
                        let cur = audio.shared.audible_time_ms() as i64;
                        self.seek_to_ms((cur + delta).max(0) as u64);
                    }
                    self.web_state_dirty = true;
                }
                WebIpcEvent::SubmitMood(prompt) => {
                    self.mood_text = prompt.clone();
                    self.direct_custom_prompt(prompt);
                    self.web_state_dirty = true;
                }
                WebIpcEvent::ToggleHud => {
                    self.show_hud = !self.show_hud;
                    self.web_state_dirty = true;
                }
                WebIpcEvent::DroppedPaths(paths) => {
                    self.ingest_paths(paths);
                    self.web_state_dirty = true;
                }
            }
        }
    }

    fn push_web_state(&mut self, paused: bool, dev_name: &str) {
        if !self.web_ui.as_ref().map(|w| w.ready).unwrap_or(false) {
            return;
        }
        let cur_track = self.queue.current();
        let title = cur_track
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "Nocturne in Glass".into());
        let artist = cur_track
            .map(|t| t.artist.clone())
            .unwrap_or_else(|| "Luma Built-in Ambient Synth".into());
        let fmt_badge = cur_track
            .map(|t| t.format_label.clone())
            .unwrap_or_else(|| "SYNTH · 48kHz".into());
        let dur_ms = cur_track.map(|t| t.duration_ms).unwrap_or(0);
        let lyrics: Vec<serde_json::Value> = self
            .current_lyrics
            .clean_lines_rich()
            .into_iter()
            .map(|(idx, time_ms, text, tr)| {
                serde_json::json!({
                    "idx": idx,
                    "time_ms": time_ms,
                    "text": text,
                    "translation": tr,
                })
            })
            .collect();
        let storyboard: Vec<serde_json::Value> = self
            .reconciler
            .scene
            .lyric_visuals
            .iter()
            .map(|v| {
                let is_active = self
                    .active_visual
                    .as_ref()
                    .map(|a| a.from_line == v.from_line && a.title == v.title)
                    .unwrap_or(false);
                let has_html = v
                    .elements
                    .iter()
                    .any(|e| matches!(e, luma_core::CanvasElement::HtmlScene { .. }));
                let seek_ms = self.current_lyrics.lines.get(v.from_line).map(|l| l.time_ms);
                serde_json::json!({
                    "from_line": v.from_line,
                    "to_line": v.to_line,
                    "title": v.title,
                    "active": is_active,
                    "has_html": has_html,
                    "seek_ms": seek_ms,
                })
            })
            .collect();
        let queue_items: Vec<serde_json::Value> = self
            .queue
            .tracks
            .iter()
            .map(|t| {
                serde_json::json!({
                    "title": t.title,
                    "artist": t.artist,
                    "duration_ms": t.duration_ms,
                })
            })
            .collect();
        let bg_type = self
            .reconciler
            .scene
            .base_layers
            .first()
            .map(|l| l.layer_type.as_str())
            .unwrap_or("aurora_field");
        let open_dialog = if self.show_ai_popover {
            self.show_ai_popover = false;
            Some("ai")
        } else if self.show_library {
            self.show_library = false;
            Some("queue")
        } else if self.show_settings {
            self.show_settings = false;
            Some("settings")
        } else {
            None
        };
        let av_off = self.config.av_offset_for(dev_name);
        let payload = serde_json::json!({
            "title": title,
            "artist": artist,
            "format_badge": fmt_badge,
            "rationale": self.reconciler.scene.theme.rationale,
            "duration_ms": dur_ms,
            "paused": paused,
            "muted": self.muted,
            "volume": self.config.volume,
            "has_cover": self.current_cover.is_some(),
            "cover_rev": self.cover_rev,
            "palette": WebPalette::from_palette(&self.current_palette),
            "palettes": all_web_palettes(),
            "bg_type": bg_type,
            "visual_key": self.visual_key,
            "active_visual": self.active_visual,
            "storyboard": storyboard,
            "lyrics": lyrics,
            "queue": queue_items,
            "queue_idx": self.queue.current_track_index().unwrap_or(0),
            "toast": self.toast.as_ref().map(|(s, _)| s.as_str()),
            "show_hud": self.show_hud,
            "open_dialog": open_dialog,
            "reduce_motion": self.effective_reduce_motion(),
            "director_mode": format!("{:?}", self.config.director_mode),
            "privacy_mode": format!("{:?}", self.config.privacy_mode),
            "surface_pref": self.config.user_surface_pref,
            "replaygain": format!("{:?}", self.config.replaygain_mode),
            "wasapi": format!("{:?}", self.config.wasapi_mode),
            "lyric_offset_ms": self.config.lyric_offset_ms,
            "av_offset_ms": av_off,
            "device_name": dev_name,
            "today_tracks": self.ledger.today_tracks,
            "daily_budget": self.config.daily_track_budget,
            "kv_hit_pct": self.ledger.cache_hit_ratio() * 100.0,
            "total_cached_tok": self.ledger.total_cached_tokens,
            "total_prompt_tok": self.ledger.total_prompt_tokens,
        });
        if let Some(wu) = &self.web_ui {
            wu.push_state(&payload);
        }
    }

    /// 切换或加载队列中的当前曲目（0ms 本地规则保底 + 1.5s 防抖触发云端流式导演 + 预加载下一首 Gapless）。
    fn play_current_track(&mut self, force_regenerate: bool, custom_mood: Option<String>) {
        let Some(track) = self.queue.current().cloned() else {
            return;
        };
        self.play_epoch += 1;
        let epoch = self.play_epoch;
        self.active_epoch.store(epoch, Ordering::Release);
        self.fired_cues.clear();
        self.active_echo = None;
        self.cue_pulse = 0.0;
        self.burst_impulse = 0.0;
        self.last_scanned_lyric_idx = None;
        if !self.motif_locked {
            self.target_motif = VisualMotif::Ambient;
            self.motif_target_strength = 0.0;
            self.motif_hold_until = None;
        }

        // 1. 读分析缓存（若有）并启动播放
        let cached_ana = self.cache.load_analysis(&track.track_id);
        let approx_lufs = cached_ana.as_ref().map(|a| a.approx_lufs);
        if let Some(audio) = &self.audio {
            audio.send(AudioCommand::LoadTrack {
                track: track.clone(),
                approx_lufs,
                rg_mode: self.config.replaygain_mode,
                preamp_db: self.config.replaygain_preamp_db,
            });
            // 预加载下一首实现采样栅栏无缝切歌（Gapless）
            if let Some(next_tr) = self.queue.peek_next().cloned() {
                let next_lufs = self.cache.load_analysis(&next_tr.track_id).map(|a| a.approx_lufs);
                audio.send(AudioCommand::PreloadNext {
                    track: next_tr,
                    approx_lufs: next_lufs,
                    rg_mode: self.config.replaygain_mode,
                    preamp_db: self.config.replaygain_preamp_db,
                });
            }
        }

        // 2. 加载封面缩略图与歌词
        self.current_cover = load_or_cache_cover(&track, &self.paths.cache_covers_dir());
        self.sync_web_cover();
        let onsets = cached_ana
            .as_ref()
            .map(|a| a.onset_times_ms.as_slice())
            .unwrap_or(&[]);
        let (lyrics, raw_lrc) = load_lyrics_for_track(&track, onsets);
        self.current_lyrics = lyrics;
        self.current_raw_lrc = raw_lrc;
        self.current_analysis = cached_ana.clone();

        // 3. 场景 0ms 零等待接管：优先命中缓存，否则本地规则导演立即接管
        let lhash = lyrics_content_hash(&self.current_raw_lrc);
        let cover_hint = self.current_cover.as_ref().map(|c| c.palette_hint);
        if !force_regenerate && custom_mood.is_none() && !self.prefer_light_surface() {
            if let Some(cached_scene) = self.cache.load_best_scene(&track.track_id, &lhash) {
                self.reconciler = SceneReconciler::new(cached_scene);
                self.ui_dirty = true;
                self.schedule_next_prefetch();
                return;
            }
        }

        let fallback_ana = cached_ana.unwrap_or_else(|| TrackAnalysis {
            version: luma_core::ANALYZER_VERSION,
            track_id: track.track_id.clone(),
            duration_ms: track.duration_ms.max(60_000),
            bpm: 100.0,
            beat_confidence: 0.65,
            approx_lufs: -16.0,
            avg_centroid: 0.4,
            key_name: "A minor".into(),
            key_major: 0.45,
            avg_chroma: [0.2; 12],
            energy_curve: vec![0.4; 20],
            beat_times_ms: vec![],
            onset_times_ms: vec![],
            segments: vec![],
        });

        let baseline = if self.config.director_mode == DirectorMode::ManualPreset {
            let mut s = generate_local_rule_scene(
                &track,
                &fallback_ana,
                &self.current_lyrics,
                Some(&self.config.manual_palette_id),
                self.prefer_light_surface(),
            );
            s.source = "Manual Preset".into();
            s
        } else {
            generate_local_rule_scene(
                &track,
                &fallback_ana,
                &self.current_lyrics,
                cover_hint,
                self.prefer_light_surface(),
            )
        };
        self.reconciler = SceneReconciler::new(baseline);
        self.ui_dirty = true;

        // 4. 紧凑 450ms 防抖（手动重编或灵感输入 20ms 立即出发，既防快速连切烧 Token 又砍掉 1s+ 等待）
        let delay = if force_regenerate || custom_mood.is_some() {
            Duration::from_millis(20)
        } else {
            Duration::from_millis(450)
        };
        self.pending_llm = Some(PendingLlmDebounce {
            epoch,
            ready_at: Instant::now() + delay,
            custom_mood,
            force_regenerate,
        });
    }

    /// 开放式实时 AI 构图（支持有曲目或无曲目的内置合成器演示：立即流式调用 DeepSeek 组合 SVG / 粒子舞台！）
    fn direct_custom_prompt(&mut self, mood: String) {
        let trimmed = mood.trim().to_string();
        if self.api_key.is_none() {
            self.set_toast("未配置 API Key，请先用 --set-api-key 配置 DeepSeek Key");
            return;
        }
        if self.config.privacy_mode == PrivacyMode::Offline {
            self.set_toast("当前为离线隐私模式，请先在设置中切换为 Full / Redacted");
            return;
        }
        // 用户明确点击“让 AI 现场构图”或提交灵感时，自动切回 AutoLlm 引擎确保即时生效
        if matches!(self.config.director_mode, DirectorMode::LocalRule | DirectorMode::ManualPreset) {
            self.config.director_mode = DirectorMode::AutoLlm;
            self.save_config();
        }
        if self.queue.current().is_some() {
            self.play_current_track(true, if trimmed.is_empty() { None } else { Some(trimmed) });
            self.set_toast("AI 正在结合当前歌曲与你的灵感现场构图...");
            return;
        }
        // 内置合成器演示也可以直接实时调用 DeepSeek 画纸船/蓝鲸/摩天轮/任何画面！
        self.play_epoch += 1;
        let epoch = self.play_epoch;
        self.active_epoch.store(epoch, Ordering::Release);
        let synth_track = TrackEntry {
            track_id: "synth-demo".into(),
            path: PathBuf::from("synth://nocturne-in-glass"),
            title: if trimmed.is_empty() {
                "Nocturne in Glass".into()
            } else {
                trimmed.chars().take(18).collect()
            },
            artist: "Luma Intelligent Stage".into(),
            album: String::new(),
            album_artist: None,
            genre: Some("Ambient".into()),
            year: None,
            duration_ms: 180_000,
            sample_rate: 48_000,
            channels: 2,
            format_label: "SYNTH · 48kHz".into(),
            cue_start_ms: None,
            cue_end_ms: None,
            rg_track_gain_db: None,
            rg_track_peak: None,
            rg_album_gain_db: None,
            rg_album_peak: None,
        };
        let _ = self.dir_tx.send(DirectorJob::DirectTrack(Box::new(DirectTrackJob {
            epoch,
            track: synth_track,
            raw_lrc: String::new(),
            lyrics: LyricsDoc::default(),
            cover_palette: None,
            custom_mood: if trimmed.is_empty() {
                Some("夜空极光与漂浮几何光环".into())
            } else {
                Some(trimmed)
            },
            force_regenerate: true,
            config: self.config.clone(),
            api_key: self.api_key.clone(),
            max_particles: self.governor.tier.max_particles(),
            is_prefetch: false,
            active_lyric_hint: 0,
        })));
        self.set_toast("AI 正在自由组合矢量原语并流式绘制...");
    }

    fn schedule_next_prefetch(&self) {
        if !self.config.prefetch_next
            || self.config.privacy_mode == PrivacyMode::Offline
            || self.config.director_mode != DirectorMode::AutoLlm
            || self.api_key.is_none()
        {
            return;
        }
        let Some(next_tr) = self.queue.peek_next().cloned() else { return };
        let (lyrics, raw_lrc) = load_lyrics_for_track(&next_tr, &[]);
        let lhash = lyrics_content_hash(&raw_lrc);
        if self.cache.load_best_scene(&next_tr.track_id, &lhash).is_some() {
            return;
        }
        let _ = self.prefetch_tx.send(DirectorJob::DirectTrack(Box::new(DirectTrackJob {
            epoch: 0, // 独立后台预取线程执行，绝不阻塞前台实时流
            track: next_tr,
            raw_lrc,
            lyrics,
            cover_palette: None,
            custom_mood: None,
            force_regenerate: false,
            config: self.config.clone(),
            api_key: self.api_key.clone(),
            max_particles: self.governor.tier.max_particles(),
            is_prefetch: true,
            active_lyric_hint: 0,
        })));
    }

    /// 切换纯净模式：开启时彻底销毁 wgpu GPU 设备（0 MB 显存）并暂停实时 FFT（0% CPU）！
    fn toggle_pure_mode(&mut self) {
        self.config.pure_mode = !self.config.pure_mode;
        self.save_config();
        if let Some(audio) = &self.audio {
            audio
                .shared
                .fft_enabled
                .store(!self.config.pure_mode && !self.minimized, Ordering::Relaxed);
        }
        if self.config.pure_mode {
            self.web_ui = None; // 彻底销毁 WebView2 实例释放渲染子进程内存
            self.gfx = None; // 销毁 DX12 Device 与全部离屏纹理，归还显存与驱动常驻内存
            self.set_toast("已进入纯净模式（WebView2 与 GPU 已释放 · 0 MB 显存）");
        } else {
            self.init_immersive_renderer();
            if !self.config.pure_mode {
                self.set_toast("已恢复沉浸 HTML / 动态视觉舞台");
            }
        }
        self.ui_dirty = true;
        self.web_state_dirty = true;
    }

    fn toggle_window_mode(&mut self, target: WindowMode) {
        self.window_mode = if self.window_mode == target {
            WindowMode::Immersive
        } else {
            target
        };
        if let Some(win) = &self.window {
            match self.window_mode {
                WindowMode::Immersive => {
                    let _ = win.request_inner_size(LogicalSize::new(1180.0, 740.0));
                    win.set_decorations(false);
                    win32::set_window_overlay_flags(self.hwnd, false, false);
                    win32::apply_dwm_style(self.hwnd, self.current_palette.surface == SurfaceMode::Dark, false);
                }
                WindowMode::MiniBar => {
                    self.web_ui = None;
                    let _ = win.request_inner_size(LogicalSize::new(400.0, 84.0));
                    win.set_decorations(false);
                    win32::set_window_overlay_flags(self.hwnd, true, false);
                    win32::apply_dwm_style(self.hwnd, self.current_palette.surface == SurfaceMode::Dark, true);
                }
                WindowMode::DesktopLyrics => {
                    self.web_ui = None;
                    let _ = win.request_inner_size(LogicalSize::new(780.0, 96.0));
                    win.set_decorations(false);
                    win32::set_window_overlay_flags(self.hwnd, true, false);
                    self.set_toast("桌面歌词模式（再按 T 返回主界面）");
                }
            }
        }
        if !self.config.pure_mode {
            self.init_immersive_renderer();
        }
        self.ui_dirty = true;
        self.web_state_dirty = true;
    }

    fn seek_to_ms(&mut self, target_ms: u64) {
        if let Some(audio) = &self.audio {
            audio.send(AudioCommand::SeekMs(target_ms));
            let raw = audio.shared.snapshot();
            self.smooth.snap_on_seek(&raw);
        }
        self.fired_cues.clear();
        self.cue_pulse = 0.0;
        self.last_scanned_lyric_idx = None;
        self.ui_dirty = true;
    }

    fn apply_volume(&mut self, vol: f32) {
        let v = vol.clamp(0.0, 1.0);
        self.muted = v <= 0.001;
        if v > 0.001 {
            self.pre_mute_volume = v;
        }
        self.config.volume = v;
        if let Some(audio) = &self.audio {
            audio.send(AudioCommand::SetVolume(v));
        }
        self.save_config();
        self.ui_dirty = true;
    }

    fn resize_edge_at(&self, mx: f32, my: f32) -> Option<ResizeDirection> {
        if self.window_mode != WindowMode::Immersive {
            return None;
        }
        let w = self.rasterizer.width as f32;
        let h = self.rasterizer.height as f32;
        let m = 7.0;
        let left = mx <= m;
        let right = mx >= w - m;
        let top = my <= m;
        let bottom = my >= h - m;
        match (left, right, top, bottom) {
            (true, _, true, _) => Some(ResizeDirection::NorthWest),
            (_, true, true, _) => Some(ResizeDirection::NorthEast),
            (true, _, _, true) => Some(ResizeDirection::SouthWest),
            (_, true, _, true) => Some(ResizeDirection::SouthEast),
            (true, _, _, _) => Some(ResizeDirection::West),
            (_, true, _, _) => Some(ResizeDirection::East),
            (_, _, true, _) => Some(ResizeDirection::North),
            (_, _, _, true) => Some(ResizeDirection::South),
            _ => None,
        }
    }

    fn handle_ui_action(&mut self, action: UiAction, event_loop: &ActiveEventLoop) {
        match action {
            UiAction::TogglePlay => {
                if let Some(audio) = &self.audio {
                    audio.send(AudioCommand::TogglePause);
                }
            }
            UiAction::PrevTrack => {
                if self.queue.previous().is_some() {
                    self.play_current_track(false, None);
                }
            }
            UiAction::NextTrack => {
                if self.queue.advance().is_some() {
                    self.play_current_track(false, None);
                }
            }
            UiAction::CyclePlayMode => {
                let next = self.queue.mode.next();
                self.queue.set_mode(next);
                self.set_toast(format!("播放模式: {}", next.label()));
            }
            UiAction::SeekMs(target_ms) => self.seek_to_ms(target_ms),
            UiAction::ToggleMute => {
                if self.muted || self.config.volume <= 0.005 {
                    let restore = self.pre_mute_volume.clamp(0.15, 1.0);
                    self.apply_volume(restore);
                } else {
                    self.pre_mute_volume = self.config.volume;
                    self.muted = true;
                    if let Some(audio) = &self.audio {
                        audio.send(AudioCommand::SetVolume(0.0));
                    }
                }
            }
            UiAction::OpenFiles => {
                let files = win32::pick_audio_files();
                if !files.is_empty() {
                    self.ingest_paths(files);
                }
            }
            UiAction::OpenFolder => {
                if let Some(dir) = win32::pick_music_folder() {
                    self.ingest_paths(vec![dir]);
                }
            }
            UiAction::TogglePureMode => self.toggle_pure_mode(),
            UiAction::ToggleMiniBar => {
                self.show_ai_popover = false;
                self.show_library = false;
                self.show_settings = false;
                self.toggle_window_mode(WindowMode::MiniBar);
            }
            UiAction::ToggleDesktopLyrics => {
                self.show_ai_popover = false;
                self.show_library = false;
                self.show_settings = false;
                self.config.desktop_lyrics = !self.config.desktop_lyrics;
                self.toggle_window_mode(WindowMode::DesktopLyrics);
            }
            UiAction::ToggleAiPopover => {
                self.show_ai_popover = !self.show_ai_popover;
                if self.show_ai_popover {
                    self.show_library = false;
                    self.show_settings = false;
                } else {
                    self.mood_focused = false;
                    if let Some(win) = &self.window {
                        win.set_ime_allowed(false);
                    }
                }
            }
            UiAction::ToggleLibraryDrawer => {
                self.show_library = !self.show_library;
                if self.show_library {
                    self.show_settings = false;
                    self.show_ai_popover = false;
                    self.mood_focused = false;
                }
            }
            UiAction::ToggleSettingsDrawer => {
                self.show_settings = !self.show_settings;
                if self.show_settings {
                    self.show_library = false;
                    self.show_ai_popover = false;
                    self.mood_focused = false;
                }
            }
            UiAction::FocusMoodInput => {
                self.show_ai_popover = true;
                self.show_library = false;
                self.show_settings = false;
                self.mood_focused = true;
                if let Some(win) = &self.window {
                    win.set_ime_allowed(true);
                }
            }
            UiAction::PreviewPalette(idx) => {
                if let Some(pal) = CURATED_PALETTES.get(idx) {
                    self.reconciler.scene.theme.palette.id = pal.id.into();
                    self.reconciler.scene.theme.surface_mode = pal.surface;
                    for v in &mut self.reconciler.scene.lyric_visuals {
                        v.palette_id = None;
                    }
                    if let Some(av) = &mut self.active_visual {
                        av.palette_id = None;
                    }
                    if pal.surface == SurfaceMode::Light {
                        if let Some(bg) = self.reconciler.scene.base_layers.first_mut() {
                            bg.layer_type = "ink_bleed".into();
                        }
                    }
                    self.web_state_dirty = true;
                    self.set_toast(format!("预览色板: {}", pal.name));
                }
            }
            UiAction::PreviewMotif(m) => {
                if self.motif_locked && self.target_motif == m {
                    self.motif_locked = false;
                    self.target_motif = VisualMotif::Ambient;
                    self.motif_target_strength = 0.0;
                    self.last_scanned_lyric_idx = None;
                    self.set_toast("已恢复自动随歌词切换画面意象");
                } else {
                    self.motif_locked = true;
                    self.target_motif = m;
                    self.motif_target_strength = 0.96;
                    self.set_toast(format!("意象画面预览：{}（再点恢复自动）", m.label_zh()));
                }
            }
            UiAction::RegenerateLlm => {
                let mood = self.mood_text.trim().to_string();
                self.mood_focused = false;
                if let Some(win) = &self.window {
                    win.set_ime_allowed(false);
                }
                self.direct_custom_prompt(mood);
            }
            UiAction::Feedback(kind) => {
                let tid = self
                    .queue
                    .current()
                    .map(|t| t.track_id.clone())
                    .unwrap_or_else(|| "synth".into());
                let entry = FeedbackEntry {
                    unix_secs: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0),
                    track_id: tid.clone(),
                    palette_id: self.reconciler.scene.theme.palette.id.clone(),
                    kind,
                };
                self.cache.append_feedback(&entry);
                let lhash = lyrics_content_hash(&self.current_raw_lrc);
                let delta = match kind {
                    FeedbackKind::Like => 1,
                    FeedbackKind::Dislike | FeedbackKind::TooFlashy => -1,
                    FeedbackKind::TooPlain => 0,
                };
                if delta != 0 {
                    self.cache.rate_latest_scene(&tid, &lhash, delta);
                }
                if kind == FeedbackKind::TooFlashy {
                    self.config.reduce_motion_override = Some(true);
                    self.save_config();
                    self.set_toast("已记录「太闪」并柔和动效增益");
                } else {
                    self.set_toast(format!("已记录反馈: {kind:?}（将优化后续 AI 编排）"));
                }
            }
            UiAction::PlayTrackIndex(idx) => {
                if self.queue.jump_to_track(idx).is_some() {
                    self.play_current_track(false, None);
                }
            }
            UiAction::CyclePrivacyMode => {
                self.config.privacy_mode = match self.config.privacy_mode {
                    PrivacyMode::Full => PrivacyMode::Redacted,
                    PrivacyMode::Redacted => PrivacyMode::Offline,
                    PrivacyMode::Offline => PrivacyMode::Full,
                };
                self.save_config();
                self.set_toast(format!("隐私模式: {:?}", self.config.privacy_mode));
            }
            UiAction::CycleDirectorMode => {
                self.config.director_mode = match self.config.director_mode {
                    DirectorMode::AutoLlm => DirectorMode::LocalRule,
                    DirectorMode::LocalRule => DirectorMode::LocalSidecar,
                    DirectorMode::LocalSidecar => DirectorMode::ManualPreset,
                    DirectorMode::ManualPreset => DirectorMode::AutoLlm,
                };
                self.save_config();
                self.set_toast(format!("导演模式: {:?}", self.config.director_mode));
            }
            UiAction::CycleReplayGain => {
                self.config.replaygain_mode = match self.config.replaygain_mode {
                    ReplayGainMode::Track => ReplayGainMode::Album,
                    ReplayGainMode::Album => ReplayGainMode::Off,
                    ReplayGainMode::Off => ReplayGainMode::Track,
                };
                self.save_config();
                self.set_toast(format!("ReplayGain: {:?}", self.config.replaygain_mode));
            }
            UiAction::CycleWasapiMode => {
                self.config.wasapi_mode = match self.config.wasapi_mode {
                    WasapiMode::Shared => {
                        if let Some(audio) = &self.audio {
                            let sr = self
                                .queue
                                .current()
                                .map(|t| t.sample_rate)
                                .unwrap_or(48_000);
                            match audio.probe_wasapi_exclusive(sr) {
                                Ok(msg) => self.set_toast(msg),
                                Err(err) => self.set_toast(format!("独占探测失败，保持共享: {err}")),
                            }
                        }
                        WasapiMode::Exclusive
                    }
                    WasapiMode::Exclusive => {
                        if let Some(audio) = &self.audio {
                            audio.shared.exclusive_active.store(false, Ordering::Relaxed);
                            audio.shared.device_latency_ms.store(22, Ordering::Relaxed);
                        }
                        self.set_toast("WASAPI 共享模式");
                        WasapiMode::Shared
                    }
                };
                self.save_config();
            }
            UiAction::AdjustLyricOffset(delta) => {
                self.config.lyric_offset_ms = (self.config.lyric_offset_ms + delta).clamp(-5000, 5000);
                self.save_config();
                self.set_toast(format!("歌词偏移: {:+}ms", self.config.lyric_offset_ms));
            }
            UiAction::AdjustAvOffset(delta) => {
                let dev = self
                    .audio
                    .as_ref()
                    .map(|a| a.shared.device_name())
                    .unwrap_or_else(|| "Default".into());
                let cur = self.config.av_offset_for(&dev);
                let next = (cur + delta).clamp(-500, 500);
                self.config.device_av_offset_ms.insert(dev, next);
                if let Some(audio) = &self.audio {
                    audio.shared.av_offset_ms.store(next, Ordering::Relaxed);
                }
                self.save_config();
                self.set_toast(format!("设备音画偏移: {:+}ms", next));
            }
            UiAction::StartClickCalibrator => {
                if let Some(audio) = &self.audio {
                    audio.send(AudioCommand::StartClickCalibrator);
                }
                self.set_toast("10 秒蓝牙 Click 对拍校准已启动，用 [ / ] 微调偏移");
            }
            UiAction::ToggleReduceMotion => {
                let next = !self.effective_reduce_motion();
                self.config.reduce_motion_override = Some(next);
                self.save_config();
                self.set_toast(if next { "已开启减少动态效果" } else { "已恢复标准动态效果" });
            }
            UiAction::ToggleSurfacePref => {
                self.config.user_surface_pref = match self.config.user_surface_pref.as_str() {
                    "auto" => "light".into(),
                    "light" => "dark".into(),
                    _ => "auto".into(),
                };
                self.save_config();
                self.set_toast(format!("画布极性偏好: {}", self.config.user_surface_pref));
            }
            UiAction::CycleQualityLock => {
                self.governor.locked_tier = match self.governor.locked_tier {
                    None => Some(QualityTier::L3Ultra),
                    Some(QualityTier::L3Ultra) => Some(QualityTier::L2Balanced),
                    Some(QualityTier::L2Balanced) => Some(QualityTier::L1Saver),
                    Some(QualityTier::L1Saver) => Some(QualityTier::L0Ambient),
                    Some(QualityTier::L0Ambient) => None,
                };
                if let Some(t) = self.governor.locked_tier {
                    self.governor.tier = t;
                    self.set_toast(format!("锁定画质档位: {}", t.label()));
                } else {
                    self.set_toast("画质档位: 自动弹性治理");
                }
            }
            UiAction::ExportM3u8 => {
                let entries: Vec<(String, u64, PathBuf)> = self
                    .queue
                    .tracks
                    .iter()
                    .map(|t| (format!("{} - {}", t.artist, t.title), t.duration_ms, t.path.clone()))
                    .collect();
                let out_path = self.paths.root.join("playlist_export.m3u8");
                let _ = fs::create_dir_all(&self.paths.root);
                if fs::write(&out_path, export_m3u8(&entries)).is_ok() {
                    self.set_toast(format!("已导出 M3U8: {}", out_path.display()));
                }
            }
            UiAction::CheckUpdates => {
                let _ = self.dir_tx.send(DirectorJob::CheckUpdates);
                self.set_toast("正在手动检查新版本...");
            }
            UiAction::WindowMinimize => {
                if let Some(w) = &self.window {
                    w.set_minimized(true);
                }
            }
            UiAction::WindowToggleMaximize => {
                if let Some(w) = &self.window {
                    w.set_maximized(!w.is_maximized());
                }
            }
            UiAction::WindowClose => {
                self.shutdown(event_loop);
            }
            UiAction::DragWindow => {
                let now = Instant::now();
                let is_dbl = self
                    .last_drag_click
                    .map(|t| now.duration_since(t) < Duration::from_millis(320))
                    .unwrap_or(false);
                if is_dbl && self.window_mode == WindowMode::Immersive {
                    self.last_drag_click = None;
                    if let Some(w) = &self.window {
                        w.set_maximized(!w.is_maximized());
                    }
                } else {
                    self.last_drag_click = Some(now);
                    if let Some(w) = &self.window {
                        let _ = w.drag_window();
                    }
                }
            }
        }
        self.ui_dirty = true;
    }

    fn ingest_paths(&mut self, paths: Vec<PathBuf>) {
        // 先展开 M3U8 歌单
        let mut expanded = Vec::new();
        for p in paths {
            let is_m3u = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("m3u8") || e.eq_ignore_ascii_case("m3u"))
                .unwrap_or(false);
            if is_m3u {
                if let Ok(bytes) = fs::read(&p) {
                    expanded.extend(parse_m3u8_bytes(&bytes, &p));
                }
            } else {
                expanded.push(p);
            }
        }
        if !expanded.is_empty() {
            let _ = self.lib_tx.send(LibraryJob::ScanPaths(expanded));
            self.set_toast("后台正在扫描音轨与 CUE 分轨...");
        }
    }

    fn poll_background_messages(&mut self) {
        // 1. 音频热插拔恢复与 Gapless 边界事件
        let mut recovered_dev: Option<String> = None;
        let mut audio_events: Vec<AudioEvent> = Vec::new();
        if let Some(audio) = &mut self.audio {
            if let Some(dev) = audio.poll_device_recovery() {
                let off = self.config.av_offset_for(&dev);
                audio.shared.av_offset_ms.store(off, Ordering::Relaxed);
                recovered_dev = Some(dev);
            }
            audio_events = audio.event_rx.try_iter().collect();
        }
        if let Some(dev) = recovered_dev {
            self.set_toast(format!("音频设备已热切换并恢复: {dev}"));
        }
        for ev in audio_events {
            match ev {
                AudioEvent::TrackAdvanced(next_tid) => {
                    if let Some(pos) = self.queue.tracks.iter().position(|t| t.track_id == next_tid) {
                        self.queue.jump_to_track(pos);
                        self.play_epoch += 1;
                        self.fired_cues.clear();
                        if let Some(tr) = self.queue.current().cloned() {
                            let (lyr, raw) = load_lyrics_for_track(&tr, &[]);
                            self.current_lyrics = lyr;
                            self.current_raw_lrc = raw;
                            self.current_cover =
                                load_or_cache_cover(&tr, &self.paths.cache_covers_dir());
                            self.sync_web_cover();
                            let lh = lyrics_content_hash(&self.current_raw_lrc);
                            if let Some(sc) = self.cache.load_best_scene(&tr.track_id, &lh) {
                                self.reconciler = SceneReconciler::new(sc);
                            }
                        }
                        self.schedule_next_prefetch();
                        self.ui_dirty = true;
                    }
                }
                AudioEvent::TrackEnded => {
                    if self.queue.advance().is_some() {
                        self.play_current_track(false, None);
                    }
                }
                AudioEvent::Error(err) => self.set_toast(err),
            }
        }

        // 2. 1.5s 防抖到期，正式向 LLM & Cache Worker 派发精分析与流式导演任务
        if let Some(pend) = self.pending_llm.as_ref() {
            if Instant::now() >= pend.ready_at {
                if let Some(p) = self.pending_llm.take() {
                    if p.epoch == self.play_epoch {
                        if let Some(track) = self.queue.current().cloned() {
                            let cur_pos = self
                                .audio
                                .as_ref()
                                .map(|a| a.shared.audible_time_ms())
                                .unwrap_or(0);
                            let active_hint = self
                                .current_lyrics
                                .query(cur_pos, self.config.lyric_offset_ms)
                                .0
                                .unwrap_or(0);
                            let _ = self.dir_tx.send(DirectorJob::DirectTrack(Box::new(
                                DirectTrackJob {
                                    epoch: p.epoch,
                                    track,
                                    raw_lrc: self.current_raw_lrc.clone(),
                                    lyrics: self.current_lyrics.clone(),
                                    cover_palette: self.current_cover.as_ref().map(|c| c.palette_hint),
                                    custom_mood: p.custom_mood,
                                    force_regenerate: p.force_regenerate,
                                    config: self.config.clone(),
                                    api_key: self.api_key.clone(),
                                    max_particles: self.governor.tier.max_particles(),
                                    is_prefetch: false,
                                    active_lyric_hint: active_hint,
                                },
                            )));
                        }
                    }
                }
            }
        }

        // 3. 消费 LLM & Cache Worker 回传的流式 NDJSON 与分析结果
        let dmsgs: Vec<DirectorMsg> = self.dir_rx.try_iter().collect();
        for msg in dmsgs {
            match msg {
                DirectorMsg::AnalysisReady { epoch, analysis, lyrics } if epoch == self.play_epoch => {
                    self.current_analysis = Some(analysis);
                    self.current_lyrics = lyrics;
                    self.ui_dirty = true;
                }
                DirectorMsg::CachedSceneHit { epoch, script } if epoch == self.play_epoch => {
                    self.reconciler = SceneReconciler::new(script);
                    self.ui_dirty = true;
                }
                DirectorMsg::StreamLine { epoch, line } if epoch == self.play_epoch => {
                    // 用 catch_unwind 隔离任何潜在解析异常，绝不能带崩播放线程！
                    let lyrics = &self.current_lyrics;
                    let max_p = self.governor.tier.max_particles();
                    let ana_opt = self.current_analysis.as_ref();
                    let pref = if self.prefer_light_surface() {
                        Some(SurfaceMode::Light)
                    } else {
                        None
                    };
                    let _ = catch_unwind(AssertUnwindSafe(|| {
                        let mut ctx = if let Some(ana) = ana_opt {
                            SanitizeContext::from_track(ana, lyrics, max_p)
                        } else {
                            SanitizeContext {
                                valid_segments: HashSet::new(),
                                clean_lyrics: lyrics
                                    .clean_lines_for_llm()
                                    .into_iter()
                                    .map(|(i, _, t)| (i, t))
                                    .collect(),
                                beat_confidence: 0.7,
                                max_particle_capacity: max_p,
                                prefer_surface: pref,
                            }
                        };
                        ctx.prefer_surface = pref;
                        self.reconciler.apply_ndjson_line(&line, &ctx);
                    }));
                    self.ui_dirty = true;
                    // 每到达一行流式指令（theme / lyric_visual / visual_patch）下一帧 16ms 内立即推入 WebView2！
                    self.web_state_dirty = true;
                }
                DirectorMsg::StreamFinished { epoch, ledger, toast } => {
                    self.ledger = ledger;
                    if epoch == self.play_epoch {
                        self.set_toast(toast);
                        self.schedule_next_prefetch();
                    }
                }
                DirectorMsg::SidecarSceneReady { epoch, script, toast } if epoch == self.play_epoch => {
                    self.reconciler = SceneReconciler::new(script);
                    self.set_toast(toast);
                }
                DirectorMsg::Toast(t) => self.set_toast(t),
                _ => {}
            }
        }

        // 4. 消费曲库扫描结果
        let lmsgs: Vec<LibraryMsg> = self.lib_rx.try_iter().collect();
        for LibraryMsg::TracksScanned(tracks) in lmsgs {
            if tracks.is_empty() {
                self.set_toast("未发现可支持的音频文件");
                continue;
            }
            let was_empty = self.queue.tracks.is_empty();
            let first_new = self.queue.tracks.len();
            let count = tracks.len();
            for tr in tracks {
                self.queue.push_track(tr);
            }
            if was_empty || count <= 50 {
                self.queue.jump_to_track(first_new);
                let init_p = self.initial_prompt.take();
                self.play_current_track(init_p.is_some(), init_p);
                if let Some(seek_ms) = self.initial_seek_ms.take() {
                    self.seek_to_ms(seek_ms);
                }
            }
            self.set_toast(format!("已加入 {count} 首曲目"));
        }
    }

    fn blend_palette_oklab(&mut self, dt: f32) {
        let spec = &self.reconciler.scene.theme.palette;
        // 逐幕动态 OKLab 色板过渡：当前歌词分镜指定了专属 `palette_id`（如晴天→暴雨→放晴）时自动丝滑变色！
        let active_pal_id = self
            .active_visual
            .as_ref()
            .and_then(|v| v.palette_id.as_deref())
            .filter(|id| {
                find_palette(id)
                    .map(|p| {
                        if self.prefer_light_surface() {
                            p.surface == SurfaceMode::Light
                        } else if self.config.user_surface_pref == "dark" {
                            p.surface == SurfaceMode::Dark
                        } else {
                            true
                        }
                    })
                    .unwrap_or(false)
            })
            .unwrap_or(&spec.id);
        let base = find_palette(active_pal_id).unwrap_or(&CURATED_PALETTES[0]);
        let t_bg = adjust_oklab(base.bg, spec.lightness_shift * 0.4, 0.0, 1.0);
        let t_pri = adjust_oklab(base.primary, spec.lightness_shift, spec.temperature_shift, 1.0);
        let t_sec = adjust_oklab(base.secondary, spec.lightness_shift, spec.temperature_shift, 1.0);
        let t_acc = adjust_oklab(base.accent, 0.0, spec.temperature_shift * 0.5, spec.accent_chroma_scale);

        let k = 1.0 - (-dt * 2.4).exp();
        self.current_palette.id = base.id;
        self.current_palette.name = base.name;
        self.current_palette.surface = base.surface;
        self.current_palette.bg = lerp_oklab(self.current_palette.bg, t_bg, k);
        self.current_palette.primary = lerp_oklab(self.current_palette.primary, t_pri, k);
        self.current_palette.secondary = lerp_oklab(self.current_palette.secondary, t_sec, k);
        self.current_palette.accent = lerp_oklab(self.current_palette.accent, t_acc, k);
    }

    fn build_stage_params(&self, sig: &SignalSnapshot, seg_id: &str, time: f32, dt: f32) -> StageRenderParams {
        let scene = &self.reconciler.scene;
        let bg = scene.base_layers.first();
        let bg_id = bg.map(|l| l.id.as_str()).unwrap_or("bg");
        let bg_type = bg.map(|l| l.layer_type.as_str()).unwrap_or("aurora_field");
        let bg_mode = match bg_type {
            "ink_bleed" => 1,
            "prism_gradient" => 2,
            _ => 0,
        };

        let fgs = if scene.base_layers.len() > 1 {
            &scene.base_layers[1..]
        } else {
            &[]
        };
        let has_halo = fgs.iter().any(|l| l.layer_type == "halo_ring");
        let has_orbital = fgs.iter().any(|l| l.layer_type == "orbital_lines");
        let has_ribbon = fgs.iter().any(|l| l.layer_type == "silk_ribbon");
        let has_starfield = fgs.iter().any(|l| l.layer_type == "starfield_depth");
        let p_layer = fgs.iter().find(|l| l.layer_type == "particle_drift");
        let force_mode = p_layer
            .and_then(|l| l.init.get("force_mode"))
            .and_then(|v| v.as_str())
            .map(|s| match s {
                "embers" => 1,
                "rain" => 2,
                _ => 0,
            })
            .unwrap_or(0);

        let speed = self.reconciler.eval_param(seg_id, bg_id, bg_type, "speed", sig, time, dt);
        let turbulence = self.reconciler.eval_param(seg_id, bg_id, bg_type, "turbulence", sig, time, dt);
        let brightness = self.reconciler.eval_param(seg_id, bg_id, bg_type, "brightness", sig, time, dt);

        let (active_ratio, particle_size, swirl) = if let Some(pl) = p_layer {
            (
                self.reconciler.eval_param(seg_id, &pl.id, "particle_drift", "active_ratio", sig, time, dt),
                self.reconciler.eval_param(seg_id, &pl.id, "particle_drift", "size", sig, time, dt),
                self.reconciler.eval_param(seg_id, &pl.id, "particle_drift", "swirl", sig, time, dt),
            )
        } else {
            (0.45, 1.4, 0.45)
        };

        StageRenderParams {
            bg_mode,
            force_mode,
            has_halo: has_halo && self.active_visual.is_none(),
            has_orbital: has_orbital && self.active_visual.is_none(),
            has_ribbon: has_ribbon && self.active_visual.is_none(),
            has_starfield,
            has_particles: p_layer.is_some() && !self.effective_reduce_motion(),
            speed,
            turbulence,
            brightness,
            cue_pulse: self.cue_pulse,
            active_ratio,
            particle_size,
            swirl,
            burst_impulse: self.burst_impulse,
            tier: self.governor.tier,
            glass_rect0: self.glass_rect0.to_arr(),
            glass_rect1: self.glass_rect1.to_arr(),
            glass_radius0: self.glass_radius0,
            glass_radius1: self.glass_radius1,
            split_scrim: self.split_scrim,
            lyrics_on_right: self.lyrics_on_right,
            motif_id: if self.active_visual.is_some() && !self.motif_locked {
                0
            } else {
                self.active_motif.gpu_id()
            },
            motif_strength: if self.active_visual.is_some() && !self.motif_locked {
                0.0
            } else {
                self.motif_strength
            },
            motif_phase: time,
            motif_pulse: self.cue_pulse,
        }
    }
}

impl ApplicationHandler for LumaApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        // 无边框一体化窗口（流光铺满全窗，结合 Windows 11 DWM 原生圆角与顶栏拖拽）
        let attrs = Window::default_attributes()
            .with_title("Luma Music")
            .with_decorations(false)
            .with_inner_size(LogicalSize::new(1180.0, 740.0));

        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("[Luma] 创建窗口失败: {e}");
                event_loop.exit();
                return;
            }
        };

        if let Ok(handle) = window.window_handle() {
            if let RawWindowHandle::Win32(win32_h) = handle.as_raw() {
                self.hwnd = win32_h.hwnd.get();
                win32::apply_dwm_style(self.hwnd, true, false);
                win32::register_global_hotkeys(self.hwnd);
                win32::install_tray_icon(self.hwnd, "Luma Music — EFX Stage");
            }
        }

        let sz = window.inner_size();
        self.rasterizer.resize(sz.width, sz.height);
        self.egui_state = Some(egui_winit::State::new(
            self.egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            None,
        ));

        self.window = Some(window);

        if !self.config.pure_mode {
            self.init_immersive_renderer();
        }

        let default_dev_off = self.config.av_offset_for("Default Audio Device");
        match AudioEngine::start(self.config.volume, default_dev_off) {
            Ok(engine) => {
                let real_dev = engine.shared.device_name();
                let real_off = self.config.av_offset_for(&real_dev);
                engine.shared.av_offset_ms.store(real_off, Ordering::Relaxed);
                engine
                    .shared
                    .fft_enabled
                    .store(!self.config.pure_mode, Ordering::Relaxed);
                self.audio = Some(engine);
            }
            Err(e) => eprintln!("[Luma] 音频引擎启动失败: {e}"),
        }

        if !self.initial_inputs.is_empty() {
            let paths = std::mem::take(&mut self.initial_inputs);
            self.ingest_paths(paths);
        } else if !self.queue.tracks.is_empty() {
            let init_p = self.initial_prompt.take();
            if let Some(p) = &init_p {
                self.mood_text = p.clone();
            }
            self.play_current_track(init_p.is_some(), init_p);
            if let Some(seek_ms) = self.initial_seek_ms.take() {
                self.seek_to_ms(seek_ms);
            }
        } else if let Some(prompt) = self.initial_prompt.take() {
            self.mood_text = prompt.clone();
            self.direct_custom_prompt(prompt);
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        // 沉浸模式（GPU egui 界面）：将窗口输入事件交给 egui-winit 处理原生 DPI、中文 IME 与控件交互
        if !self.config.pure_mode
            && !matches!(event, WindowEvent::RedrawRequested | WindowEvent::CloseRequested)
        {
            if let (Some(win), Some(es)) = (self.window.as_ref(), self.egui_state.as_mut()) {
                let _ = es.on_window_event(win, &event);
            }
        }

        match event {
            WindowEvent::CloseRequested => {
                self.shutdown(event_loop);
            }
            WindowEvent::ModifiersChanged(m) => {
                self.modifiers = m.state();
            }
            WindowEvent::Resized(new_size) => {
                self.minimized = new_size.width == 0 || new_size.height == 0;
                if let Some(audio) = &self.audio {
                    audio
                        .shared
                        .fft_enabled
                        .store(!self.minimized && !self.config.pure_mode, Ordering::Relaxed);
                }
                if !self.minimized {
                    self.rasterizer.resize(new_size.width, new_size.height);
                    if let Some(wu) = &self.web_ui {
                        wu.resize(new_size.width, new_size.height);
                    }
                    if let Some(gfx) = &mut self.gfx {
                        gfx.resize(new_size, self.governor.tier);
                    }
                    self.ui_dirty = true;
                }
            }
            WindowEvent::DroppedFile(path) => {
                self.ingest_paths(vec![path]);
            }
            WindowEvent::CursorMoved { position, .. } => {
                let mx = position.x as f32;
                let my = position.y as f32;
                self.cursor_pos = (mx, my);
                self.last_mouse_move = Instant::now();

                if !self.config.pure_mode {
                    if let Some(w) = &self.window {
                        if let Some(dir) = self.resize_edge_at(mx, my) {
                            let cursor = match dir {
                                ResizeDirection::East | ResizeDirection::West => CursorIcon::EwResize,
                                ResizeDirection::North | ResizeDirection::South => CursorIcon::NsResize,
                                ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::NwseResize,
                                ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::NeswResize,
                            };
                            w.set_cursor(cursor);
                        }
                    }
                    return;
                }

                if self.dragging_seek && self.seek_bar.w > 1.0 {
                    let frac = ((mx - self.seek_bar.x) / self.seek_bar.w).clamp(0.0, 1.0);
                    let dur = self
                        .queue
                        .current()
                        .map(|t| t.duration_ms)
                        .or_else(|| self.current_analysis.as_ref().map(|a| a.duration_ms))
                        .unwrap_or(60_000);
                    self.seek_to_ms((dur as f32 * frac) as u64);
                } else if self.dragging_volume && self.volume_bar.w > 1.0 {
                    let frac = ((mx - self.volume_bar.x) / self.volume_bar.w).clamp(0.0, 1.0);
                    self.apply_volume(frac);
                } else if let Some(w) = &self.window {
                    let cursor = match self.resize_edge_at(mx, my) {
                        Some(ResizeDirection::East | ResizeDirection::West) => CursorIcon::EwResize,
                        Some(ResizeDirection::North | ResizeDirection::South) => CursorIcon::NsResize,
                        Some(ResizeDirection::NorthWest | ResizeDirection::SouthEast) => CursorIcon::NwseResize,
                        Some(ResizeDirection::NorthEast | ResizeDirection::SouthWest) => CursorIcon::NeswResize,
                        None => {
                            let over_interactive = self.seek_bar.contains(mx, my)
                                || self.volume_bar.contains(mx, my)
                                || self.hit_zones.iter().rev().any(|h| {
                                    h.contains(mx, my) && h.action != UiAction::DragWindow
                                });
                            if over_interactive {
                                CursorIcon::Pointer
                            } else {
                                CursorIcon::Default
                            }
                        }
                    };
                    w.set_cursor(cursor);
                }
                self.ui_dirty = true;
            }
            WindowEvent::MouseWheel { delta, .. } if self.config.pure_mode && self.show_library => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 32.0,
                };
                if dy < 0.0 {
                    let max_scroll = self.queue.tracks.len().saturating_sub(1);
                    self.library_scroll = (self.library_scroll + 2).min(max_scroll);
                } else if dy > 0.0 {
                    self.library_scroll = self.library_scroll.saturating_sub(2);
                }
                self.ui_dirty = true;
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                self.dragging_seek = false;
                self.dragging_volume = false;
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                self.last_mouse_move = Instant::now();
                let (mx, my) = self.cursor_pos;
                // 1. 优先响应无边框边缘缩放（沉浸与纯净模式均支持）
                if let Some(dir) = self.resize_edge_at(mx, my) {
                    if let Some(w) = &self.window {
                        let _ = w.drag_resize_window(dir);
                    }
                    return;
                }
                if !self.config.pure_mode {
                    return;
                }
                // 2. 纯净模式连续进度条 / 音量条点击与拖拽
                if self.seek_bar.contains(mx, my) && !self.show_library && !self.show_settings && !self.show_ai_popover {
                    self.dragging_seek = true;
                    let frac = ((mx - self.seek_bar.x) / self.seek_bar.w).clamp(0.0, 1.0);
                    let dur = self
                        .queue
                        .current()
                        .map(|t| t.duration_ms)
                        .or_else(|| self.current_analysis.as_ref().map(|a| a.duration_ms))
                        .unwrap_or(60_000);
                    self.seek_to_ms((dur as f32 * frac) as u64);
                    return;
                }
                if self.volume_bar.contains(mx, my) && !self.show_library && !self.show_settings && !self.show_ai_popover {
                    self.dragging_volume = true;
                    let frac = ((mx - self.volume_bar.x) / self.volume_bar.w).clamp(0.0, 1.0);
                    self.apply_volume(frac);
                    return;
                }
                // 3. 命中 UI 按钮（若点到浮层外部空白则自动收起浮层）
                if let Some(hit) = self.hit_zones.iter().rev().find(|h| h.contains(mx, my)).cloned() {
                    if hit.action != UiAction::FocusMoodInput {
                        self.mood_focused = false;
                        if let Some(w) = &self.window {
                            w.set_ime_allowed(false);
                        }
                    }
                    self.handle_ui_action(hit.action, event_loop);
                } else if (self.show_ai_popover || self.show_library || self.show_settings)
                    && !self.glass_rect0.contains(mx, my)
                {
                    self.show_ai_popover = false;
                    self.show_library = false;
                    self.show_settings = false;
                    self.mood_focused = false;
                    if let Some(w) = &self.window {
                        w.set_ime_allowed(false);
                    }
                    self.ui_dirty = true;
                }
            }
            WindowEvent::Ime(ime) if self.config.pure_mode && self.mood_focused => {
                match ime {
                    Ime::Preedit(text, _) => self.ime_preedit = text,
                    Ime::Commit(text) => {
                        self.ime_preedit.clear();
                        self.mood_text.push_str(&text);
                    }
                    _ => {}
                }
                self.ui_dirty = true;
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                self.last_mouse_move = Instant::now();
                // 沉浸模式下 egui 输入框获得焦点时（例如正在用中文输入法输入创作提示词），不拦截播放器快捷键
                if !self.config.pure_mode
                    && (self.egui_wants_keyboard || self.egui_ctx.wants_keyboard_input())
                {
                    return;
                }
                // 纯净模式灵感输入框聚焦时优先处理中文 IME 与文本输入
                if self.config.pure_mode && self.mood_focused {
                    if let PhysicalKey::Code(code) = event.physical_key {
                        match code {
                            KeyCode::Enter => {
                                self.handle_ui_action(UiAction::RegenerateLlm, event_loop);
                                return;
                            }
                            KeyCode::Escape => {
                                self.mood_focused = false;
                                if let Some(w) = &self.window {
                                    w.set_ime_allowed(false);
                                }
                                self.ui_dirty = true;
                                return;
                            }
                            KeyCode::Backspace => {
                                self.mood_text.pop();
                                self.ui_dirty = true;
                                return;
                            }
                            _ => {}
                        }
                    }
                    if let Some(txt) = &event.text {
                        let s = txt.as_str();
                        if !s.chars().any(|c| c.is_control()) {
                            self.mood_text.push_str(s);
                            self.ui_dirty = true;
                        }
                    }
                    return;
                }

                if let PhysicalKey::Code(code) = event.physical_key {
                    match code {
                        KeyCode::Space | KeyCode::MediaPlayPause => {
                            self.handle_ui_action(UiAction::TogglePlay, event_loop)
                        }
                        KeyCode::MediaTrackNext => self.handle_ui_action(UiAction::NextTrack, event_loop),
                        KeyCode::MediaTrackPrevious => self.handle_ui_action(UiAction::PrevTrack, event_loop),
                        KeyCode::ArrowRight => {
                            if self.modifiers.shift_key() {
                                if let Some(audio) = &self.audio {
                                    let t = audio.shared.audible_time_ms() + 10_000;
                                    self.seek_to_ms(t);
                                }
                            } else {
                                self.handle_ui_action(UiAction::NextTrack, event_loop);
                            }
                        }
                        KeyCode::ArrowLeft => {
                            if self.modifiers.shift_key() {
                                if let Some(audio) = &self.audio {
                                    let t = audio.shared.audible_time_ms().saturating_sub(10_000);
                                    self.seek_to_ms(t);
                                }
                            } else {
                                self.handle_ui_action(UiAction::PrevTrack, event_loop);
                            }
                        }
                        KeyCode::ArrowUp => self.apply_volume(self.config.volume + 0.05),
                        KeyCode::ArrowDown => self.apply_volume(self.config.volume - 0.05),
                        KeyCode::KeyO => {
                            if self.modifiers.shift_key() {
                                self.handle_ui_action(UiAction::OpenFolder, event_loop);
                            } else {
                                self.handle_ui_action(UiAction::OpenFiles, event_loop);
                            }
                        }
                        KeyCode::KeyP => self.handle_ui_action(UiAction::TogglePureMode, event_loop),
                        KeyCode::KeyB => self.handle_ui_action(UiAction::ToggleMiniBar, event_loop),
                        KeyCode::KeyT => self.handle_ui_action(UiAction::ToggleDesktopLyrics, event_loop),
                        KeyCode::KeyL => self.handle_ui_action(UiAction::ToggleLibraryDrawer, event_loop),
                        KeyCode::KeyS => self.handle_ui_action(UiAction::ToggleSettingsDrawer, event_loop),
                        KeyCode::KeyI => self.handle_ui_action(UiAction::FocusMoodInput, event_loop),
                        KeyCode::KeyR => self.handle_ui_action(UiAction::RegenerateLlm, event_loop),
                        KeyCode::KeyM => {
                            if let Some(audio) = &self.audio {
                                audio.send(AudioCommand::UseSynth);
                            }
                        }
                        KeyCode::BracketLeft => self.handle_ui_action(UiAction::AdjustAvOffset(-20), event_loop),
                        KeyCode::BracketRight => self.handle_ui_action(UiAction::AdjustAvOffset(20), event_loop),
                        KeyCode::F3 => {
                            self.show_hud = !self.show_hud;
                            self.ui_dirty = true;
                        }
                        KeyCode::F4 => {
                            if let Some(rec) = self.sigrec_active.take() {
                                let dir = self.paths.root.join("recordings");
                                let _ = fs::create_dir_all(&dir);
                                let out = dir.join(format!("{}.sigrec", rec.track_id));
                                let n = rec.frames.len();
                                if rec.save(&out).is_ok() {
                                    self.set_toast(format!("已保存 .sigrec ({n} 帧): {}", out.display()));
                                }
                            } else {
                                let tid = self
                                    .queue
                                    .current()
                                    .map(|t| t.track_id.clone())
                                    .unwrap_or_else(|| "synth".into());
                                self.sigrec_active = Some(SignalRecording {
                                    track_id: tid,
                                    frames: Vec::new(),
                                });
                                self.set_toast("开始录制 .sigrec 信号帧（再按 F4 停止并保存）");
                            }
                        }
                        KeyCode::Digit1 | KeyCode::Digit2 | KeyCode::Digit3 | KeyCode::Digit4 => {
                            let idx = match code {
                                KeyCode::Digit1 => 0,
                                KeyCode::Digit2 => 1,
                                KeyCode::Digit3 => 2,
                                _ => 18, // 4 键快速预览浅色宣纸色板 paper_sumi_light
                            };
                            let pal = &CURATED_PALETTES[idx];
                            self.reconciler.scene.theme.palette.id = pal.id.into();
                            self.reconciler.scene.theme.surface_mode = pal.surface;
                            self.ui_dirty = true;
                        }
                        KeyCode::Escape => {
                            self.shutdown(event_loop);
                        }
                        _ => {}
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                self.poll_background_messages();
                self.poll_web_ipc(event_loop);

                let should_exit_smoke = self
                    .smoke_exit_secs
                    .map(|limit| self.start_time.elapsed().as_secs_f32() >= limit)
                    .unwrap_or(false);

                let now = Instant::now();
                let dt = now.duration_since(self.last_frame).as_secs_f32().clamp(0.001, 0.1);
                self.last_frame = now;
                let elapsed = now.duration_since(self.start_time).as_secs_f32();

                if now.duration_since(self.last_power_check) >= Duration::from_secs(5) {
                    self.last_power_check = now;
                    self.on_battery = win32::is_on_battery();
                }

                let paused = self
                    .audio
                    .as_ref()
                    .map(|a| a.shared.paused.load(Ordering::Relaxed))
                    .unwrap_or(false);
                let target_fps = self.governor.tick(
                    dt,
                    self.telemetry.submit_ms_ema,
                    self.on_battery,
                    self.minimized,
                    paused,
                    self.smooth.energy.value,
                );
                if target_fps == 0 {
                    // 最小化或深度待机：零 GPU 提交、零 Present
                    thread::sleep(Duration::from_millis(40));
                    return;
                }

                // 自动隐藏控制栏逻辑（鼠标静止 2.5s 淡出）
                let idle_s = now.duration_since(self.last_mouse_move).as_secs_f32();
                let target_ctrl_a = if idle_s > 2.5 { 0.0 } else { 1.0 };
                let prev_a = self.controls_alpha;
                self.controls_alpha += (target_ctrl_a - self.controls_alpha) * (1.0 - (-dt * 12.0).exp());
                if (self.controls_alpha - prev_a).abs() > 0.015 {
                    self.ui_dirty = true;
                }

                // 读取可闻时间与双轨 SignalBus
                let pos_ms = self
                    .audio
                    .as_ref()
                    .map(|a| a.shared.audible_time_ms())
                    .unwrap_or(0);
                let mut raw = self
                    .audio
                    .as_ref()
                    .map(|a| a.shared.snapshot())
                    .unwrap_or_default();
                if let Some(ana) = &self.current_analysis {
                    ana.sample_at(pos_ms, &mut raw);
                }
                let (active_lyric_idx, line_prog, word_prog, norm_line) =
                    self.current_lyrics.query(pos_ms, self.config.lyric_offset_ms);
                raw.line_progress = line_prog;
                raw.word_progress = word_prog;
                raw.lyric_line_norm = norm_line;
                let sig = self.smooth.step(raw, dt, self.effective_reduce_motion());
                if let Some(rec) = &mut self.sigrec_active {
                    if rec.frames.len() < 60 * 600 {
                        rec.frames.push(sig);
                    }
                }

                // 触发歌词/段落 Cues（经 WCAG 2.3.1 闪烁预算检查）
                let now_ms = (elapsed * 1000.0) as u64;
                let bpm = self
                    .current_analysis
                    .as_ref()
                    .map(|a| a.bpm)
                    .unwrap_or(100.0);
                let beat_ms = (60_000.0 / bpm.max(40.0)) as i64;
                let cues_snapshot = self.reconciler.scene.cues.clone();
                for (ci, cue) in cues_snapshot.iter().enumerate() {
                    if self.fired_cues.contains(&ci) {
                        continue;
                    }
                    let trigger_ms = cue.anchor.line.and_then(|li| {
                        self.current_lyrics.lines.get(li).map(|l| {
                            (l.time_ms as i64 + cue.anchor.beat_offset as i64 * beat_ms).max(0) as u64
                        })
                    });
                    if let Some(tms) = trigger_ms {
                        if pos_ms >= tms && pos_ms < tms + 900 {
                            self.fired_cues.insert(ci);
                            if cue.action == CueAction::EchoWord && !cue.text.is_empty() {
                                let dur = Duration::from_millis((cue.duration_beats as u64 * beat_ms as u64).clamp(1500, 7000));
                                self.active_echo = Some((cue.text.clone(), now + dur));
                                self.ui_dirty = true;
                            } else if cue.action == CueAction::Motif && !self.motif_locked {
                                if let Some(m) = VisualMotif::from_str_id(&cue.motif) {
                                    let dur = Duration::from_millis((cue.duration_beats as u64 * beat_ms as u64).clamp(4000, 14_000));
                                    self.target_motif = m;
                                    self.motif_target_strength = cue.strength.clamp(0.75, 1.0);
                                    self.motif_hold_until = Some(now + dur);
                                    self.ui_dirty = true;
                                }
                            } else if self.governor.allow_flash(now_ms, self.effective_reduce_motion()) {
                                self.cue_pulse = self.cue_pulse.max(cue.strength);
                                if cue.action == CueAction::Burst {
                                    self.burst_impulse = self.burst_impulse.max(cue.strength);
                                }
                            }
                        }
                    }
                }

                // OpenAI Intelligent UI 开放式可组合视觉画面调度（优先 LLM 全曲无断层分镜，0ms 多意象保底 + 同段自然延展不闪白）
                let desired_vis: Option<LyricVisualScene> = {
                    let llm_match = if let Some(li) = active_lyric_idx {
                        // 1. 精确命中涵盖当前行的 LLM 分镜
                        self.reconciler
                            .scene
                            .lyric_visuals
                            .iter()
                            .rev()
                            .find(|v| v.from_line <= li && li <= v.to_line)
                            .cloned()
                            // 2. 容错延展：若行间有短暂空隙，自然延续最近一幕已完成分镜（避免切黑）
                            .or_else(|| {
                                self.reconciler
                                    .scene
                                    .lyric_visuals
                                    .iter()
                                    .filter(|v| v.from_line <= li)
                                    .max_by_key(|v| v.from_line)
                                    .cloned()
                            })
                            .or_else(|| self.reconciler.scene.lyric_visuals.first().cloned())
                    } else {
                        self.reconciler.scene.lyric_visuals.first().cloned()
                    };
                    llm_match.or_else(|| {
                        active_lyric_idx.and_then(|li| {
                            // 0ms 本地多意象兜底：当前行无直白意象词时，向前平滑沿用同段最近 3 行内意象，杜绝画面突兀消失
                            let back_start = li.saturating_sub(3);
                            (back_start..=li).rev().find_map(|idx| {
                                let line = self.current_lyrics.lines.get(idx)?;
                                if line.is_credit {
                                    return None;
                                }
                                compose_offline_lyric_visual(
                                    idx,
                                    &line.text,
                                    line.translation.as_deref(),
                                )
                            })
                        })
                    })
                };
                let desired_key = desired_vis
                    .as_ref()
                    .map(|v| {
                        format!(
                            "{}:{}:{}:{}:{}:{}",
                            v.from_llm,
                            v.from_line,
                            v.title,
                            v.shader.as_deref().unwrap_or(""),
                            v.palette_id.as_deref().unwrap_or(""),
                            v.elements.len()
                        )
                    })
                    .unwrap_or_default();
                if desired_key != self.visual_key {
                    self.visual_key = desired_key;
                    self.target_visual = desired_vis;
                    if self.web_ui.is_some() {
                        // WebView2 沙盒舞台自带 0.85s 平滑渐变切换，直接同步目标分镜
                        self.active_visual = self.target_visual.clone();
                        self.visual_alpha = 1.0;
                        self.web_state_dirty = true;
                    }
                }
                let active_key = self
                    .active_visual
                    .as_ref()
                    .map(|v| {
                        format!(
                            "{}:{}:{}:{}:{}:{}",
                            v.from_llm,
                            v.from_line,
                            v.title,
                            v.shader.as_deref().unwrap_or(""),
                            v.palette_id.as_deref().unwrap_or(""),
                            v.elements.len()
                        )
                    })
                    .unwrap_or_default();
                if active_key != self.visual_key {
                    self.visual_alpha = (self.visual_alpha - dt * 3.8).max(0.0);
                    if self.visual_alpha <= 0.02 {
                        self.active_visual = self.target_visual.clone();
                    }
                } else if self.active_visual.is_some() {
                    self.visual_alpha = (self.visual_alpha + dt * 3.2).min(1.0);
                } else {
                    self.visual_alpha = 0.0;
                }

                // 0ms 实时歌词语义意象检测（兼容旧 --motif 开关与纯净模式提示）
                if !self.motif_locked && active_lyric_idx != self.last_scanned_lyric_idx {
                    self.last_scanned_lyric_idx = active_lyric_idx;
                    if let Some(li) = active_lyric_idx {
                        if let Some(line) = self.current_lyrics.lines.get(li) {
                            if let Some((m, strength)) =
                                detect_lyric_motif(&line.text, line.translation.as_deref())
                            {
                                self.target_motif = m;
                                self.motif_target_strength = strength;
                                self.motif_hold_until = Some(now + Duration::from_secs(7));
                                self.ui_dirty = true;
                            }
                        }
                    }
                }
                if !self.motif_locked {
                    if let Some(until) = self.motif_hold_until {
                        if now > until {
                            self.motif_hold_until = None;
                            self.target_motif = VisualMotif::Ambient;
                            self.motif_target_strength = 0.0;
                            self.ui_dirty = true;
                        }
                    }
                }
                // 丝滑意象切换过渡：若目标意象改变，先在 ~0.25s 内轻柔淡出旧意象，再平滑绽放新意象（零生硬跳切）
                if self.active_motif != self.target_motif {
                    self.motif_strength = (self.motif_strength - dt * 3.8).max(0.0);
                    if self.motif_strength <= 0.02 {
                        self.active_motif = self.target_motif;
                        self.ui_dirty = true;
                    }
                } else {
                    let goal = if self.active_motif == VisualMotif::Ambient {
                        0.0
                    } else {
                        self.motif_target_strength
                    };
                    self.motif_strength += (goal - self.motif_strength) * (1.0 - (-dt * 3.6).exp());
                }
                self.cue_pulse *= (-dt * 2.4).exp();
                self.burst_impulse *= (-dt * 4.5).exp();
                if let Some((_, until)) = &self.active_echo {
                    if now > *until {
                        self.active_echo = None;
                        self.ui_dirty = true;
                    }
                }
                if let Some((_, until)) = &self.toast {
                    if now > *until {
                        self.toast = None;
                        self.ui_dirty = true;
                    }
                }

                self.blend_palette_oklab(dt);

                // 封面呼吸缩放（播放 1.0x / 暂停 0.93x）+ 歌词弹簧顺滑滚动 + 黑胶慢转
                let target_scale = if paused {
                    0.93
                } else {
                    1.0 + if self.effective_reduce_motion() { 0.0 } else { sig.beat_env * 0.012 }
                };
                let prev_scale = self.cover_scale;
                self.cover_scale += (target_scale - self.cover_scale) * (1.0 - (-dt * 7.5).exp());
                if (self.cover_scale - prev_scale).abs() > 0.0018 {
                    self.ui_dirty = true;
                }
                if !paused && self.current_cover.is_none() && !self.effective_reduce_motion() {
                    self.vinyl_angle = (self.vinyl_angle + dt * 0.38) % std::f32::consts::TAU;
                }
                let target_scroll = active_lyric_idx.unwrap_or(0) as f32;
                let prev_scroll = self.lyric_scroll_pos;
                self.lyric_scroll_pos += (target_scroll - self.lyric_scroll_pos) * (1.0 - (-dt * 6.8).exp());
                if (self.lyric_scroll_pos - prev_scroll).abs() > 0.004 {
                    self.ui_dirty = true;
                }

                let (priv_mb, ws_mb) = win32::query_memory_mb();
                let cur_track = self.queue.current();
                let track_id = cur_track.map(|t| t.track_id.as_str()).unwrap_or("synth-demo");
                let title = cur_track.map(|t| t.title.as_str()).unwrap_or("Nocturne in Glass");
                let artist = cur_track
                    .map(|t| t.artist.as_str())
                    .unwrap_or("Luma Built-in Ambient Synth");
                let fmt_badge = cur_track.map(|t| t.format_label.as_str()).unwrap_or("SYNTH · 48kHz");
                let dur_ms = cur_track.map(|t| t.duration_ms).unwrap_or(0);
                let dev_name = self
                    .audio
                    .as_ref()
                    .map(|a| a.shared.device_name())
                    .unwrap_or_default();
                let echo_ref = self.active_echo.as_ref().map(|(s, _)| (s.as_str(), 1.0f32));
                let toast_ref = self.toast.as_ref().map(|(s, _)| s.as_str());

                if !self.config.pure_mode && self.web_ui.is_some() {
                    // 沉浸模式（WebView2 HTML 现代前端 + 沙盒开放式 LumaFX/Canvas2D 动态舞台）
                    self.telemetry.record_frame(dt, 0.5);
                    if self.web_state_dirty
                        || (self.ui_dirty
                            && now.duration_since(self.last_web_state_push)
                                >= Duration::from_millis(120))
                    {
                        self.web_state_dirty = false;
                        self.ui_dirty = false;
                        self.last_web_state_push = now;
                        self.push_web_state(paused, &dev_name);
                    }
                    if now.duration_since(self.last_web_tick_push) >= Duration::from_millis(16) {
                        self.last_web_tick_push = now;
                        if let Some(wu) = &self.web_ui {
                            let tick = serde_json::json!({
                                "time": elapsed,
                                "position_ms": pos_ms,
                                "duration_ms": dur_ms,
                                "active_lyric_idx": active_lyric_idx,
                                "rms": sig.rms,
                                "bass": sig.bass,
                                "mid": sig.mid,
                                "high": sig.high,
                                "energy": sig.energy,
                                "beat_env": sig.beat_env,
                                "palette": WebPalette::from_palette(&self.current_palette),
                                "echo_word": self.active_echo.as_ref().map(|(w, _)| w.as_str()),
                                "fps": self.telemetry.fps_ema,
                                "priv_mb": priv_mb,
                                "underruns": self.telemetry.underruns(),
                                "kv_hit_pct": self.ledger.cache_hit_ratio() * 100.0,
                                "total_cached_tok": self.ledger.total_cached_tokens,
                                "total_prompt_tok": self.ledger.total_prompt_tokens,
                            });
                            wu.push_tick(&tick);
                        }
                    }

                    if should_exit_smoke {
                        if let Some(shot_path) = self.screenshot_path.take() {
                            match win32::capture_window_png(self.hwnd, &shot_path) {
                                Ok(()) => println!("LUMA_SCREENSHOT_OK path={}", shot_path.display()),
                                Err(e) => eprintln!("LUMA_SCREENSHOT_ERR {e}"),
                            }
                        }
                        println!(
                            "LUMA_SMOKE_OK engine=webview2_html fps={:.1} priv_mb={:.1} ws_mb={:.1} underruns={} pure=false visuals={}",
                            self.telemetry.fps_ema,
                            priv_mb,
                            ws_mb,
                            self.telemetry.underruns(),
                            self.reconciler.scene.lyric_visuals.len()
                        );
                        self.shutdown(event_loop);
                        return;
                    }
                } else if !self.config.pure_mode {
                    // 沉浸模式：1. egui 构建 DPI 自适应前端 + 开放式 OpenAI Intelligent UI 矢量舞台
                    let mut egui_out = EguiFrameOutput::default();
                    let raw_input = match (self.window.as_ref(), self.egui_state.as_mut()) {
                        (Some(win), Some(es)) => Some(es.take_egui_input(win)),
                        _ => None,
                    };
                    let mut egui_full = None;
                    if let Some(raw_in) = raw_input {
                        let einp = EguiFrameInput {
                            window_mode: self.window_mode,
                            paused,
                            muted: self.muted,
                            volume: self.config.volume,
                            controls_alpha: self.controls_alpha,
                            cover_scale: self.cover_scale,
                            lyric_scroll_pos: self.lyric_scroll_pos,
                            time: elapsed,
                            show_hud: self.show_hud,
                            show_ai_popover: self.show_ai_popover,
                            show_library: self.show_library,
                            show_settings: self.show_settings,
                            queue: &self.queue,
                            track_id,
                            track_title: title,
                            track_artist: artist,
                            format_badge: fmt_badge,
                            duration_ms: dur_ms,
                            position_ms: pos_ms,
                            lyrics: &self.current_lyrics,
                            active_lyric_idx,
                            word_progress: word_prog,
                            active_echo_word: echo_ref,
                            active_visual: self.active_visual.as_ref(),
                            visual_alpha: self.visual_alpha,
                            cover: self.current_cover.as_ref(),
                            scene: &self.reconciler.scene,
                            palette: &self.current_palette,
                            signal: &sig,
                            config: &self.config,
                            ledger: &self.ledger,
                            quality_tier: self.governor.tier,
                            fps_ema: self.telemetry.fps_ema,
                            submit_ms: self.telemetry.submit_ms_ema,
                            mem_private_mb: priv_mb,
                            mem_ws_mb: ws_mb,
                            underruns: self.telemetry.underruns(),
                            flicker_blocks: self.governor.flicker_interventions,
                            status_toast: toast_ref,
                            device_name: &dev_name,
                        };
                        let full = self.egui_ctx.run(raw_in, |ctx| {
                            egui_out = build_egui_frame(
                                ctx,
                                &einp,
                                &mut self.mood_text,
                                &mut self.cover_cache,
                                &mut self.canvas_cache,
                            );
                        });
                        if let (Some(win), Some(es)) = (self.window.as_ref(), self.egui_state.as_mut()) {
                            es.handle_platform_output(win, full.platform_output.clone());
                        }
                        egui_full = Some(full);
                    }

                    // 同步毛玻璃坐标（物理像素）与屏幕布局状态供 GPU 实时模糊背景
                    self.glass_rect0 = egui_out.glass_rect0_px;
                    self.glass_rect1 = egui_out.glass_rect1_px;
                    self.glass_radius0 = egui_out.glass_radius0_px;
                    self.glass_radius1 = egui_out.glass_radius1_px;
                    self.split_scrim = egui_out.split_scrim;
                    self.lyrics_on_right = egui_out.lyrics_on_right;
                    self.egui_wants_keyboard = egui_out.want_keyboard;

                    // 2. 渲染 6 槽位线性 HDR GPU 舞台 + Pass 6 egui 硬件矢量叠层
                    let seg_id = self
                        .current_analysis
                        .as_ref()
                        .map(|a| a.current_segment_id(pos_ms))
                        .unwrap_or("intro")
                        .to_string();
                    let params = self.build_stage_params(&sig, &seg_id, elapsed, dt);

                    let mut clipped_for_shot = None;
                    let mut screen_for_shot = None;
                    if let (Some(gfx), Some(full)) = (&mut self.gfx, &egui_full) {
                        let clipped = self
                            .egui_ctx
                            .tessellate(full.shapes.clone(), full.pixels_per_point);
                        let screen_desc = egui_wgpu::ScreenDescriptor {
                            size_in_pixels: [self.rasterizer.width.max(1), self.rasterizer.height.max(1)],
                            pixels_per_point: full.pixels_per_point,
                        };
                        let shot_desc = egui_wgpu::ScreenDescriptor {
                            size_in_pixels: screen_desc.size_in_pixels,
                            pixels_per_point: screen_desc.pixels_per_point,
                        };
                        let t0 = Instant::now();
                        match gfx.render(
                            elapsed,
                            dt,
                            &sig,
                            &self.current_palette,
                            &params,
                            Some(EguiRenderFrame {
                                clipped_primitives: &clipped,
                                textures_delta: &full.textures_delta,
                                screen_descriptor: screen_desc,
                            }),
                        ) {
                            Ok(()) => {
                                self.telemetry
                                    .record_frame(dt, t0.elapsed().as_secs_f32() * 1000.0);
                            }
                            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                                gfx.reconfigure(self.governor.tier);
                            }
                            Err(wgpu::SurfaceError::OutOfMemory) => {
                                self.config.pure_mode = true;
                                self.gfx = None;
                                self.set_toast("显存不足，已自动降级至纯净模式");
                            }
                            Err(wgpu::SurfaceError::Timeout | wgpu::SurfaceError::Other) => {}
                        }
                        if should_exit_smoke {
                            clipped_for_shot = Some(clipped);
                            screen_for_shot = Some(shot_desc);
                        }
                    }

                    // 3. 派发本帧 egui 按钮/滑块/AI 创作指令
                    if egui_out.toggle_maximize {
                        if let Some(w) = &self.window {
                            w.set_maximized(!w.is_maximized());
                        }
                    } else if egui_out.start_drag_window {
                        if let Some(w) = &self.window {
                            let _ = w.drag_window();
                        }
                    }
                    if let Some(v) = egui_out.set_volume {
                        self.apply_volume(v);
                    }
                    if let Some(mood) = egui_out.prompt_mood_submit {
                        self.direct_custom_prompt(mood);
                    }
                    for act in egui_out.actions {
                        self.handle_ui_action(act, event_loop);
                    }

                    // 4. 自动化冒烟测试与视觉自检截图退出
                    if should_exit_smoke {
                        if let Some(shot_path) = self.screenshot_path.take() {
                            if let Some(gfx) = &mut self.gfx {
                                let overlay = match (&clipped_for_shot, &screen_for_shot) {
                                    (Some(c), Some(s)) => Some((c.as_slice(), s)),
                                    _ => None,
                                };
                                match gfx.capture_png(&shot_path, overlay) {
                                    Ok(()) => println!("LUMA_SCREENSHOT_OK path={}", shot_path.display()),
                                    Err(e) => eprintln!("LUMA_SCREENSHOT_ERR {e}"),
                                }
                            }
                        }
                        println!(
                            "LUMA_SMOKE_OK fps={:.1} submit_ms={:.2} priv_mb={:.1} ws_mb={:.1} underruns={} pure=false visuals={}",
                            self.telemetry.fps_ema,
                            self.telemetry.submit_ms_ema,
                            priv_mb,
                            ws_mb,
                            self.telemetry.underruns(),
                            self.reconciler.scene.lyric_visuals.len()
                        );
                        self.shutdown(event_loop);
                        return;
                    }
                } else {
                    // 纯净模式（0 MB 显存，CPU 光栅 ~31 MB RAM）
                    if self.ui_dirty || now.duration_since(self.last_ui_refresh).as_millis() >= 220 {
                        self.last_ui_refresh = now;
                        self.ui_dirty = false;
                        let inp = UiFrameInput {
                            width: self.rasterizer.width as f32,
                            height: self.rasterizer.height as f32,
                            window_mode: self.window_mode,
                            pure_mode: true,
                            paused,
                            muted: self.muted,
                            controls_alpha: self.controls_alpha,
                            cursor_pos: self.cursor_pos,
                            cover_scale: self.cover_scale,
                            vinyl_angle: self.vinyl_angle,
                            lyric_scroll_pos: self.lyric_scroll_pos,
                            show_hud: self.show_hud,
                            show_ai_popover: self.show_ai_popover,
                            show_library: self.show_library,
                            show_settings: self.show_settings,
                            mood_focused: self.mood_focused,
                            mood_text: &self.mood_text,
                            ime_preedit: &self.ime_preedit,
                            library_scroll: self.library_scroll,
                            queue: &self.queue,
                            track_title: title,
                            track_artist: artist,
                            format_badge: fmt_badge,
                            duration_ms: dur_ms,
                            position_ms: pos_ms,
                            lyrics: &self.current_lyrics,
                            active_lyric_idx,
                            word_progress: word_prog,
                            active_echo_word: echo_ref,
                            active_motif: self.active_motif,
                            motif_locked: self.motif_locked,
                            cover: self.current_cover.as_ref(),
                            scene: &self.reconciler.scene,
                            palette: &self.current_palette,
                            signal: &sig,
                            config: &self.config,
                            ledger: &self.ledger,
                            quality_tier: self.governor.tier,
                            fps_ema: self.telemetry.fps_ema,
                            submit_ms: self.telemetry.submit_ms_ema,
                            mem_private_mb: priv_mb,
                            mem_ws_mb: ws_mb,
                            underruns: self.telemetry.underruns(),
                            flicker_blocks: self.governor.flicker_interventions,
                            status_toast: toast_ref,
                            device_name: &dev_name,
                        };
                        let out = build_ui_display_list(&inp, &mut self.display_list);
                        self.hit_zones = out.hits;
                        self.seek_bar = out.seek_bar;
                        self.volume_bar = out.volume_bar;
                        self.glass_rect0 = out.glass_rect0;
                        self.glass_rect1 = out.glass_rect1;
                        let clear_rgba = if self.current_palette.surface == SurfaceMode::Light {
                            [246, 244, 239, 255]
                        } else {
                            [13, 14, 17, 255]
                        };
                        self.rasterizer.rasterize(&self.display_list, clear_rgba);
                        self.rasterizer.present_to_hwnd(self.hwnd);
                    }
                    self.telemetry.record_frame(dt, 0.05);
                    if should_exit_smoke {
                        if let Some(shot_path) = self.screenshot_path.take() {
                            match self.rasterizer.save_png(&shot_path) {
                                Ok(()) => println!("LUMA_SCREENSHOT_OK path={}", shot_path.display()),
                                Err(e) => eprintln!("LUMA_SCREENSHOT_ERR {e}"),
                            }
                        }
                        println!(
                            "LUMA_SMOKE_OK fps={:.1} submit_ms={:.2} priv_mb={:.1} ws_mb={:.1} underruns={} pure=true",
                            self.telemetry.fps_ema,
                            self.telemetry.submit_ms_ema,
                            priv_mb,
                            ws_mb,
                            self.telemetry.underruns()
                        );
                        self.shutdown(event_loop);
                        return;
                    }
                }

                // 按 Resource Governor 目标帧率节流（防止高刷屏空跑 200+ FPS 消耗核显功耗）
                if target_fps > 0 {
                    let budget = Duration::from_secs_f32(1.0 / target_fps as f32);
                    let used = now.elapsed();
                    if budget > used {
                        thread::sleep(budget - used);
                    }
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.minimized {
            return;
        }
        if self.web_ui.is_some() {
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(16),
            ));
            if self.last_web_tick_push.elapsed() >= Duration::from_millis(15)
                || self.web_state_dirty
                || self.ui_dirty
                || !self.web_ipc_rx.is_empty()
            {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
        } else if let Some(w) = &self.window {
            w.request_redraw();
        }
    }
}

/// 专职 LLM & Cache 后台线程（支持非阻塞并行离线分析、原子代际取消、专辑主题、渐进流式 NDJSON 与低温修复重试）。
fn director_worker(
    rx: Receiver<DirectorJob>,
    tx: Sender<DirectorMsg>,
    cache: Arc<CacheManager>,
    paths: AppPaths,
    active_epoch: Option<Arc<AtomicU64>>,
) {
    let mut ledger = TokenLedger::load(&paths.ledger_file());

    while let Ok(job) = rx.recv() {
        match job {
            DirectorJob::CheckUpdates => match check_github_latest_release(APP_VERSION) {
                Ok(Some(rel)) => {
                    let _ = tx.send(DirectorMsg::Toast(format!(
                        "发现新版本 {} ({})",
                        rel.tag_name, rel.html_url
                    )));
                }
                Ok(None) => {
                    let _ = tx.send(DirectorMsg::Toast(format!("当前已是最新版本 v{APP_VERSION}")));
                }
                Err(e) => {
                    let _ = tx.send(DirectorMsg::Toast(e));
                }
            },
            DirectorJob::DirectTrack(job_box) => {
                let DirectTrackJob {
                    epoch,
                    track,
                    raw_lrc,
                    mut lyrics,
                    cover_palette,
                    custom_mood,
                    force_regenerate,
                    config,
                    api_key,
                    max_particles,
                    is_prefetch,
                    active_lyric_hint,
                } = *job_box;
                let is_stale = || {
                    !is_prefetch
                        && active_epoch
                            .as_ref()
                            .map(|ae| ae.load(Ordering::Acquire) != epoch)
                            .unwrap_or(false)
                };
                if is_stale() {
                    continue;
                }
                // 1. 离线两段式预分析（前台新曲不再同步阻塞等待整曲 FLAC 解码：并行后台分析，LLM 流立刻起飞！）
                let analysis = if track.track_id == "synth-demo" {
                    TrackAnalysis {
                        version: luma_core::ANALYZER_VERSION,
                        track_id: track.track_id.clone(),
                        duration_ms: track.duration_ms.max(180_000),
                        bpm: 96.0,
                        beat_confidence: 0.78,
                        approx_lufs: -15.5,
                        avg_centroid: 0.42,
                        key_name: "A minor".into(),
                        key_major: 0.42,
                        avg_chroma: [0.22; 12],
                        energy_curve: vec![0.45; 24],
                        beat_times_ms: vec![],
                        onset_times_ms: vec![],
                        segments: vec![],
                    }
                } else if let Some(cached) = cache.load_analysis(&track.track_id) {
                    cached
                } else if is_prefetch {
                    let l_pairs: Vec<(u64, &str)> = lyrics
                        .clean_lines_for_llm()
                        .into_iter()
                        .map(|(_, ms, t)| (ms, t))
                        .collect();
                    match analyze_track_offline(&track, &l_pairs) {
                        Ok(ana) => {
                            cache.save_analysis(&ana);
                            ana
                        }
                        Err(_) => continue,
                    }
                } else {
                    // 前台未命中分析缓存：把耗时的整曲离线音频解码剥离到并行后台线程，LLM 零等待直接发出首包！
                    let bg_track = track.clone();
                    let bg_raw_lrc = raw_lrc.clone();
                    let bg_lyrics = lyrics.clone();
                    let bg_cache = Arc::clone(&cache);
                    let bg_tx = tx.clone();
                    let _ = thread::Builder::new()
                        .name("luma-audio-ana".into())
                        .spawn(move || {
                            win32::set_current_thread_below_normal();
                            let pairs: Vec<(u64, &str)> = bg_lyrics
                                .clean_lines_for_llm()
                                .into_iter()
                                .map(|(_, ms, t)| (ms, t))
                                .collect();
                            if let Ok(ana) = analyze_track_offline(&bg_track, &pairs) {
                                bg_cache.save_analysis(&ana);
                                let refined = if !bg_raw_lrc.is_empty() && !bg_lyrics.has_word_timings {
                                    parse_lrc(&bg_raw_lrc, ana.duration_ms, &ana.onset_times_ms)
                                } else {
                                    bg_lyrics
                                };
                                let _ = bg_tx.send(DirectorMsg::AnalysisReady {
                                    epoch,
                                    analysis: ana,
                                    lyrics: refined,
                                });
                            }
                        });
                    TrackAnalysis {
                        version: luma_core::ANALYZER_VERSION,
                        track_id: track.track_id.clone(),
                        duration_ms: track.duration_ms.max(120_000),
                        bpm: 98.0,
                        beat_confidence: 0.72,
                        approx_lufs: -14.0,
                        avg_centroid: 0.45,
                        key_name: "C major".into(),
                        key_major: 0.55,
                        avg_chroma: [0.22; 12],
                        energy_curve: vec![0.45; 24],
                        beat_times_ms: vec![],
                        onset_times_ms: vec![],
                        segments: vec![],
                    }
                };

                // 用离线 onset 精修逐字估算并回传主线程
                if !raw_lrc.is_empty() && !lyrics.has_word_timings {
                    lyrics = parse_lrc(&raw_lrc, analysis.duration_ms, &analysis.onset_times_ms);
                }
                if !is_prefetch {
                    let _ = tx.send(DirectorMsg::AnalysisReady {
                        epoch,
                        analysis: analysis.clone(),
                        lyrics: lyrics.clone(),
                    });
                }

                // 2. 查多版本场景缓存（按 custom_mood 严格隔离，避免一次性灵感串味污染默认歌词分镜）
                let lhash = lyrics_content_hash(&raw_lrc);
                if !force_regenerate && track.track_id != "synth-demo" {
                    if let Some(sc) =
                        cache.load_best_scene_for_mood(&track.track_id, &lhash, custom_mood.as_deref())
                    {
                        if !is_prefetch {
                            let _ = tx.send(DirectorMsg::CachedSceneHit { epoch, script: sc });
                        }
                        continue;
                    }
                }

                if config.privacy_mode == PrivacyMode::Offline {
                    continue;
                }
                if matches!(config.director_mode, DirectorMode::LocalRule | DirectorMode::ManualPreset)
                    && !force_regenerate
                    && custom_mood.is_none()
                {
                    continue;
                }

                // 3. 本地 llama.cpp 边车模式（用时拉起、用完即焚）
                if config.director_mode == DirectorMode::LocalSidecar {
                    if let (Some(bin), Some(gguf)) =
                        (&config.local_llama_server_path, &config.local_gguf_model_path)
                    {
                        let prompt = build_dynamic_user_prompt(
                            &track,
                            &analysis,
                            &lyrics,
                            config.privacy_mode,
                            None,
                            cache.summarize_recent_feedback().as_deref(),
                            custom_mood.as_deref(),
                        );
                        match run_local_llama_sidecar(bin, gguf, &prompt, &analysis) {
                            Ok(sc) => {
                                cache.save_scene_version(
                                    &track.track_id,
                                    &lhash,
                                    "local-llama-sidecar",
                                    PROMPT_VERSION,
                                    custom_mood,
                                    sc.clone(),
                                );
                                if !is_prefetch {
                                    let _ = tx.send(DirectorMsg::SidecarSceneReady {
                                        epoch,
                                        script: sc,
                                        toast: "本地 LLM 边车生成完毕，进程已关闭释放内存".into(),
                                    });
                                }
                            }
                            Err(e) => {
                                if !is_prefetch {
                                    let _ = tx.send(DirectorMsg::Toast(format!("本地边车回退规则导演: {e}")));
                                }
                            }
                        }
                    }
                    continue;
                }

                // 4. 云端流式 NDJSON 导演（含预算上限 + 熔断器 + 专辑主题 + 修复重试）
                let Some(key) = api_key else { continue };
                if let Err(budget_msg) = ledger.can_request(config.daily_track_budget) {
                    if !is_prefetch {
                        let _ = tx.send(DirectorMsg::Toast(budget_msg));
                    }
                    continue;
                }

                let cloud_cfg = CloudDirectorConfig {
                    base_url: config.llm_base_url.clone(),
                    api_key: key,
                    model: config.llm_model.clone(),
                    disable_thinking: config.llm_disable_thinking,
                    timeout_secs: 25,
                };

                // 专辑级视觉统一（零额外阻塞 LLM 请求：仅读本地专辑缓存，首曲流式完成后顺手派生并持久化）
                let album_key = track.album_key();
                let album_theme: Option<AlbumTheme> =
                    album_key.as_deref().and_then(|akey| cache.load_album_theme(akey));

                let feedback = cache.summarize_recent_feedback();
                let user_prompt = build_dynamic_user_prompt(
                    &track,
                    &analysis,
                    &lyrics,
                    config.privacy_mode,
                    album_theme.as_ref(),
                    feedback.as_deref(),
                    custom_mood.as_deref(),
                );

                let baseline = generate_local_rule_scene(
                    &track,
                    &analysis,
                    &lyrics,
                    cover_palette,
                    config.user_surface_pref == "light",
                );
                let ctx = SanitizeContext::from_track(&analysis, &lyrics, max_particles);
                // 自动路由：多段歌词真实曲目走“主导演 Planner + 按需并发子画师”流水线（5-8 幕 GPU 着色器 + 38 套精绘主角 + 罕见物象按需补绘）
                let use_multi_agent =
                    lyrics.clean_lines_for_llm().len() >= 4 && custom_mood.is_none();

                let (res, mut local_rec, mode_tag): (
                    Result<StreamResult, String>,
                    SceneReconciler,
                    String,
                ) = if use_multi_agent {
                    let rec_shared = Mutex::new(SceneReconciler::new(baseline));
                    let multi = run_multi_agent_director(
                        &cloud_cfg,
                        &user_prompt,
                        &lyrics,
                        3,
                        active_lyric_hint,
                        is_stale,
                        |line| {
                            if is_stale() {
                                return;
                            }
                            let accepted = rec_shared
                                .lock()
                                .map(|mut r| r.apply_ndjson_line(line, &ctx))
                                .unwrap_or(false);
                            if accepted && !is_prefetch && !is_stale() {
                                let _ = tx.send(DirectorMsg::StreamLine {
                                    epoch,
                                    line: line.to_string(),
                                });
                            }
                        },
                    );
                    let rec_out = rec_shared
                        .into_inner()
                        .unwrap_or_else(|e| e.into_inner());
                    match multi {
                        Ok(mr) => {
                            let tag = format!(
                                "director-v9 planner={}ms painters={}/{}",
                                mr.planner_ms, mr.painters_ok, mr.painters_spawned
                            );
                            (
                                Ok(StreamResult {
                                    usage: mr.usage,
                                    raw_lines: mr.raw_lines,
                                }),
                                rec_out,
                                tag,
                            )
                        }
                        Err(e) => (Err(e), rec_out, "multi(err)".to_string()),
                    }
                } else {
                    let mut single_rec = SceneReconciler::new(baseline);
                    let sres = stream_ndjson_direct_cancellable(
                        &cloud_cfg,
                        &user_prompt,
                        is_stale,
                        |line| {
                            if single_rec.apply_ndjson_line(line, &ctx)
                                && !is_prefetch
                                && !is_stale()
                            {
                                let _ = tx.send(DirectorMsg::StreamLine {
                                    epoch,
                                    line: line.to_string(),
                                });
                            }
                        },
                    );
                    (sres, single_rec, "single".to_string())
                };

                match res {
                    Ok(mut stream_res) => {
                        if stream_res.usage.cancelled || is_stale() {
                            // 已被新切歌或新灵感抢占中断，静默丢弃旧流，绝不计入失败或污染缓存
                            continue;
                        }
                        // 若首轮 0 条合法指令，自动触发一次低温（0.1）多轮 KV 前缀复用修复重试，并累加双轮 Token 账本
                        if local_rec.report.accepted_ops == 0 {
                            let err_notes = local_rec.report.notes.clone();
                            if let Ok(repaired) = repair_ndjson_retry(
                                &cloud_cfg,
                                &user_prompt,
                                &stream_res.raw_lines,
                                &err_notes,
                                |line| {
                                    if local_rec.apply_ndjson_line(line, &ctx) && !is_prefetch {
                                        let _ = tx.send(DirectorMsg::StreamLine {
                                            epoch,
                                            line: line.to_string(),
                                        });
                                    }
                                },
                            ) {
                                stream_res.usage.accumulate(&repaired.usage);
                                stream_res.raw_lines = repaired.raw_lines;
                            }
                        }

                        if local_rec.report.accepted_ops > 0 {
                            ledger.record_success(
                                stream_res.usage.prompt_tokens,
                                stream_res.usage.cached_tokens,
                                stream_res.usage.completion_tokens,
                            );
                            ledger.save(&paths.ledger_file());
                            // 首曲完成后顺手派生并落盘专辑主题，供同专辑后续曲目共享视觉与前缀缓存
                            if album_theme.is_none() && custom_mood.is_none() {
                                if let Some(akey) = album_key {
                                    let derived = AlbumTheme::from_scene(akey, &local_rec.scene);
                                    cache.save_album_theme(&derived);
                                }
                            }
                            let vis_cnt = local_rec.scene.lyric_visuals.len();
                            let vis_titles: Vec<&str> = local_rec
                                .scene
                                .lyric_visuals
                                .iter()
                                .map(|v| v.title.as_str())
                                .collect();
                            println!(
                                "LUMA_LLM_OK mode={} model={} ops={} visuals={} titles={:?} ttfb={}ms theme={}ms first_vis={}ms html={}ms total={}ms prompt_tok={} cached_tok={} hit={:.0}% uncached_tok={} out_tok={}",
                                mode_tag,
                                config.llm_model,
                                local_rec.report.accepted_ops,
                                vis_cnt,
                                vis_titles,
                                stream_res.usage.ttfb_ms,
                                stream_res.usage.first_theme_ms,
                                stream_res.usage.first_visual_ms,
                                stream_res.usage.first_html_ms,
                                stream_res.usage.total_ms,
                                stream_res.usage.prompt_tokens,
                                stream_res.usage.cached_tokens,
                                stream_res.usage.cache_hit_pct(),
                                stream_res.usage.uncached_prompt_tokens(),
                                stream_res.usage.completion_tokens,
                            );
                            if track.track_id != "synth-demo" {
                                cache.save_scene_version(
                                    &track.track_id,
                                    &lhash,
                                    &config.llm_model,
                                    PROMPT_VERSION,
                                    custom_mood,
                                    local_rec.scene,
                                );
                            }
                            let vis_ms = if stream_res.usage.first_visual_ms > 0 {
                                stream_res.usage.first_visual_ms
                            } else {
                                stream_res.usage.total_ms
                            };
                            let toast = if stream_res.usage.cached_tokens > 0 {
                                format!(
                                    "{} 流式就绪 (首帧 {}ms · {} 场景 · KV缓存 {:.0}%)",
                                    config.llm_model,
                                    vis_ms,
                                    vis_cnt,
                                    stream_res.usage.cache_hit_pct()
                                )
                            } else {
                                format!(
                                    "{} 流式就绪 (首帧 {}ms · {} 场景)",
                                    config.llm_model, vis_ms, vis_cnt
                                )
                            };
                            let _ = tx.send(DirectorMsg::StreamFinished {
                                epoch,
                                ledger: ledger.clone(),
                                toast,
                            });
                        } else {
                            ledger.record_failure();
                            ledger.save(&paths.ledger_file());
                            if !is_prefetch {
                                let _ = tx.send(DirectorMsg::Toast(
                                    "AI 输出未通过安全校验，继续使用本地规则导演".into(),
                                ));
                            }
                        }
                    }
                    Err(err) => {
                        ledger.record_failure();
                        ledger.save(&paths.ledger_file());
                        if !is_prefetch {
                            let friendly = if err.contains("402") || err.contains("Insufficient Balance") {
                                "云端余额不足，已无缝启用本地电影绘景引擎".to_string()
                            } else if err.contains("401") || err.contains("Unauthorized") {
                                "云端 API Key 无效，已启用本地电影绘景引擎".to_string()
                            } else if err.contains("429") {
                                "云端请求繁忙，已临时启用本地电影绘景引擎".to_string()
                            } else {
                                "云端连接波动，已无缝启用本地电影绘景引擎".to_string()
                            };
                            let _ = tx.send(DirectorMsg::Toast(friendly));
                        }
                    }
                }
            }
        }
    }
}

/// 低优先级曲库扫描、文件夹实时监听（`notify`）与索引持久化线程。
fn library_worker(rx: Receiver<LibraryJob>, tx: Sender<LibraryMsg>, paths: AppPaths) {
    use notify::{EventKind, RecursiveMode, Watcher};
    win32::set_current_thread_below_normal();

    let (watch_tx, watch_rx) = unbounded::<PathBuf>();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res {
            if matches!(ev.kind, EventKind::Create(_)) {
                for p in ev.paths {
                    if p.is_file() {
                        let _ = watch_tx.send(p);
                    }
                }
            }
        }
    })
    .ok();

    let mut watched_dirs: HashSet<PathBuf> = HashSet::new();
    if let Some(idx) = LibraryIndex::load(&paths.library_index()) {
        if let Some(w) = watcher.as_mut() {
            for r in idx.roots {
                if r.is_dir() && w.watch(&r, RecursiveMode::Recursive).is_ok() {
                    watched_dirs.insert(r);
                }
            }
        }
    }

    loop {
        crossbeam_channel::select! {
            recv(rx) -> msg => {
                let Ok(LibraryJob::ScanPaths(inputs)) = msg else { break };
                if let Some(w) = watcher.as_mut() {
                    for p in &inputs {
                        if p.is_dir() && !watched_dirs.contains(p) && w.watch(p, RecursiveMode::Recursive).is_ok() {
                            watched_dirs.insert(p.clone());
                        }
                    }
                }
                let tracks = scan_paths_for_tracks(&inputs);
                persist_and_emit(&paths, &inputs, tracks, &tx);
            }
            recv(watch_rx) -> msg => {
                if let Ok(new_file) = msg {
                    let tracks = scan_paths_for_tracks(std::slice::from_ref(&new_file));
                    if !tracks.is_empty() {
                        persist_and_emit(&paths, &[], tracks, &tx);
                    }
                }
            }
        }
    }
}

fn persist_and_emit(
    paths: &AppPaths,
    inputs: &[PathBuf],
    tracks: Vec<TrackEntry>,
    tx: &Sender<LibraryMsg>,
) {
    if !tracks.is_empty() {
        let mut idx = LibraryIndex::load(&paths.library_index()).unwrap_or(LibraryIndex {
            version: LibraryIndex::CURRENT_VERSION,
            roots: Vec::new(),
            tracks: Vec::new(),
        });
        for p in inputs {
            if p.is_dir() && !idx.roots.contains(p) {
                idx.roots.push(p.clone());
            }
        }
        for t in &tracks {
            if !idx.tracks.iter().any(|e| e.track_id == t.track_id) {
                idx.tracks.push(t.clone());
            }
        }
        let _ = idx.save_atomic(&paths.library_index());
    }
    let _ = tx.send(LibraryMsg::TracksScanned(tracks));
}

fn default_synth_scene() -> SceneScript {
    use luma_core::{BaseLayer, BlendMode, PaletteSpec, SceneTheme, StageLayout, SCENE_SCRIPT_VERSION};
    use std::collections::BTreeMap;
    SceneScript {
        version: SCENE_SCRIPT_VERSION,
        source: "Local Rule Director".into(),
        theme: SceneTheme {
            surface_mode: SurfaceMode::Dark,
            stage_layout: StageLayout::GalleryCenter,
            mood: vec!["nocturnal".into(), "calm".into()],
            palette: PaletteSpec {
                id: "film_teal_amber".into(),
                lightness_shift: 0.0,
                temperature_shift: 0.0,
                accent_chroma_scale: 1.0,
            },
            rationale: "胶片蓝金 · 极光与非对称光环".into(),
        },
        base_layers: vec![
            BaseLayer {
                id: "bg".into(),
                layer_type: "aurora_field".into(),
                blend: BlendMode::Normal,
                opacity: 1.0,
                init: BTreeMap::new(),
                params: BTreeMap::new(),
            },
            BaseLayer {
                id: "main".into(),
                layer_type: "halo_ring".into(),
                blend: BlendMode::Screen,
                opacity: 0.9,
                init: BTreeMap::new(),
                params: BTreeMap::new(),
            },
            BaseLayer {
                id: "particles".into(),
                layer_type: "particle_drift".into(),
                blend: BlendMode::Screen,
                opacity: 0.8,
                init: [("force_mode".into(), serde_json::json!("curl"))].into(),
                params: BTreeMap::new(),
            },
        ],
        timeline: vec![],
        cues: vec![],
        lyric_visuals: vec![],
    }
}

fn main() {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from));
    let paths = AppPaths::resolve(exe_dir.as_deref());
    win32::install_panic_minidump_hook(paths.logs_dir());

    let mut config = AppConfig::load(&paths.config_file());
    let mut initial_inputs = Vec::new();
    let mut smoke_exit_secs = None;
    let mut screenshot_path = None;
    let mut cli_session_flags = false;
    let mut open_ai = false;
    let mut open_library = false;
    let mut open_settings = false;
    let mut start_light = false;
    let mut start_motif: Option<VisualMotif> = None;
    let mut initial_prompt: Option<String> = None;
    let mut initial_seek_ms: Option<u64> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if let Some(secs) = arg.strip_prefix("--smoke-test=") {
            smoke_exit_secs = secs.parse::<f32>().ok();
            cli_session_flags = true;
        } else if arg == "--smoke-test" {
            smoke_exit_secs = Some(3.0);
            cli_session_flags = true;
        } else if let Some(sp) = arg.strip_prefix("--screenshot=") {
            screenshot_path = Some(PathBuf::from(sp));
            cli_session_flags = true;
        } else if let Some(mid) = arg.strip_prefix("--motif=") {
            start_motif = VisualMotif::from_str_id(mid);
            cli_session_flags = true;
        } else if let Some(pr) = arg.strip_prefix("--prompt=") {
            initial_prompt = Some(pr.to_string());
            cli_session_flags = true;
        } else if let Some(sk) = arg.strip_prefix("--seek=") {
            initial_seek_ms = sk.parse::<f32>().ok().map(|s| (s.max(0.0) * 1000.0) as u64);
            cli_session_flags = true;
        } else if arg == "--pure" {
            config.pure_mode = true;
            cli_session_flags = true;
        } else if arg == "--open-ai" {
            open_ai = true;
        } else if arg == "--open-library" {
            open_library = true;
        } else if arg == "--open-settings" {
            open_settings = true;
        } else if arg == "--light" {
            start_light = true;
            config.user_surface_pref = "light".into();
            cli_session_flags = true;
        } else if arg == "--set-api-key" {
            if let Some(key) = args.next() {
                match win32::save_api_key(&paths.secrets_file(), &key) {
                    Ok(()) => println!("[Luma] API Key 已通过 Windows DPAPI 加密写入本机密钥文件。"),
                    Err(e) => eprintln!("[Luma] 保存 API Key 失败: {e}"),
                }
                return;
            }
        } else {
            initial_inputs.push(PathBuf::from(arg));
        }
    }

    let event_loop = match EventLoop::new() {
        Ok(el) => el,
        Err(e) => {
            eprintln!("[Luma] 创建事件循环失败: {e}");
            return;
        }
    };
    event_loop.set_control_flow(ControlFlow::Poll);

    let mut app = LumaApp::new(
        paths,
        config,
        initial_inputs,
        smoke_exit_secs,
        screenshot_path,
        cli_session_flags,
        open_ai,
        open_library,
        open_settings,
        start_light,
        start_motif,
        initial_prompt,
        initial_seek_ms,
    );
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("[Luma] 事件循环异常退出: {e}");
    }
}
