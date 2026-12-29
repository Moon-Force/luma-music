//! Windows 原生 Edge WebView2（`wry 0.58`）现代 HTML 前端与开放式沙盒动态视觉舞台桥接：
//! - 所有前端资源通过 `include_bytes!` 编译进单文件 `luma.exe`，零外置目录、零外部网络请求；
//! - 通过 `luma://localhost/` 自定义协议提供 HTML/CSS/JS 与实时无损专辑封面 `/cover/<rev>.png`；
//! - 严格导航拦截 + 禁止弹窗 + `iframe sandbox="allow-scripts"` 孤立执行 LLM 生成的 HTML/SVG/Canvas2D 微场景；
//! - 切换纯净模式（`P`）时直接销毁 `WebUiHost`，100% 释放 WebView2 进程内存与显存。

use crate::cover::CoverArt;
use crate::ui::UiAction;
use crossbeam_channel::Sender;
use luma_core::{
    linear_to_srgb_u8, CuratedPalette, FeedbackKind, SurfaceMode, CURATED_PALETTES,
};
use serde::Serialize;
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[cfg(windows)]
use wry::{
    dpi::{PhysicalPosition, PhysicalSize},
    http::{header, Response, StatusCode},
    DragDropEvent, NewWindowResponse, Rect as WryRect, WebContext, WebView, WebViewBuilder,
};

const INDEX_HTML: &[u8] = include_bytes!("../assets/web/index.html");
const STYLE_CSS: &[u8] = include_bytes!("../assets/web/style.css");
const APP_JS: &[u8] = include_bytes!("../assets/web/app.js");
const STAGE_HTML: &[u8] = include_bytes!("../assets/web/stage.html");

/// 从前端 HTML/JS 发往 Rust 主循环的 IPC 事件。
#[derive(Debug, Clone)]
pub enum WebIpcEvent {
    Ready,
    Ui(UiAction),
    SetVolume(f32),
    VolumeRel(f32),
    SeekRel(i64),
    SubmitMood(String),
    ToggleHud,
    DroppedPaths(Vec<PathBuf>),
}

#[derive(Debug, Clone, Serialize)]
pub struct WebPalette {
    pub id: String,
    pub name: String,
    pub is_light: bool,
    pub bg: [u8; 3],
    pub primary: [u8; 3],
    pub secondary: [u8; 3],
    pub accent: [u8; 3],
}

impl WebPalette {
    pub fn from_palette(p: &CuratedPalette) -> Self {
        let to_u8 = |c: [f32; 3]| {
            [
                linear_to_srgb_u8(c[0]),
                linear_to_srgb_u8(c[1]),
                linear_to_srgb_u8(c[2]),
            ]
        };
        Self {
            id: p.id.to_string(),
            name: p.name.to_string(),
            is_light: p.surface == SurfaceMode::Light,
            bg: to_u8(p.bg),
            primary: to_u8(p.primary),
            secondary: to_u8(p.secondary),
            accent: to_u8(p.accent),
        }
    }
}

pub fn all_web_palettes() -> Vec<WebPalette> {
    CURATED_PALETTES
        .iter()
        .map(WebPalette::from_palette)
        .collect()
}

/// 将内存 RGBA 专辑封面编码为轻量 PNG 字节，供自定义协议 `/cover/<rev>.png` 即时输出。
pub fn encode_cover_png(cover: Option<&CoverArt>) -> Vec<u8> {
    let Some(c) = cover else {
        return Vec::new();
    };
    let Some(img) = image::RgbaImage::from_raw(c.width, c.height, c.rgba.clone()) else {
        return Vec::new();
    };
    let mut buf = std::io::Cursor::new(Vec::new());
    if img.write_to(&mut buf, image::ImageFormat::Png).is_ok() {
        buf.into_inner()
    } else {
        Vec::new()
    }
}

#[cfg(windows)]
pub struct WebUiHost {
    _context: WebContext,
    webview: WebView,
    cover_png: Arc<Mutex<Vec<u8>>>,
    pub ready: bool,
}

