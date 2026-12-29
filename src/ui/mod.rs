//! Apple Music + 椒盐音乐 (Salt Player) + Liquid Glass 融合风格画廊级极简 UI：
//! - 无边框全出血窗口（顶部零通栏横框，仅右上角极简无框微图标 + 窗口控制，2.5s 自动隐没）
//! - 宽屏经典双栏：左 42% 超大圆角专辑封面（多层环境色投影 + 呼吸缩放 + 黑胶唱片兜底）+ 流畅进度/播放/音量控制，
//!   右 58% 零黑框裸浮巨字弹簧歌词（32px 柔羽化逐字亮起 + 景深透明衰减 + 点击任意行跳转）
//! - 纯音乐无歌词自动优雅居中展示大封面与流光舞台
//! - 真实 GPU Liquid Glass 毛玻璃浮层：AI 导演灵感面板 (`✦`)、队列抽屉 (`☰`)、设置与形态面板 (`⋯`)

pub mod canvas_render;
pub mod cpu_raster;
pub mod egui_ui;

use crate::cover::CoverArt;
use cpu_raster::{DisplayList, DrawCmd, TextAlign, VectorIcon};
use luma_core::{
    linear_to_srgb_u8, AppConfig, CuratedPalette, FeedbackKind, LyricsDoc, PlayMode, PlayQueue,
    QualityTier, SceneScript, SignalSnapshot, StageLayout, SurfaceMode, TokenLedger, VisualMotif,
    CURATED_PALETTES,
};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowMode {
    Immersive,
    MiniBar,
    DesktopLyrics,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    TogglePlay,
    PrevTrack,
    NextTrack,
    CyclePlayMode,
    SeekMs(u64),
    ToggleMute,
    OpenFiles,
    OpenFolder,
    TogglePureMode,
    ToggleMiniBar,
    ToggleDesktopLyrics,
    ToggleAiPopover,
    ToggleLibraryDrawer,
    ToggleSettingsDrawer,
    FocusMoodInput,
    RegenerateLlm,
    PreviewPalette(usize),
    PreviewMotif(VisualMotif),
    Feedback(FeedbackKind),
    PlayTrackIndex(usize),
    CyclePrivacyMode,
    CycleDirectorMode,
    CycleReplayGain,
    CycleWasapiMode,
    AdjustLyricOffset(i64),
    AdjustAvOffset(i64),
    StartClickCalibrator,
    ToggleReduceMotion,
    ToggleSurfacePref,
    CycleQualityLock,
    ExportM3u8,
    CheckUpdates,
    WindowMinimize,
    WindowToggleMaximize,
    WindowClose,
    DragWindow,
}

#[derive(Debug, Clone)]
pub struct HitZone {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub action: UiAction,
}

impl HitZone {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        self.w > 0.0
            && self.h > 0.0
            && px >= self.x
            && px <= self.x + self.w
            && py >= self.y
            && py <= self.y + self.h
    }

    pub fn to_arr(self) -> [f32; 4] {
        [self.x, self.y, self.w, self.h]
    }
}

pub struct UiFrameInput<'a> {
    pub width: f32,
    pub height: f32,
    pub window_mode: WindowMode,
    pub pure_mode: bool,
    pub paused: bool,
    pub muted: bool,
    pub controls_alpha: f32,
    pub cursor_pos: (f32, f32),
    pub cover_scale: f32,
    pub vinyl_angle: f32,
    pub lyric_scroll_pos: f32,
    pub show_hud: bool,
    pub show_ai_popover: bool,
    pub show_library: bool,
    pub show_settings: bool,
    pub mood_focused: bool,
    pub mood_text: &'a str,
    pub ime_preedit: &'a str,
    pub library_scroll: usize,
    pub queue: &'a PlayQueue,
    pub track_title: &'a str,
    pub track_artist: &'a str,
    pub format_badge: &'a str,
    pub duration_ms: u64,
    pub position_ms: u64,
    pub lyrics: &'a LyricsDoc,
    pub active_lyric_idx: Option<usize>,
    pub word_progress: f32,
    pub active_echo_word: Option<(&'a str, f32)>,
    pub active_motif: VisualMotif,
    pub motif_locked: bool,
    pub cover: Option<&'a CoverArt>,
    pub scene: &'a SceneScript,
    pub palette: &'a CuratedPalette,
    pub signal: &'a SignalSnapshot,
    pub config: &'a AppConfig,
    pub ledger: &'a TokenLedger,
    pub quality_tier: QualityTier,
    pub fps_ema: f32,
    pub submit_ms: f32,
    pub mem_private_mb: f32,
    pub mem_ws_mb: f32,
    pub underruns: u64,
    pub flicker_blocks: u64,
    pub status_toast: Option<&'a str>,
    pub device_name: &'a str,
}

#[derive(Default)]
pub struct UiLayoutOutput {
    pub hits: Vec<HitZone>,
    pub seek_bar: Rect,
    pub volume_bar: Rect,
    pub glass_rect0: Rect,
    pub glass_rect1: Rect,
    pub glass_radius0: f32,
    pub glass_radius1: f32,
    pub split_scrim: f32,
    pub lyrics_on_right: bool,
}

fn fmt_ms(ms: u64) -> String {
    let secs = ms / 1000;
    format!("{}:{:02}", secs / 60, secs % 60)
}

fn rgb_from_linear(lin: [f32; 3]) -> [u8; 3] {
    [
        linear_to_srgb_u8(lin[0]),
        linear_to_srgb_u8(lin[1]),
        linear_to_srgb_u8(lin[2]),
    ]
}

fn with_alpha(rgb: [u8; 3], a: u8) -> [u8; 4] {
    [rgb[0], rgb[1], rgb[2], a]
}

fn mul_alpha(c: [u8; 4], scale: f32) -> [u8; 4] {
    [c[0], c[1], c[2], ((c[3] as f32 * scale.clamp(0.0, 1.0)) as u8)]
}

