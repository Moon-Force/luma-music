//! Luma Music — M0 技术验证 Spike 入口
//! 快捷键：
//! - 拖放任意 FLAC / MP3 / WAV / OGG / M4A 文件到窗口即可播放
//! - Space : 播放 / 暂停
//! - 1 ~ 4 : 切换内置策展画廊色板
//! - M     : 切回内置 120 BPM 氛围测试源
//! - F3    : 切换标题栏实时性能与内存占用（Private / WorkingSet / FPS / Underrun）

mod audio;
mod gfx;
mod telemetry;

use audio::AudioEngine;
use gfx::GfxStage;
use luma_core::{CuratedPalette, EnvelopeFollower, SignalSnapshot, SpringSmoother, CURATED_PALETTES};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use telemetry::{enable_dark_titlebar, query_memory_mb, Telemetry};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};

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
            // 氛围类走临界阻尼弹簧，律动类走快起慢落包络（v1.2 分策略平滑）
            energy: SpringSmoother::new(0.0, 28.0, 0.85),
            centroid: SpringSmoother::new(0.3, 18.0, 0.9),
            bass: EnvelopeFollower::new(0.012, 0.14),
            mid: EnvelopeFollower::new(0.018, 0.16),
            high: EnvelopeFollower::new(0.015, 0.12),
            beat: EnvelopeFollower::new(0.006, 0.22),
        }
    }

    fn step(&mut self, raw: SignalSnapshot, dt: f32) -> SignalSnapshot {
        SignalSnapshot {
            rms: raw.rms,
            bass: self.bass.update(raw.bass, dt),
            low_mid: raw.low_mid,
            mid: self.mid.update(raw.mid, dt),
            high: self.high.update(raw.high, dt),
            energy: self.energy.update(raw.energy, dt),
            centroid: self.centroid.update(raw.centroid, dt),
            flux: raw.flux,
            beat_env: self.beat.update(raw.beat_env, dt),
            beat_confidence: raw.beat_confidence,
            play_time_sec: raw.play_time_sec,
        }
    }
}

struct LumaApp {
    initial_file: Option<PathBuf>,
    window: Option<Arc<Window>>,
    gfx: Option<GfxStage>,
    audio: Option<AudioEngine>,
    start_time: Instant,
    last_frame: Instant,
    last_hud_update: Instant,
    minimized: bool,
    show_hud: bool,
    palette_idx: usize,
    current_palette: CuratedPalette,
    smooth: SmoothedSignals,
    telemetry: Telemetry,
}

impl LumaApp {
    fn new(initial_file: Option<PathBuf>) -> Self {
        let now = Instant::now();
        Self {
            initial_file,
            window: None,
            gfx: None,
            audio: None,
            start_time: now,
            last_frame: now,
            last_hud_update: now,
            minimized: false,
            show_hud: true,
            palette_idx: 0,
            current_palette: CURATED_PALETTES[0],
            smooth: SmoothedSignals::new(),
            telemetry: Telemetry::new(),
        }
    }

    fn blend_palette(&mut self, dt: f32) {
        let target = &CURATED_PALETTES[self.palette_idx];
        let k = 1.0 - (-dt * 3.5).exp();
        let lerp3 = |a: &mut [f32; 3], b: [f32; 3]| {
            for i in 0..3 {
                a[i] += (b[i] - a[i]) * k;
            }
        };
        lerp3(&mut self.current_palette.bg, target.bg);
        lerp3(&mut self.current_palette.primary, target.primary);
        lerp3(&mut self.current_palette.secondary, target.secondary);
        lerp3(&mut self.current_palette.accent, target.accent);
        self.current_palette.name = target.name;
    }

    fn update_title(&self) {
        let Some(window) = &self.window else { return };
        let track = self
            .audio
            .as_ref()
            .map(|a| a.shared.track_label())
            .unwrap_or_else(|| "No Audio".to_string());

        if self.show_hud {
            let (priv_mb, ws_mb) = query_memory_mb();
            let title = format!(
                "Luma M0 | {} | {:.0} FPS · {:.2}ms | Priv {:.1}MB / WS {:.1}MB | Underrun {} | [1-4色板 Space暂停 F3]",
                track,
                self.telemetry.fps_ema,
                self.telemetry.submit_ms_ema,
                priv_mb,
                ws_mb,
                self.telemetry.underruns(),
            );
            window.set_title(&title);
        } else {
            window.set_title(&format!("Luma — {track}"));
        }
    }
}