#[cfg(windows)]
impl WebUiHost {
    pub fn new(
        window: &winit::window::Window,
        user_data_dir: PathBuf,
        ipc_tx: Sender<WebIpcEvent>,
    ) -> Result<Self, String> {
        let _ = std::fs::create_dir_all(&user_data_dir);
        let cover_png = Arc::new(Mutex::new(Vec::<u8>::new()));
        let cover_for_proto = Arc::clone(&cover_png);

        let mut web_context = WebContext::new(Some(user_data_dir));
        let tx_ipc = ipc_tx.clone();
        let tx_drop = ipc_tx;

        let sz = window.inner_size();
        let bounds = WryRect {
            position: PhysicalPosition::new(0, 0).into(),
            size: PhysicalSize::new(sz.width.max(1), sz.height.max(1)).into(),
        };

        let webview = WebViewBuilder::new_with_web_context(&mut web_context)
            .with_bounds(bounds)
            .with_background_color((12, 18, 27, 255))
            .with_devtools(cfg!(debug_assertions))
            .with_hotkeys_zoom(false)
            .with_navigation_handler(|url| {
                url.starts_with("http://luma.localhost")
                    || url.starts_with("https://luma.localhost")
                    || url.starts_with("luma://")
                    || url == "about:blank"
            })
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_custom_protocol("luma".into(), move |_id, req| {
                let path = req.uri().path();
                let (status, mime, body): (StatusCode, &str, Cow<'static, [u8]>) = match path {
                    "/" | "/index.html" => (
                        StatusCode::OK,
                        "text/html; charset=utf-8",
                        Cow::Borrowed(INDEX_HTML),
                    ),
                    "/style.css" => (
                        StatusCode::OK,
                        "text/css; charset=utf-8",
                        Cow::Borrowed(STYLE_CSS),
                    ),
                    "/app.js" => (
                        StatusCode::OK,
                        "application/javascript; charset=utf-8",
                        Cow::Borrowed(APP_JS),
                    ),
                    "/stage.html" => (
                        StatusCode::OK,
                        "text/html; charset=utf-8",
                        Cow::Borrowed(STAGE_HTML),
                    ),
                    p if p.starts_with("/cover/") => {
                        let bytes = cover_for_proto
                            .lock()
                            .map(|g| g.clone())
                            .unwrap_or_default();
                        if bytes.is_empty() {
                            (StatusCode::NOT_FOUND, "text/plain", Cow::Borrowed(b""))
                        } else {
                            (StatusCode::OK, "image/png", Cow::Owned(bytes))
                        }
                    }
                    _ => (StatusCode::NOT_FOUND, "text/plain", Cow::Borrowed(b"Not Found")),
                };
                Response::builder()
                    .status(status)
                    .header(header::CONTENT_TYPE, mime)
                    .header("X-Content-Type-Options", "nosniff")
                    .header(header::CACHE_CONTROL, "no-store")
                    .body(body)
                    .unwrap_or_else(|_| Response::new(Cow::Borrowed(b"")))
            })
            .with_ipc_handler(move |req| {
                if let Some(ev) = parse_ipc_message(req.body()) {
                    let _ = tx_ipc.send(ev);
                }
            })
            .with_drag_drop_handler(move |ev| {
                if let DragDropEvent::Drop { paths, .. } = ev {
                    if !paths.is_empty() {
                        let _ = tx_drop.send(WebIpcEvent::DroppedPaths(paths));
                    }
                }
                true
            })
            .with_url("luma://localhost/index.html")
            .build(window)
            .map_err(|e| format!("初始化系统 WebView2 失败: {e}"))?;

        Ok(Self {
            _context: web_context,
            webview,
            cover_png,
            ready: false,
        })
    }

    pub fn update_cover(&self, cover: Option<&CoverArt>) {
        let png = encode_cover_png(cover);
        if let Ok(mut g) = self.cover_png.lock() {
            *g = png;
        }
    }

    pub fn resize(&self, width: u32, height: u32) {
        let bounds = WryRect {
            position: PhysicalPosition::new(0, 0).into(),
            size: PhysicalSize::new(width.max(1), height.max(1)).into(),
        };
        let _ = self.webview.set_bounds(bounds);
    }

    pub fn push_state<T: Serialize>(&self, payload: &T) {
        if let Ok(json) = serde_json::to_string(payload) {
            let script = format!("window.__lumaState && window.__lumaState({json});");
            let _ = self.webview.evaluate_script(&script);
        }
    }

    pub fn push_tick<T: Serialize>(&self, payload: &T) {
        if !self.ready {
            return;
        }
        if let Ok(json) = serde_json::to_string(payload) {
            let script = format!("window.__lumaTick && window.__lumaTick({json});");
            let _ = self.webview.evaluate_script(&script);
        }
    }
}

#[cfg(not(windows))]
pub struct WebUiHost {
    pub ready: bool,
}