/// 构建全套画廊级极简 UI DisplayList 与精准交互命中区。
pub fn build_ui_display_list(inp: &UiFrameInput<'_>, list: &mut DisplayList) -> UiLayoutOutput {
    list.clear();
    let mut out = UiLayoutOutput::default();
    let is_light = inp.palette.surface == SurfaceMode::Light;
    let w = inp.width;
    let h = inp.height;
    let (mx, my) = inp.cursor_pos;

    let pri_rgb = rgb_from_linear(inp.palette.primary);
    let sec_rgb = rgb_from_linear(inp.palette.secondary);
    let acc_rgb = rgb_from_linear(inp.palette.accent);

    let fg_main = if is_light { [24, 26, 32, 255] } else { [248, 249, 252, 255] };
    let fg_sub = if is_light { [30, 34, 42, 175] } else { [238, 241, 248, 178] };
    let fg_dim = if is_light { [30, 34, 42, 108] } else { [235, 238, 246, 112] };
    let accent = with_alpha(acc_rgb, 255);
    let accent_soft = with_alpha(acc_rgb, if is_light { 44 } else { 54 });
    let hover_pill = if is_light { [24, 26, 32, 22] } else { [255, 255, 255, 28] };
    let subtle_line = if is_light { [24, 26, 32, 28] } else { [255, 255, 255, 28] };
    // 纯净模式无 GPU 毛玻璃缓冲时使用精致哑光半透底色；沉浸模式用极薄高光透底交给 GPU glass_fs 模糊折射
    let glass_overlay_fill = if inp.pure_mode {
        if is_light { [248, 246, 241, 245] } else { [20, 22, 29, 246] }
    } else if is_light {
        [255, 254, 250, 48]
    } else {
        [255, 255, 255, 10]
    };
    let glass_border = if is_light { [24, 26, 32, 34] } else { [255, 255, 255, 38] };
    let text_shadow: u8 = if is_light { 0 } else { 58 };

    // -------------------------------------------------------------------------
    // 形态 1：迷你桌面条（400x84 无边框精致悬浮玻璃胶囊）
    // -------------------------------------------------------------------------
    if inp.window_mode == WindowMode::MiniBar {
        let card = Rect { x: 4.0, y: 4.0, w: w - 8.0, h: h - 8.0 };
        out.glass_rect0 = card;
        out.glass_radius0 = 18.0;
        list.push(DrawCmd::RoundedRect {
            x: card.x,
            y: card.y,
            w: card.w,
            h: card.h,
            radius: 18.0,
            fill: glass_overlay_fill,
            border: glass_border,
            border_w: 1.0,
        });
        out.hits.push(HitZone {
            x: card.x,
            y: card.y,
            w: card.w,
            h: card.h,
            action: UiAction::DragWindow,
        });

        let cov_sz = (h - 28.0).clamp(42.0, 56.0);
        let cov_y = (h - cov_sz) * 0.5;
        if let Some(cov) = inp.cover {
            list.push(DrawCmd::Image {
                x: 14.0,
                y: cov_y,
                w: cov_sz,
                h: cov_sz,
                radius: 10.0,
                img_w: cov.width,
                img_h: cov.height,
                rgba: Arc::new(cov.rgba.clone()),
                rim_alpha: 50,
            });
        } else {
            list.push(DrawCmd::VinylCover {
                x: 14.0,
                y: cov_y,
                size: cov_sz,
                radius: 10.0,
                angle_rad: inp.vinyl_angle,
                primary: pri_rgb,
                secondary: sec_rgb,
                accent: acc_rgb,
                is_light,
            });
        }

        let tx = 14.0 + cov_sz + 12.0;
        let tw = (w - tx - 122.0).max(80.0);
        list.push(DrawCmd::Text {
            x: tx,
            y: cov_y + 6.0,
            max_w: tw,
            text: inp.track_title.to_string(),
            size: 14.0,
            bold: true,
            color: fg_main,
            align: TextAlign::Left,
            shadow_alpha: text_shadow / 2,
            wipe: None,
        });
        let sub_line = inp
            .active_lyric_idx
            .and_then(|i| inp.lyrics.lines.get(i))
            .map(|l| l.text.as_str())
            .unwrap_or(inp.track_artist);
        list.push(DrawCmd::Text {
            x: tx,
            y: cov_y + 28.0,
            max_w: tw,
            text: sub_line.to_string(),
            size: 12.0,
            bold: false,
            color: fg_sub,
            align: TextAlign::Left,
            shadow_alpha: 0,
            wipe: None,
        });

        let prog = if inp.duration_ms > 0 {
            (inp.position_ms as f32 / inp.duration_ms as f32).clamp(0.0, 1.0)
        } else {
            (inp.signal.play_time_sec % 60.0) / 60.0
        };
        list.push(DrawCmd::RoundedRect {
            x: 16.0,
            y: h - 9.0,
            w: (w - 32.0) * prog,
            h: 2.5,
            radius: 1.25,
            fill: accent,
            border: [0, 0, 0, 0],
            border_w: 0.0,
        });

        let cy = h * 0.5;
        add_circle_icon_btn(
            list,
            &mut out.hits,
            w - 94.0,
            cy,
            18.0,
            if inp.paused { VectorIcon::Play } else { VectorIcon::Pause },
            14.0,
            if is_light { [24, 26, 32, 240] } else { [255, 255, 255, 242] },
            if is_light { [255, 255, 255, 255] } else { [18, 20, 26, 255] },
            mx,
            my,
            UiAction::TogglePlay,
        );
        add_frameless_icon_btn(
            list,
            &mut out.hits,
            w - 58.0,
            cy,
            16.0,
            VectorIcon::Next,
            15.0,
            fg_main,
            hover_pill,
            false,
            mx,
            my,
            UiAction::NextTrack,
        );
        add_frameless_icon_btn(
            list,
            &mut out.hits,
            w - 26.0,
            cy,
            15.0,
            VectorIcon::Mini,
            14.0,
            fg_sub,
            hover_pill,
            false,
            mx,
            my,
            UiAction::ToggleMiniBar,
        );
        return out;
    }

    // -------------------------------------------------------------------------
    // 形态 2：桌面悬浮歌词（极净裸字 + 悬停柔和玻璃底条）
    // -------------------------------------------------------------------------
    if inp.window_mode == WindowMode::DesktopLyrics {
        let cur = inp
            .active_lyric_idx
            .and_then(|i| inp.lyrics.lines.get(i))
            .map(|l| l.text.as_str())
            .unwrap_or(inp.track_title);
        let pill = Rect { x: 8.0, y: 6.0, w: w - 16.0, h: h - 12.0 };
        out.glass_rect0 = pill;
        out.glass_radius0 = 20.0;
        list.push(DrawCmd::RoundedRect {
            x: pill.x,
            y: pill.y,
            w: pill.w,
            h: pill.h,
            radius: 20.0,
            fill: glass_overlay_fill,
            border: glass_border,
            border_w: 1.0,
        });
        out.hits.push(HitZone {
            x: pill.x,
            y: pill.y,
            w: pill.w,
            h: pill.h,
            action: UiAction::DragWindow,
        });
        list.push(DrawCmd::Text {
            x: 24.0,
            y: (h - 40.0) * 0.5,
            max_w: w - 48.0,
            text: cur.to_string(),
            size: 30.0,
            bold: true,
            color: fg_main,
            align: TextAlign::Center,
            shadow_alpha: 130,
            wipe: Some((inp.word_progress, if is_light { accent } else { [255, 255, 255, 255] })),
        });
        return out;
    }

    // -------------------------------------------------------------------------
    // 形态 3：沉浸模式 / 纯净模式主舞台（Apple Music + 椒盐融合风）
    // -------------------------------------------------------------------------

    // 3.1 顶部隐形原生窗口拖拽条（零视觉横栏！占满顶部 48px 空白）
    out.hits.push(HitZone {
        x: 0.0,
        y: 0.0,
        w,
        h: 48.0,
        action: UiAction::DragWindow,
    });

    // 3.2 Slot 1 巨幅意象背景衬字（lyric_echo，opacity 0.06–0.09 极克制画廊感）
    if let Some((word, strength)) = inp.active_echo_word {
        let a = (strength.clamp(0.0, 1.0) * 22.0) as u8;
        if a > 2 {
            list.push(DrawCmd::Text {
                x: 40.0,
                y: h * 0.19,
                max_w: w - 80.0,
                text: word.to_string(),
                size: (h * 0.28).clamp(84.0, 210.0),
                bold: true,
                color: [fg_main[0], fg_main[1], fg_main[2], a],
                align: TextAlign::Center,
                shadow_alpha: 0,
                wipe: None,
            });
        }
    }

    // 3.3 计算舞台构图：有歌词宽屏走 Apple Music 左大封面 + 右裸浮巨字歌词；无歌词纯音乐自动居中英雄展示
    let has_lyrics = !inp.lyrics.lines.is_empty();
    let use_split = has_lyrics && w >= 780.0 && inp.scene.theme.stage_layout != StageLayout::MinimalBottom;
    let flip_poetic = use_split && inp.scene.theme.stage_layout == StageLayout::PoeticVertical;

    if use_split {
        out.split_scrim = 0.85;
        out.lyrics_on_right = !flip_poetic;
    } else {
        out.split_scrim = 0.25;
        out.lyrics_on_right = true;
    }

    // 左侧（或居中）大封面 + 元信息 + 进度条 + 播放控 + 音量条
    let art_base = if use_split {
        (h * 0.40).min(w * 0.28).clamp(200.0, 310.0)
    } else if inp.scene.theme.stage_layout == StageLayout::MinimalBottom && has_lyrics {
        (h * 0.28).clamp(160.0, 220.0)
    } else {
        (h * 0.43).clamp(210.0, 316.0)
    };
    let panel_w = art_base.max(286.0);
    let total_ctrl_h = art_base + 22.0 + 50.0 + 20.0 + 30.0 + 18.0 + 56.0 + 18.0 + 22.0;

    let (col_cx, art_top_y) = if use_split {
        let cx = if flip_poetic { w * 0.74 } else { w * 0.25 };
        let ty = ((h - total_ctrl_h) * 0.5 + 8.0).max(52.0);
        (cx, ty)
    } else if inp.scene.theme.stage_layout == StageLayout::MinimalBottom && has_lyrics {
        (w * 0.5, (h - total_ctrl_h - 32.0).max(160.0))
    } else {
        (w * 0.5, ((h - total_ctrl_h) * 0.5 + 8.0).max(52.0))
    };

    // 呼吸微缩放封面（Apple Music 精髓：播放 1.0x 舒展，暂停 0.93x 沉静）
    let scale = inp.cover_scale.clamp(0.88, 1.05);
    let art_sz = art_base * scale;
    let art_x = col_cx - art_sz * 0.5;
    let art_y = art_top_y + (art_base - art_sz) * 0.5;
    let art_radius = (art_sz * 0.072).clamp(14.0, 22.0);

    // 双层柔和环境投影（主色漫反射光晕 + 底部深沉实体落影）
    if !is_light {
        list.push(DrawCmd::DropShadow {
            x: art_x,
            y: art_y,
            w: art_sz,
            h: art_sz,
            radius: art_radius,
            spread: 36.0,
            offset_y: 16.0,
            color: [pri_rgb[0], pri_rgb[1], pri_rgb[2], 64],
        });
    }
    list.push(DrawCmd::DropShadow {
        x: art_x,
        y: art_y,
        w: art_sz,
        h: art_sz,
        radius: art_radius,
        spread: 22.0,
        offset_y: 18.0,
        color: if is_light { [20, 22, 30, 48] } else { [0, 0, 0, 128] },
    });

    if let Some(cov) = inp.cover {
        list.push(DrawCmd::Image {
            x: art_x,
            y: art_y,
            w: art_sz,
            h: art_sz,
            radius: art_radius,
            img_w: cov.width,
            img_h: cov.height,
            rgba: Arc::new(cov.rgba.clone()),
            rim_alpha: if is_light { 90 } else { 64 },
        });
    } else {
        list.push(DrawCmd::VinylCover {
            x: art_x,
            y: art_y,
            size: art_sz,
            radius: art_radius,
            angle_rad: inp.vinyl_angle,
            primary: pri_rgb,
            secondary: sec_rgb,
            accent: acc_rgb,
            is_light,
        });
    }

    // 曲名 + 歌手 + 无损音质徽标（给封面下方留足柔和投影呼吸间距）
    let ctrl_x = col_cx - panel_w * 0.5;
    let info_y = art_top_y + art_base + 28.0;
    let info_align = if use_split { TextAlign::Left } else { TextAlign::Center };
    list.push(DrawCmd::Text {
        x: ctrl_x,
        y: info_y,
        max_w: panel_w,
        text: inp.track_title.to_string(),
        size: 21.0,
        bold: true,
        color: fg_main,
        align: info_align,
        shadow_alpha: text_shadow,
        wipe: None,
    });
    list.push(DrawCmd::Text {
        x: ctrl_x,
        y: info_y + 30.0,
        max_w: panel_w,
        text: format!("{}  ·  {}", inp.track_artist, inp.format_badge),
        size: 13.0,
        bold: false,
        color: fg_sub,
        align: info_align,
        shadow_alpha: text_shadow / 2,
        wipe: None,
    });

    // 流畅连续进度条（Hover 自动加粗并亮起发光滑块圆点）
    let scrub_y = info_y + 64.0;
    let scrub_hit = Rect { x: ctrl_x - 6.0, y: scrub_y - 10.0, w: panel_w + 12.0, h: 24.0 };
    out.seek_bar = Rect { x: ctrl_x, y: scrub_y - 10.0, w: panel_w, h: 24.0 };
    let scrub_hover = scrub_hit.contains(mx, my);
    let track_h = if scrub_hover { 6.0 } else { 4.0 };
    let track_y = scrub_y + (6.0 - track_h) * 0.5;
    let prog = if inp.duration_ms > 0 {
        (inp.position_ms as f32 / inp.duration_ms as f32).clamp(0.0, 1.0)
    } else {
        (inp.signal.play_time_sec % 60.0) / 60.0
    };
    list.push(DrawCmd::RoundedRect {
        x: ctrl_x,
        y: track_y,
        w: panel_w,
        h: track_h,
        radius: track_h * 0.5,
        fill: if is_light { [24, 26, 32, 34] } else { [255, 255, 255, 48] },
        border: [0, 0, 0, 0],
        border_w: 0.0,
    });
    let fill_w = (panel_w * prog).max(track_h);
    let prog_col = if is_light { [28, 30, 38, 225] } else { [255, 255, 255, 238] };
    list.push(DrawCmd::RoundedRect {
        x: ctrl_x,
        y: track_y,
        w: fill_w,
        h: track_h,
        radius: track_h * 0.5,
        fill: prog_col,
        border: [0, 0, 0, 0],
        border_w: 0.0,
    });
    if scrub_hover {
        let kx = ctrl_x + panel_w * prog;
        let ky = track_y + track_h * 0.5;
        list.push(DrawCmd::Circle {
            cx: kx,
            cy: ky,
            r: 6.5,
            fill: prog_col,
            border: [0, 0, 0, 35],
            border_w: 1.0,
        });
    }
    list.push(DrawCmd::Text {
        x: ctrl_x,
        y: scrub_y + 12.0,
        max_w: 64.0,
        text: fmt_ms(inp.position_ms),
        size: 11.0,
        bold: false,
        color: fg_dim,
        align: TextAlign::Left,
        shadow_alpha: 0,
        wipe: None,
    });
    list.push(DrawCmd::Text {
        x: ctrl_x + panel_w - 64.0,
        y: scrub_y + 12.0,
        max_w: 64.0,
        text: if inp.duration_ms > 0 { fmt_ms(inp.duration_ms) } else { "∞".into() },
        size: 11.0,
        bold: false,
        color: fg_dim,
        align: TextAlign::Right,
        shadow_alpha: 0,
        wipe: None,
    });

    // 播放主控区：极简无框矢量图标 + 居中 54px 高亮大圆主播放键
    let trans_cy = scrub_y + 58.0;
    let mode_icon = match inp.queue.mode {
        PlayMode::Shuffle => VectorIcon::Shuffle,
        PlayMode::RepeatAll => VectorIcon::Repeat,
        PlayMode::RepeatOne => VectorIcon::RepeatOne,
        PlayMode::Sequential => VectorIcon::Sequential,
    };
    let mode_active = inp.queue.mode != PlayMode::Sequential;
    add_frameless_icon_btn(
        list,
        &mut out.hits,
        col_cx - 114.0,
        trans_cy,
        18.0,
        mode_icon,
        15.0,
        if mode_active { accent } else { fg_sub },
        hover_pill,
        false,
        mx,
        my,
        UiAction::CyclePlayMode,
    );
    add_frameless_icon_btn(
        list,
        &mut out.hits,
        col_cx - 60.0,
        trans_cy,
        20.0,
        VectorIcon::Prev,
        19.0,
        fg_main,
        hover_pill,
        false,
        mx,
        my,
        UiAction::PrevTrack,
    );
    // 主播放大圆钮（悬停微涨 + 柔和阴影）
    let play_hover = (mx - col_cx).hypot(my - trans_cy) <= 29.0;
    let play_r = if play_hover { 28.5 } else { 27.0 };
    list.push(DrawCmd::DropShadow {
        x: col_cx - play_r,
        y: trans_cy - play_r,
        w: play_r * 2.0,
        h: play_r * 2.0,
        radius: play_r,
        spread: 14.0,
        offset_y: 6.0,
        color: if is_light { [0, 0, 0, 38] } else { [0, 0, 0, 95] },
    });
    add_circle_icon_btn(
        list,
        &mut out.hits,
        col_cx,
        trans_cy,
        play_r,
        if inp.paused { VectorIcon::Play } else { VectorIcon::Pause },
        20.0,
        if is_light { [24, 26, 32, 248] } else { [255, 255, 255, 248] },
        if is_light { [255, 255, 255, 255] } else { [16, 18, 24, 255] },
        mx,
        my,
        UiAction::TogglePlay,
    );
    add_frameless_icon_btn(
        list,
        &mut out.hits,
        col_cx + 60.0,
        trans_cy,
        20.0,
        VectorIcon::Next,
        19.0,
        fg_main,
        hover_pill,
        false,
        mx,
        my,
        UiAction::NextTrack,
    );
    add_frameless_icon_btn(
        list,
        &mut out.hits,
        col_cx + 114.0,
        trans_cy,
        18.0,
        VectorIcon::Folder,
        16.0,
        fg_sub,
        hover_pill,
        false,
        mx,
        my,
        UiAction::OpenFiles,
    );

    // 精致内联音量滑块（扬声器静音图标 + 平滑拖动细线）
    let vol_cy = trans_cy + 46.0;
    let vol_w = (panel_w * 0.64).clamp(150.0, 220.0);
    let vol_start_x = col_cx - vol_w * 0.5;
    add_frameless_icon_btn(
        list,
        &mut out.hits,
        vol_start_x - 16.0,
        vol_cy,
        14.0,
        if inp.muted || inp.config.volume <= 0.005 {
            VectorIcon::VolumeMuted
        } else {
            VectorIcon::VolumeHigh
        },
        14.0,
        fg_sub,
        hover_pill,
        false,
        mx,
        my,
        UiAction::ToggleMute,
    );
    let vbar_x = vol_start_x + 6.0;
    let vbar_w = vol_w - 6.0;
    out.volume_bar = Rect { x: vbar_x, y: vol_cy - 10.0, w: vbar_w, h: 20.0 };
    let v_hover = out.volume_bar.contains(mx, my);
    let v_h = if v_hover { 5.0 } else { 3.5 };
    let v_ratio = if inp.muted { 0.0 } else { inp.config.volume.clamp(0.0, 1.0) };
    list.push(DrawCmd::RoundedRect {
        x: vbar_x,
        y: vol_cy - v_h * 0.5,
        w: vbar_w,
        h: v_h,
        radius: v_h * 0.5,
        fill: if is_light { [24, 26, 32, 30] } else { [255, 255, 255, 42] },
        border: [0, 0, 0, 0],
        border_w: 0.0,
    });
    list.push(DrawCmd::RoundedRect {
        x: vbar_x,
        y: vol_cy - v_h * 0.5,
        w: (vbar_w * v_ratio).max(v_h),
        h: v_h,
        radius: v_h * 0.5,
        fill: if is_light { [28, 30, 38, 195] } else { [255, 255, 255, 210] },
        border: [0, 0, 0, 0],
        border_w: 0.0,
    });
    if v_hover {
        list.push(DrawCmd::Circle {
            cx: vbar_x + vbar_w * v_ratio,
            cy: vol_cy,
            r: 5.5,
            fill: prog_col,
            border: [0, 0, 0, 30],
            border_w: 1.0,
        });
    }

    // -------------------------------------------------------------------------
    // 3.4 右侧裸浮巨字弹簧滚动歌词舞台（Apple Music / 椒盐核心体验，零灰色大框！）
    // -------------------------------------------------------------------------
    if use_split {
        let (lyr_x, lyr_w, lyr_align) = if flip_poetic {
            let x = 56.0;
            let rw = (w * 0.48 - 70.0).max(260.0);
            // PoeticVertical 模式右侧饰以一根 1.5px 细雅策展色竖线
            list.push(DrawCmd::RoundedRect {
                x: x + rw + 18.0,
                y: h * 0.18,
                w: 1.5,
                h: h * 0.64,
                radius: 1.0,
                fill: with_alpha(acc_rgb, 110),
                border: [0, 0, 0, 0],
                border_w: 0.0,
            });
            (x, rw, TextAlign::Right)
        } else {
            let x = (col_cx + panel_w * 0.5 + 58.0).max(w * 0.47);
            let rw = (w - x - 56.0).max(260.0);
            (x, rw, TextAlign::Left)
        };

        let center_y = h * 0.45;
        let line_step = 74.0f32;
        let scroll = inp.lyric_scroll_pos;
        let start_i = (scroll.floor() as isize - 4).max(0) as usize;
        let end_i = ((scroll.ceil() as isize + 5).max(0) as usize).min(inp.lyrics.lines.len());
        let wipe_hi = if is_light { [20, 22, 28, 255] } else { [255, 255, 255, 255] };

        for li in start_i..end_i {
            let line = &inp.lyrics.lines[li];
            let dist = li as f32 - scroll;
            let abs_d = dist.abs();
            let extra_below = if dist > 0.4 && inp.config.show_translation {
                let prev_has_tr = inp
                    .active_lyric_idx
                    .and_then(|ai| inp.lyrics.lines.get(ai))
                    .and_then(|l| l.translation.as_ref())
                    .is_some();
                if prev_has_tr { 36.0 } else { 0.0 }
            } else {
                0.0
            };
            let ly = center_y + dist * line_step + extra_below;
            if ly < 64.0 || ly > h - 68.0 {
                continue;
            }

            // 上下边缘自然渐隐，营造无限画廊景深
            let edge_fade = ((ly - 64.0) / 72.0).clamp(0.0, 1.0)
                * ((h - 68.0 - ly) / 80.0).clamp(0.0, 1.0);
            let is_active = inp.active_lyric_idx == Some(li);

            let row_rect = Rect { x: lyr_x - 12.0, y: ly - 8.0, w: lyr_w + 24.0, h: 52.0 };
            let row_hover = row_rect.contains(mx, my) && !inp.show_library && !inp.show_settings && !inp.show_ai_popover;

            if row_hover && !is_active {
                list.push(DrawCmd::RoundedRect {
                    x: row_rect.x,
                    y: row_rect.y,
                    w: row_rect.w,
                    h: row_rect.h,
                    radius: 12.0,
                    fill: if is_light { [24, 26, 32, 14] } else { [255, 255, 255, 16] },
                    border: [0, 0, 0, 0],
                    border_w: 0.0,
                });
            }

            // Apple Music 级字号与景深透明度梯度
            let (sz, bold, base_alpha) = if is_active {
                (34.0, true, 1.0f32)
            } else if abs_d < 1.35 {
                (23.0, true, 0.44f32)
            } else if abs_d < 2.35 {
                (20.0, false, 0.25f32)
            } else {
                (18.0, false, 0.13f32)
            };
            let final_a = ((base_alpha + if row_hover { 0.28 } else { 0.0 }).min(1.0) * edge_fade * 255.0) as u8;
            let l_col = [fg_main[0], fg_main[1], fg_main[2], final_a];

            list.push(DrawCmd::Text {
                x: lyr_x,
                y: ly,
                max_w: lyr_w,
                text: line.text.clone(),
                size: sz,
                bold,
                color: l_col,
                align: lyr_align,
                shadow_alpha: if is_active { text_shadow } else { (text_shadow as f32 * 0.4 * edge_fade) as u8 },
                wipe: if is_active { Some((inp.word_progress, wipe_hi)) } else { None },
            });

            // 活动行双语翻译副行
            if is_active && inp.config.show_translation {
                if let Some(tr) = &line.translation {
                    list.push(DrawCmd::Text {
                        x: lyr_x,
                        y: ly + 46.0,
                        max_w: lyr_w,
                        text: tr.clone(),
                        size: 15.0,
                        bold: false,
                        color: [fg_sub[0], fg_sub[1], fg_sub[2], (195.0 * edge_fade) as u8],
                        align: lyr_align,
                        shadow_alpha: text_shadow / 2,
                        wipe: None,
                    });
                }
            }

            // 点击任意歌词行直接 Seek 跳转（Click-to-Seek）
            if !inp.show_library && !inp.show_settings && !inp.show_ai_popover {
                out.hits.push(HitZone {
                    x: row_rect.x,
                    y: row_rect.y,
                    w: row_rect.w,
                    h: row_rect.h,
                    action: UiAction::SeekMs(line.time_ms),
                });
            }
        }
    } else if has_lyrics && inp.scene.theme.stage_layout == StageLayout::MinimalBottom {
        // 电影字幕极简模式：画面顶部留 80% 沉浸流光，中上方轻浮当前句大字
        if let Some(line) = inp.active_lyric_idx.and_then(|i| inp.lyrics.lines.get(i)) {
            list.push(DrawCmd::Text {
                x: 48.0,
                y: 84.0,
                max_w: w - 96.0,
                text: line.text.clone(),
                size: 32.0,
                bold: true,
                color: fg_main,
                align: TextAlign::Center,
                shadow_alpha: text_shadow,
                wipe: Some((inp.word_progress, if is_light { accent } else { [255, 255, 255, 255] })),
            });
        }
    } else if inp.queue.tracks.is_empty() {
        // 首次启动空队列时，底部仅一颗极轻呼吸胶囊提示拖入音乐（绝不抢戏）
        let pill_w = 280.0;
        let pill_x = (w - pill_w) * 0.5;
        let pill_y = h - 46.0;
        let phov = Rect { x: pill_x, y: pill_y, w: pill_w, h: 30.0 }.contains(mx, my);
        list.push(DrawCmd::RoundedRect {
            x: pill_x,
            y: pill_y,
            w: pill_w,
            h: 30.0,
            radius: 15.0,
            fill: if phov { hover_pill } else { [fg_main[0], fg_main[1], fg_main[2], 14] },
            border: subtle_line,
            border_w: 1.0,
        });
        list.push(DrawCmd::Text {
            x: pill_x,
            y: pill_y + 7.0,
            max_w: pill_w,
            text: "拖入 FLAC / MP3 / CUE，或点击添加本地音乐".into(),
            size: 11.5,
            bold: false,
            color: fg_sub,
            align: TextAlign::Center,
            shadow_alpha: 0,
            wipe: None,
        });
        out.hits.push(HitZone {
            x: pill_x,
            y: pill_y,
            w: pill_w,
            h: 30.0,
            action: UiAction::OpenFiles,
        });
    }

    // -------------------------------------------------------------------------
    // 3.5 左上角微弱导演呼吸态 + 右上角极简无框微图标 & 原生级窗口控制
    // -------------------------------------------------------------------------
    let any_overlay = inp.show_ai_popover || inp.show_library || inp.show_settings;
    let chrome_a = if inp.pure_mode || any_overlay {
        1.0
    } else {
        inp.controls_alpha.clamp(0.0, 1.0)
    };
    let win_btn_a = chrome_a.max(0.24); // 窗口关闭/最小化按钮静止时微弱保留 24%，随时可见不突兀

    // 左上角极轻动态场景与当前歌词意象标签（带 1 颗色板呼吸点，绝无横条底框）
    let top_left_a = if inp.active_motif != VisualMotif::Ambient {
        chrome_a.max(0.58)
    } else {
        chrome_a
    };
    if top_left_a > 0.05 {
        list.push(DrawCmd::Circle {
            cx: 26.0,
            cy: 26.0,
            r: 4.0,
            fill: mul_alpha(accent, top_left_a),
            border: [0, 0, 0, 0],
            border_w: 0.0,
        });
        let director_brief = if inp.active_motif != VisualMotif::Ambient {
            format!(
                "{}  ·  歌词画面：{}",
                inp.palette.name,
                inp.active_motif.label_zh()
            )
        } else if inp.scene.theme.rationale.is_empty() {
            format!("Luma  ·  {}", inp.palette.name)
        } else {
            format!("{}  ·  {}", inp.palette.name, inp.scene.theme.rationale)
        };
        list.push(DrawCmd::Text {
            x: 38.0,
            y: 18.5,
            max_w: (w * 0.48).max(200.0),
            text: director_brief,
            size: 12.0,
            bold: false,
            color: mul_alpha(fg_sub, top_left_a),
            align: TextAlign::Left,
            shadow_alpha: (text_shadow as f32 * 0.5 * top_left_a) as u8,
            wipe: None,
        });
    }

    // 右上角窗口控制：最小化 —、最大化 □、关闭 ×
    let top_cy = 26.0;
    let close_cx = w - 26.0;
    let close_hov = (mx - close_cx).hypot(my - top_cy) <= 15.0;
    if close_hov {
        list.push(DrawCmd::Circle {
            cx: close_cx,
            cy: top_cy,
            r: 14.0,
            fill: [232, 65, 65, 220],
            border: [0, 0, 0, 0],
            border_w: 0.0,
        });
    }
    list.push(DrawCmd::Icon {
        cx: close_cx,
        cy: top_cy,
        size: 11.0,
        icon: VectorIcon::Close,
        color: if close_hov { [255, 255, 255, 255] } else { mul_alpha(fg_sub, win_btn_a) },
    });
    out.hits.push(HitZone {
        x: close_cx - 15.0,
        y: top_cy - 15.0,
        w: 30.0,
        h: 30.0,
        action: UiAction::WindowClose,
    });

    add_frameless_icon_btn(
        list,
        &mut out.hits,
        w - 60.0,
        top_cy,
        14.0,
        VectorIcon::Maximize,
        11.0,
        mul_alpha(fg_sub, win_btn_a),
        hover_pill,
        false,
        mx,
        my,
        UiAction::WindowToggleMaximize,
    );
    add_frameless_icon_btn(
        list,
        &mut out.hits,
        w - 94.0,
        top_cy,
        14.0,
        VectorIcon::Minimize,
        11.0,
        mul_alpha(fg_sub, win_btn_a),
        hover_pill,
        false,
        mx,
        my,
        UiAction::WindowMinimize,
    );

    // 极轻功能图标组（仅 3 颗！✦ AI导演 / ☰ 队列 / ⋯ 更多与设置）
    if chrome_a > 0.05 {
        list.push(DrawCmd::RoundedRect {
            x: w - 118.0,
            y: 18.0,
            w: 1.0,
            h: 16.0,
            radius: 0.5,
            fill: mul_alpha(subtle_line, chrome_a),
            border: [0, 0, 0, 0],
            border_w: 0.0,
        });
        add_frameless_icon_btn(
            list,
            &mut out.hits,
            w - 140.0,
            top_cy,
            16.0,
            VectorIcon::More,
            15.0,
            if inp.show_settings { accent } else { mul_alpha(fg_main, chrome_a) },
            hover_pill,
            inp.show_settings,
            mx,
            my,
            UiAction::ToggleSettingsDrawer,
        );
        add_frameless_icon_btn(
            list,
            &mut out.hits,
            w - 178.0,
            top_cy,
            16.0,
            VectorIcon::Queue,
            15.0,
            if inp.show_library { accent } else { mul_alpha(fg_main, chrome_a) },
            hover_pill,
            inp.show_library,
            mx,
            my,
            UiAction::ToggleLibraryDrawer,
        );
        add_frameless_icon_btn(
            list,
            &mut out.hits,
            w - 216.0,
            top_cy,
            16.0,
            VectorIcon::Sparkles,
            16.0,
            if inp.show_ai_popover { accent } else { mul_alpha(accent, chrome_a) },
            hover_pill,
            inp.show_ai_popover,
            mx,
            my,
            UiAction::ToggleAiPopover,
        );
    }

    // -------------------------------------------------------------------------
    // 3.6 Liquid Glass 浮层 A：AI 导演灵感与审美面板 (`✦`)
    // -------------------------------------------------------------------------
    if inp.show_ai_popover {
        let pw = 356.0;
        let ph = 468.0;
        let px = (w - pw - 20.0).max(16.0);
        let py = 56.0;
        out.glass_rect0 = Rect { x: px, y: py, w: pw, h: ph };
        out.glass_radius0 = 20.0;
        if inp.pure_mode {
            list.push(DrawCmd::DropShadow {
                x: px, y: py, w: pw, h: ph, radius: 20.0, spread: 22.0, offset_y: 10.0,
                color: [0, 0, 0, 95],
            });
        }
        list.push(DrawCmd::RoundedRect {
            x: px, y: py, w: pw, h: ph, radius: 20.0,
            fill: glass_overlay_fill, border: glass_border, border_w: 1.0,
        });

        list.push(DrawCmd::Icon { cx: px + 26.0, cy: py + 28.0, size: 15.0, icon: VectorIcon::Sparkles, color: accent });
        list.push(DrawCmd::Text {
            x: px + 40.0, y: py + 19.0, max_w: 180.0,
            text: "AI 视觉导演".into(), size: 15.0, bold: true, color: fg_main,
            align: TextAlign::Left, shadow_alpha: 0, wipe: None,
        });
        list.push(DrawCmd::Text {
            x: px + 160.0, y: py + 21.0, max_w: 170.0,
            text: inp.scene.source.clone(), size: 11.0, bold: false, color: fg_dim,
            align: TextAlign::Right, shadow_alpha: 0, wipe: None,
        });

        let desc = if inp.scene.theme.rationale.is_empty() {
            format!("当前色板：{} · 布局 {:?}", inp.palette.name, inp.scene.theme.stage_layout)
        } else {
            format!("“{}”", inp.scene.theme.rationale)
        };
        list.push(DrawCmd::Text {
            x: px + 18.0, y: py + 52.0, max_w: pw - 36.0,
            text: desc, size: 12.5, bold: false, color: fg_sub,
            align: TextAlign::Left, shadow_alpha: 0, wipe: None,
        });

        // 6 颗策展色板快选圆点（含深海、胶片金、暗夜玫瑰、浅宣纸等一键切换预览）
        list.push(DrawCmd::Text {
            x: px + 18.0, y: py + 84.0, max_w: 160.0,
            text: "策展氛围快选".into(), size: 11.0, bold: false, color: fg_dim,
            align: TextAlign::Left, shadow_alpha: 0, wipe: None,
        });
        const SWATCH_IDXS: [usize; 6] = [0, 1, 2, 4, 10, 18];
        for (si, &p_idx) in SWATCH_IDXS.iter().enumerate() {
            if let Some(pal) = CURATED_PALETTES.get(p_idx) {
                let scx = px + 34.0 + si as f32 * 52.0;
                let scy = py + 118.0;
                let is_sel = inp.palette.id == pal.id;
                let s_col = with_alpha(rgb_from_linear(pal.primary), 255);
                let s_acc = with_alpha(rgb_from_linear(pal.accent), 255);
                if is_sel {
                    list.push(DrawCmd::Circle {
                        cx: scx, cy: scy, r: 16.5, fill: [0, 0, 0, 0],
                        border: accent, border_w: 2.0,
                    });
                }
                list.push(DrawCmd::Circle {
                    cx: scx, cy: scy, r: 13.0, fill: s_col,
                    border: glass_border, border_w: 1.0,
                });
                list.push(DrawCmd::Circle {
                    cx: scx + 4.5, cy: scy + 4.5, r: 4.5, fill: s_acc,
                    border: [0, 0, 0, 0], border_w: 0.0,
                });
                out.hits.push(HitZone {
                    x: scx - 17.0, y: scy - 17.0, w: 34.0, h: 34.0,
                    action: UiAction::PreviewPalette(p_idx),
                });
            }
        }

        // 12 种歌词具象意象画面快捷直览（默认自动随歌词切换，点选可即时试看/再点恢复自动）
        let motif_lbl = if inp.motif_locked && inp.active_motif != VisualMotif::Ambient {
            format!("歌词意象画面（已锁定：{}，再点恢复自动）", inp.active_motif.label_zh())
        } else {
            format!("歌词意象画面（当前自动：{}）", inp.active_motif.label_zh())
        };
        list.push(DrawCmd::Text {
            x: px + 18.0, y: py + 146.0, max_w: pw - 36.0,
            text: motif_lbl, size: 11.0, bold: false, color: fg_dim,
            align: TextAlign::Left, shadow_alpha: 0, wipe: None,
        });
        let m_cw = (pw - 36.0 - 25.0) / 6.0;
        for (mi, &m) in VisualMotif::SELECTABLE.iter().enumerate() {
            let row = mi / 6;
            let col = mi % 6;
            let mx_p = px + 18.0 + col as f32 * (m_cw + 5.0);
            let my_p = py + 166.0 + row as f32 * 32.0;
            let is_on = inp.active_motif == m;
            add_pill_btn(
                list,
                &mut out.hits,
                mx_p,
                my_p,
                m_cw,
                27.0,
                m.short_zh(),
                is_on,
                hover_pill,
                accent_soft,
                accent,
                subtle_line,
                fg_main,
                mx,
                my,
                UiAction::PreviewMotif(m),
            );
        }

        // 一句话灵感中文 IME 输入框
        list.push(DrawCmd::Text {
            x: px + 18.0, y: py + 240.0, max_w: 240.0,
            text: "一句话灵感（支持中文输入，回车生效）".into(),
            size: 11.0, bold: false, color: fg_dim, align: TextAlign::Left,
            shadow_alpha: 0, wipe: None,
        });
        let inp_y = py + 260.0;
        list.push(DrawCmd::RoundedRect {
            x: px + 18.0, y: inp_y, w: pw - 36.0, h: 40.0, radius: 12.0,
            fill: if is_light { [24, 26, 32, 14] } else { [0, 0, 0, 68] },
            border: if inp.mood_focused { accent } else { glass_border },
            border_w: if inp.mood_focused { 1.5 } else { 1.0 },
        });
        let input_str = if inp.mood_text.is_empty() && inp.ime_preedit.is_empty() {
            if inp.mood_focused {
                "输入灵感，例如：浅色宣纸极简水墨留白│".into()
            } else {
                "点击输入灵感（如：雨夜蓝调 / 浅色宣纸）".into()
            }
        } else if inp.ime_preedit.is_empty() {
            format!("{}│", inp.mood_text)
        } else {
            format!("{}[{}]│", inp.mood_text, inp.ime_preedit)
        };
        list.push(DrawCmd::Text {
            x: px + 30.0, y: inp_y + 11.0, max_w: pw - 60.0,
            text: input_str, size: 12.5, bold: false,
            color: if inp.mood_text.is_empty() && inp.ime_preedit.is_empty() { fg_dim } else { fg_main },
            align: TextAlign::Left, shadow_alpha: 0, wipe: None,
        });
        out.hits.push(HitZone {
            x: px + 18.0, y: inp_y, w: pw - 36.0, h: 40.0,
            action: UiAction::FocusMoodInput,
        });

        // 主行动胶囊按钮：AI 立即流式重编
        let regen_y = py + 312.0;
        let regen_hov = Rect { x: px + 18.0, y: regen_y, w: pw - 36.0, h: 38.0 }.contains(mx, my);
        list.push(DrawCmd::RoundedRect {
            x: px + 18.0, y: regen_y, w: pw - 36.0, h: 38.0, radius: 12.0,
            fill: if regen_hov { accent } else { accent_soft },
            border: accent, border_w: 1.0,
        });
        let regen_fg = if regen_hov && !is_light { [14, 16, 22, 255] } else { fg_main };
        list.push(DrawCmd::Icon {
            cx: px + pw * 0.5 - 56.0, cy: regen_y + 19.0, size: 14.0,
            icon: VectorIcon::Refresh, color: regen_fg,
        });
        list.push(DrawCmd::Text {
            x: px + 26.0, y: regen_y + 10.0, max_w: pw - 36.0,
            text: "AI 流式重编舞台".into(), size: 13.0, bold: true, color: regen_fg,
            align: TextAlign::Center, shadow_alpha: 0, wipe: None,
        });
        out.hits.push(HitZone {
            x: px + 18.0, y: regen_y, w: pw - 36.0, h: 38.0,
            action: UiAction::RegenerateLlm,
        });

        // 四态反馈闭环胶囊（收纳于 AI 面板底部，彻底净化主舞台）
        list.push(DrawCmd::Text {
            x: px + 18.0, y: py + 366.0, max_w: 220.0,
            text: "这套编排感受如何？".into(), size: 11.0, bold: false, color: fg_dim,
            align: TextAlign::Left, shadow_alpha: 0, wipe: None,
        });
        let fbs: [(&str, FeedbackKind); 4] = [
            ("喜欢", FeedbackKind::Like),
            ("不喜欢", FeedbackKind::Dislike),
            ("太闪", FeedbackKind::TooFlashy),
            ("太素", FeedbackKind::TooPlain),
        ];
        let chip_w = (pw - 36.0 - 24.0) / 4.0;
        for (fi, (lbl, kind)) in fbs.into_iter().enumerate() {
            let cx = px + 18.0 + fi as f32 * (chip_w + 8.0);
            let cy = py + 388.0;
            let hov = Rect { x: cx, y: cy, w: chip_w, h: 34.0 }.contains(mx, my);
            list.push(DrawCmd::RoundedRect {
                x: cx, y: cy, w: chip_w, h: 34.0, radius: 10.0,
                fill: if hov { hover_pill } else { [fg_main[0], fg_main[1], fg_main[2], 14] },
                border: subtle_line, border_w: 1.0,
            });
            list.push(DrawCmd::Text {
                x: cx, y: cy + 9.0, max_w: chip_w,
                text: lbl.into(), size: 12.0, bold: false, color: fg_main,
                align: TextAlign::Center, shadow_alpha: 0, wipe: None,
            });
            out.hits.push(HitZone { x: cx, y: cy, w: chip_w, h: 34.0, action: UiAction::Feedback(kind) });
        }
    }

    // -------------------------------------------------------------------------
    // 3.7 Liquid Glass 浮层 B：播放队列与本地曲库抽屉 (`☰`)
    // -------------------------------------------------------------------------
    if inp.show_library && !inp.show_ai_popover {
        let dw = 342.0;
        let dh = (h - 76.0).max(260.0);
        let dx = (w - dw - 20.0).max(16.0);
        let dy = 56.0;
        out.glass_rect0 = Rect { x: dx, y: dy, w: dw, h: dh };
        out.glass_radius0 = 20.0;
        if inp.pure_mode {
            list.push(DrawCmd::DropShadow {
                x: dx, y: dy, w: dw, h: dh, radius: 20.0, spread: 22.0, offset_y: 10.0,
                color: [0, 0, 0, 95],
            });
        }
        list.push(DrawCmd::RoundedRect {
            x: dx, y: dy, w: dw, h: dh, radius: 20.0,
            fill: glass_overlay_fill, border: glass_border, border_w: 1.0,
        });

        list.push(DrawCmd::Text {
            x: dx + 20.0, y: dy + 20.0, max_w: 165.0,
            text: format!("待播队列 · {}", inp.queue.tracks.len()),
            size: 15.0, bold: true, color: fg_main, align: TextAlign::Left,
            shadow_alpha: 0, wipe: None,
        });
        add_pill_btn(list, &mut out.hits, dx + dw - 144.0, dy + 16.0, 60.0, 28.0, "+目录", false, hover_pill, accent_soft, accent, subtle_line, fg_main, mx, my, UiAction::OpenFolder);
        add_pill_btn(list, &mut out.hits, dx + dw - 78.0, dy + 16.0, 60.0, 28.0, "导出", false, hover_pill, accent_soft, accent, subtle_line, fg_sub, mx, my, UiAction::ExportM3u8);

        let cur_idx = inp.queue.current_track_index();
        let row_h = 46.0;
        let max_rows = (((dh - 74.0) / row_h) as usize).clamp(3, 20);
        if inp.queue.tracks.is_empty() {
            list.push(DrawCmd::Text {
                x: dx + 20.0, y: dy + 90.0, max_w: dw - 40.0,
                text: "队列为空\n\n直接将音频文件、文件夹或 .cue 拖进窗口，或点击右上角 +目录 扫描音乐库。".into(),
                size: 12.5, bold: false, color: fg_dim, align: TextAlign::Left,
                shadow_alpha: 0, wipe: None,
            });
        } else {
            for row in 0..max_rows {
                let ti = inp.library_scroll + row;
                let Some(tr) = inp.queue.tracks.get(ti) else { break };
                let ry = dy + 58.0 + row as f32 * row_h;
                let is_cur = cur_idx == Some(ti);
                let hov = Rect { x: dx + 10.0, y: ry, w: dw - 20.0, h: row_h - 4.0 }.contains(mx, my);
                if is_cur || hov {
                    list.push(DrawCmd::RoundedRect {
                        x: dx + 10.0, y: ry, w: dw - 20.0, h: row_h - 4.0, radius: 11.0,
                        fill: if is_cur { accent_soft } else { hover_pill },
                        border: [0, 0, 0, 0], border_w: 0.0,
                    });
                }
                if is_cur {
                    list.push(DrawCmd::RoundedRect {
                        x: dx + 14.0, y: ry + 11.0, w: 3.0, h: 20.0, radius: 1.5,
                        fill: accent, border: [0, 0, 0, 0], border_w: 0.0,
                    });
                }
                list.push(DrawCmd::Text {
                    x: dx + 24.0, y: ry + 6.0, max_w: dw - 88.0,
                    text: tr.title.clone(), size: 13.0, bold: is_cur,
                    color: fg_main, align: TextAlign::Left,
                    shadow_alpha: 0, wipe: None,
                });
                list.push(DrawCmd::Text {
                    x: dx + 24.0, y: ry + 24.0, max_w: dw - 88.0,
                    text: tr.artist.clone(), size: 11.0, bold: false,
                    color: fg_dim, align: TextAlign::Left, shadow_alpha: 0, wipe: None,
                });
                list.push(DrawCmd::Text {
                    x: dx + dw - 62.0, y: ry + 14.0, max_w: 44.0,
                    text: fmt_ms(tr.duration_ms), size: 11.0, bold: false,
                    color: fg_dim, align: TextAlign::Right, shadow_alpha: 0, wipe: None,
                });
                out.hits.push(HitZone {
                    x: dx + 10.0, y: ry, w: dw - 20.0, h: row_h - 4.0,
                    action: UiAction::PlayTrackIndex(ti),
                });
            }
        }
    }

    // -------------------------------------------------------------------------
    // 3.8 Liquid Glass 浮层 C：精简设置与窗口形态抽屉 (`⋯`)
    // -------------------------------------------------------------------------
    if inp.show_settings && !inp.show_library && !inp.show_ai_popover {
        let dw = 342.0;
        let dh = (h - 76.0).max(320.0);
        let dx = (w - dw - 20.0).max(16.0);
        let dy = 56.0;
        out.glass_rect0 = Rect { x: dx, y: dy, w: dw, h: dh };
        out.glass_radius0 = 20.0;
        if inp.pure_mode {
            list.push(DrawCmd::DropShadow {
                x: dx, y: dy, w: dw, h: dh, radius: 20.0, spread: 22.0, offset_y: 10.0,
                color: [0, 0, 0, 95],
            });
        }
        list.push(DrawCmd::RoundedRect {
            x: dx, y: dy, w: dw, h: dh, radius: 20.0,
            fill: glass_overlay_fill, border: glass_border, border_w: 1.0,
        });

        list.push(DrawCmd::Text {
            x: dx + 20.0, y: dy + 20.0, max_w: 220.0,
            text: "视图与音频设置".into(), size: 15.0, bold: true, color: fg_main,
            align: TextAlign::Left, shadow_alpha: 0, wipe: None,
        });

        // 顶部 3 枚形态快切胶囊（纯净 0 显存 / 迷你条 / 桌面歌词）
        let mode_w = (dw - 40.0 - 16.0) / 3.0;
        add_pill_btn(list, &mut out.hits, dx + 20.0, dy + 54.0, mode_w, 34.0, "纯净模式", inp.pure_mode, hover_pill, accent_soft, accent, subtle_line, fg_main, mx, my, UiAction::TogglePureMode);
        add_pill_btn(list, &mut out.hits, dx + 20.0 + mode_w + 8.0, dy + 54.0, mode_w, 34.0, "迷你条", false, hover_pill, accent_soft, accent, subtle_line, fg_main, mx, my, UiAction::ToggleMiniBar);
        add_pill_btn(list, &mut out.hits, dx + 20.0 + (mode_w + 8.0) * 2.0, dy + 54.0, mode_w, 34.0, "桌面歌词", inp.config.desktop_lyrics, hover_pill, accent_soft, accent, subtle_line, fg_main, mx, my, UiAction::ToggleDesktopLyrics);

        let av_off = inp.config.av_offset_for(inp.device_name);
        let rows: Vec<(&str, String, UiAction)> = vec![
            ("导演引擎", format!("{:?}", inp.config.director_mode), UiAction::CycleDirectorMode),
            ("歌词隐私", format!("{:?}", inp.config.privacy_mode), UiAction::CyclePrivacyMode),
            ("画布极性", inp.config.user_surface_pref.clone(), UiAction::ToggleSurfacePref),
            ("渲染档位", inp.quality_tier.label().to_string(), UiAction::CycleQualityLock),
            ("输出模式", format!("{:?}", inp.config.wasapi_mode), UiAction::CycleWasapiMode),
            ("响度均衡", format!("{:?}", inp.config.replaygain_mode), UiAction::CycleReplayGain),
            ("减少动效", if inp.config.reduce_motion_override.unwrap_or(false) { "开启".into() } else { "跟随系统".into() }, UiAction::ToggleReduceMotion),
            ("歌词偏移", format!("{:+} ms", inp.config.lyric_offset_ms), UiAction::AdjustLyricOffset(50)),
            ("蓝牙音画延迟", format!("{:+} ms", av_off), UiAction::AdjustAvOffset(-20)),
            ("蓝牙对拍校准", "启动 10s".into(), UiAction::StartClickCalibrator),
            ("今日 AI 额度", format!("{}/{} · 检查更新", inp.ledger.today_tracks, inp.config.daily_track_budget), UiAction::CheckUpdates),
        ];

        for (i, (k, v, act)) in rows.into_iter().enumerate() {
            let ry = dy + 102.0 + i as f32 * 40.0;
            if ry + 36.0 > dy + dh - 14.0 {
                break;
            }
            let hov = Rect { x: dx + 12.0, y: ry, w: dw - 24.0, h: 36.0 }.contains(mx, my);
            if hov {
                list.push(DrawCmd::RoundedRect {
                    x: dx + 12.0, y: ry, w: dw - 24.0, h: 36.0, radius: 10.0,
                    fill: hover_pill, border: [0, 0, 0, 0], border_w: 0.0,
                });
            }
            list.push(DrawCmd::Text {
                x: dx + 22.0, y: ry + 9.0, max_w: 140.0,
                text: k.into(), size: 12.5, bold: false, color: fg_main,
                align: TextAlign::Left, shadow_alpha: 0, wipe: None,
            });
            list.push(DrawCmd::Text {
                x: dx + 150.0, y: ry + 9.0, max_w: dw - 172.0,
                text: v, size: 12.0, bold: false, color: accent,
                align: TextAlign::Right, shadow_alpha: 0, wipe: None,
            });
            out.hits.push(HitZone { x: dx + 12.0, y: ry, w: dw - 24.0, h: 36.0, action: act });
        }
    }

    // -------------------------------------------------------------------------
    // 3.9 F3 实时遥测 HUD（仅按 F3 时显示）与底部优雅 Toast
    // -------------------------------------------------------------------------
    if inp.show_hud {
        let hw = (w - 40.0).min(720.0);
        let hr = Rect { x: 20.0, y: 54.0, w: hw, h: 64.0 };
        out.glass_rect1 = hr;
        out.glass_radius1 = 12.0;
        list.push(DrawCmd::RoundedRect {
            x: hr.x, y: hr.y, w: hr.w, h: hr.h, radius: 12.0,
            fill: [8, 10, 14, 175], border: glass_border, border_w: 1.0,
        });
        let l1 = format!(
            "F3 HUD · {:.0} FPS · {:.2}ms GPU · Priv {:.1}MB / WS {:.1}MB · {} · Underrun {} · Flicker {}",
            inp.fps_ema, inp.submit_ms, inp.mem_private_mb, inp.mem_ws_mb,
            inp.quality_tier.label(), inp.underruns, inp.flicker_blocks
        );
        let l2 = format!(
            "Palette: {} | Layout: {:?} | Bass {:.2} Mid {:.2} High {:.2} Beat {:.2} | Today {} req ({} cached)",
            inp.palette.id, inp.scene.theme.stage_layout, inp.signal.bass, inp.signal.mid,
            inp.signal.high, inp.signal.beat_env, inp.ledger.today_tracks, inp.ledger.total_cached_tokens
        );
        list.push(DrawCmd::Text {
            x: hr.x + 14.0, y: hr.y + 12.0, max_w: hr.w - 28.0, text: l1,
            size: 11.5, bold: false, color: [158, 224, 198, 245], align: TextAlign::Left,
            shadow_alpha: 0, wipe: None,
        });
        list.push(DrawCmd::Text {
            x: hr.x + 14.0, y: hr.y + 34.0, max_w: hr.w - 28.0, text: l2,
            size: 11.5, bold: false, color: [188, 212, 238, 225], align: TextAlign::Left,
            shadow_alpha: 0, wipe: None,
        });
    }

    if let Some(toast) = inp.status_toast {
        let tw = (toast.chars().count() as f32 * 11.0 + 48.0).clamp(180.0, (w - 64.0).min(480.0));
        let tx = (w - tw) * 0.5;
        let ty = h - 46.0;
        if out.glass_rect1.w <= 0.0 {
            out.glass_rect1 = Rect { x: tx, y: ty, w: tw, h: 32.0 };
            out.glass_radius1 = 16.0;
        }
        list.push(DrawCmd::RoundedRect {
            x: tx, y: ty, w: tw, h: 32.0, radius: 16.0,
            fill: if is_light { [248, 246, 241, 215] } else { [16, 18, 24, 195] },
            border: glass_border, border_w: 1.0,
        });
        list.push(DrawCmd::Text {
            x: tx + 14.0, y: ty + 8.0, max_w: tw - 28.0,
            text: toast.to_string(), size: 12.0, bold: false, color: fg_main,
            align: TextAlign::Center, shadow_alpha: 0, wipe: None,
        });
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn add_frameless_icon_btn(
    list: &mut DisplayList,
    hits: &mut Vec<HitZone>,
    cx: f32,
    cy: f32,
    hit_r: f32,
    icon: VectorIcon,
    icon_sz: f32,
    icon_col: [u8; 4],
    hover_bg: [u8; 4],
    active: bool,
    mx: f32,
    my: f32,
    action: UiAction,
) {
    let hovered = (mx - cx).hypot(my - cy) <= hit_r;
    if hovered || active {
        list.push(DrawCmd::Circle {
            cx,
            cy,
            r: hit_r,
            fill: hover_bg,
            border: [0, 0, 0, 0],
            border_w: 0.0,
        });
    }
    list.push(DrawCmd::Icon {
        cx,
        cy,
        size: icon_sz,
        icon,
        color: icon_col,
    });
    hits.push(HitZone {
        x: cx - hit_r,
        y: cy - hit_r,
        w: hit_r * 2.0,
        h: hit_r * 2.0,
        action,
    });
}

#[allow(clippy::too_many_arguments)]
fn add_circle_icon_btn(
    list: &mut DisplayList,
    hits: &mut Vec<HitZone>,
    cx: f32,
    cy: f32,
    r: f32,
    icon: VectorIcon,
    icon_sz: f32,
    circle_fill: [u8; 4],
    icon_col: [u8; 4],
    _mx: f32,
    _my: f32,
    action: UiAction,
) {
    list.push(DrawCmd::Circle {
        cx,
        cy,
        r,
        fill: circle_fill,
        border: [255, 255, 255, 45],
        border_w: 1.0,
    });
    list.push(DrawCmd::Icon {
        cx,
        cy,
        size: icon_sz,
        icon,
        color: icon_col,
    });
    hits.push(HitZone {
        x: cx - r,
        y: cy - r,
        w: r * 2.0,
        h: r * 2.0,
        action,
    });
}

#[allow(clippy::too_many_arguments)]
fn add_pill_btn(
    list: &mut DisplayList,
    hits: &mut Vec<HitZone>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    active: bool,
    hover_bg: [u8; 4],
    active_bg: [u8; 4],
    active_bd: [u8; 4],
    idle_bd: [u8; 4],
    fg: [u8; 4],
    mx: f32,
    my: f32,
    action: UiAction,
) {
    let hov = Rect { x, y, w, h }.contains(mx, my);
    let fill = if active {
        active_bg
    } else if hov {
        hover_bg
    } else {
        [fg[0], fg[1], fg[2], 14]
    };
    list.push(DrawCmd::RoundedRect {
        x,
        y,
        w,
        h,
        radius: 10.0,
        fill,
        border: if active { active_bd } else { idle_bd },
        border_w: 1.0,
    });
    list.push(DrawCmd::Text {
        x,
        y: y + (h - 15.0) * 0.5,
        max_w: w,
        text: label.to_string(),
        size: 12.0,
        bold: active,
        color: fg,
        align: TextAlign::Center,
        shadow_alpha: 0,
        wipe: None,
    });
    hits.push(HitZone { x, y, w, h, action });
}