impl ApplicationHandler for LumaApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("Luma M0 — 初始化中...")
            .with_inner_size(LogicalSize::new(1120.0, 680.0));

        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("[Luma] 创建窗口失败: {e}");
                event_loop.exit();
                return;
            }
        };

        if let Ok(handle) = window.window_handle() {
            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                enable_dark_titlebar(win32.hwnd.get());
            }
        }

        match GfxStage::new(Arc::clone(&window)) {
            Ok(stage) => self.gfx = Some(stage),
            Err(e) => {
                eprintln!("[Luma] 初始化 GPU 舞台失败: {e}");
                event_loop.exit();
                return;
            }
        }

        match AudioEngine::start(self.initial_file.take()) {
            Ok(engine) => self.audio = Some(engine),
            Err(e) => eprintln!("[Luma] 音频启动失败（继续以纯视觉模式运行）: {e}"),
        }

        self.window = Some(window);
        self.update_title();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(new_size) => {
                self.minimized = new_size.width == 0 || new_size.height == 0;
                if !self.minimized {
                    if let Some(gfx) = &mut self.gfx {
                        gfx.resize(new_size);
                    }
                }
            }
            WindowEvent::DroppedFile(path) => {
                if let Some(audio) = &self.audio {
                    audio.load_file(path);
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    match code {
                        KeyCode::Space => {
                            if let Some(audio) = &self.audio {
                                audio.toggle_pause();
                            }
                        }
                        KeyCode::KeyM => {
                            if let Some(audio) = &self.audio {
                                audio.use_synth();
                            }
                        }
                        KeyCode::F3 => {
                            self.show_hud = !self.show_hud;
                            self.update_title();
                        }
                        KeyCode::Digit1 => self.palette_idx = 0,
                        KeyCode::Digit2 => self.palette_idx = 1,
                        KeyCode::Digit3 => self.palette_idx = 2,
                        KeyCode::Digit4 => self.palette_idx = 3,
                        KeyCode::Escape => event_loop.exit(),
                        _ => {}
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                // 最小化时跳过渲染与提交，GPU 占用归零（v1.2 硬优化）
                if self.minimized {
                    return;
                }
                let now = Instant::now();
                let dt = now.duration_since(self.last_frame).as_secs_f32().clamp(0.001, 0.1);
                self.last_frame = now;
                let elapsed = now.duration_since(self.start_time).as_secs_f32();

                let raw = self
                    .audio
                    .as_ref()
                    .map(|a| a.shared.snapshot())
                    .unwrap_or_default();
                let sig = self.smooth.step(raw, dt);
                self.blend_palette(dt);

                if let Some(gfx) = &mut self.gfx {
                    let t0 = Instant::now();
                    match gfx.render(elapsed, dt, &sig, &self.current_palette) {
                        Ok(()) => {
                            let submit_ms = t0.elapsed().as_secs_f32() * 1000.0;
                            self.telemetry.record_frame(dt, submit_ms);
                        }
                        Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                            gfx.reconfigure();
                        }
                        Err(wgpu::SurfaceError::OutOfMemory) => {
                            eprintln!("[Luma GFX] 显存不足，退出。");
                            event_loop.exit();
                        }
                        Err(wgpu::SurfaceError::Timeout | wgpu::SurfaceError::Other) => {}
                    }
                }

                if now.duration_since(self.last_hud_update).as_millis() >= 500 {
                    self.last_hud_update = now;
                    self.update_title();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if !self.minimized {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
    }
}

fn main() {
    let initial_file = std::env::args().nth(1).map(PathBuf::from);
    let event_loop = match EventLoop::new() {
        Ok(el) => el,
        Err(e) => {
            eprintln!("[Luma] 创建事件循环失败: {e}");
            return;
        }
    };
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = LumaApp::new(initial_file);
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("[Luma] 事件循环异常退出: {e}");
    }
}