#[cfg(not(windows))]
impl WebUiHost {
    pub fn new(
        _window: &winit::window::Window,
        _user_data_dir: PathBuf,
        _ipc_tx: Sender<WebIpcEvent>,
    ) -> Result<Self, String> {
        Err("非 Windows 平台禁用 WebView2".into())
    }
    pub fn update_cover(&self, _cover: Option<&CoverArt>) {}
    pub fn resize(&self, _width: u32, _height: u32) {}
    pub fn push_state<T: Serialize>(&self, _payload: &T) {}
    pub fn push_tick<T: Serialize>(&self, _payload: &T) {}
}

fn parse_ipc_message(body: &str) -> Option<WebIpcEvent> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let cmd = v.get("cmd")?.as_str()?;
    let ev = match cmd {
        "ready" => WebIpcEvent::Ready,
        "toggle_play" => WebIpcEvent::Ui(UiAction::TogglePlay),
        "prev_track" => WebIpcEvent::Ui(UiAction::PrevTrack),
        "next_track" => WebIpcEvent::Ui(UiAction::NextTrack),
        "cycle_play_mode" => WebIpcEvent::Ui(UiAction::CyclePlayMode),
        "toggle_mute" => WebIpcEvent::Ui(UiAction::ToggleMute),
        "open_files" => WebIpcEvent::Ui(UiAction::OpenFiles),
        "open_folder" => WebIpcEvent::Ui(UiAction::OpenFolder),
        "toggle_pure" => WebIpcEvent::Ui(UiAction::TogglePureMode),
        "toggle_mini" => WebIpcEvent::Ui(UiAction::ToggleMiniBar),
        "toggle_desktop_lyrics" => WebIpcEvent::Ui(UiAction::ToggleDesktopLyrics),
        "regenerate" => WebIpcEvent::Ui(UiAction::RegenerateLlm),
        "cycle_privacy" => WebIpcEvent::Ui(UiAction::CyclePrivacyMode),
        "cycle_director" => WebIpcEvent::Ui(UiAction::CycleDirectorMode),
        "cycle_replaygain" => WebIpcEvent::Ui(UiAction::CycleReplayGain),
        "cycle_wasapi" => WebIpcEvent::Ui(UiAction::CycleWasapiMode),
        "toggle_surface" => WebIpcEvent::Ui(UiAction::ToggleSurfacePref),
        "toggle_reduce_motion" => WebIpcEvent::Ui(UiAction::ToggleReduceMotion),
        "lyric_offset_plus" => WebIpcEvent::Ui(UiAction::AdjustLyricOffset(100)),
        "av_offset_minus" => WebIpcEvent::Ui(UiAction::AdjustAvOffset(-20)),
        "av_offset_plus" => WebIpcEvent::Ui(UiAction::AdjustAvOffset(20)),
        "export_m3u8" => WebIpcEvent::Ui(UiAction::ExportM3u8),
        "check_updates" => WebIpcEvent::Ui(UiAction::CheckUpdates),
        "win_min" => WebIpcEvent::Ui(UiAction::WindowMinimize),
        "win_max" => WebIpcEvent::Ui(UiAction::WindowToggleMaximize),
        "win_close" => WebIpcEvent::Ui(UiAction::WindowClose),
        "drag_window" => WebIpcEvent::Ui(UiAction::DragWindow),
        "toggle_hud" => WebIpcEvent::ToggleHud,
        "seek" => WebIpcEvent::Ui(UiAction::SeekMs(v.get("ms")?.as_u64()?)),
        "seek_rel" => WebIpcEvent::SeekRel(v.get("delta_ms")?.as_i64()?),
        "set_volume" => WebIpcEvent::SetVolume(v.get("volume")?.as_f64()? as f32),
        "volume_rel" => WebIpcEvent::VolumeRel(v.get("delta")?.as_f64()? as f32),
        "play_track" => WebIpcEvent::Ui(UiAction::PlayTrackIndex(v.get("index")?.as_u64()? as usize)),
        "preview_palette" => {
            WebIpcEvent::Ui(UiAction::PreviewPalette(v.get("index")?.as_u64()? as usize))
        }
        "submit_mood" => {
            let p = v.get("prompt")?.as_str()?.trim().to_string();
            if p.is_empty() {
                return None;
            }
            WebIpcEvent::SubmitMood(p)
        }
        "feedback" => {
            let k = match v.get("kind")?.as_str()? {
                "like" => FeedbackKind::Like,
                "dislike" => FeedbackKind::Dislike,
                "too_flashy" => FeedbackKind::TooFlashy,
                "too_plain" => FeedbackKind::TooPlain,
                _ => return None,
            };
            WebIpcEvent::Ui(UiAction::Feedback(k))
        }
        _ => return None,
    };
    Some(ev)
}
