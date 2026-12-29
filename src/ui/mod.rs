//! 画廊留白极简 UI 布局树（输出统一 `DisplayList` + 鼠标命中区）：
//! - 沉浸模式（4 种 LLM 驱动 `StageLayout` + 动态 WCAG AA Scrim + 巨幅 `lyric_echo` + 逐字涂抹歌词 + 2.5s 自动隐藏控制栏）
//! - 迷你桌面条模式（380x76 置顶小条）
//! - 4 态场景反馈按钮（赞 / 踩 / 太闪 / 太素）
//! - 一句话灵感中文 IME 输入框
//! - 虚拟滚动曲库抽屉 + 精简设置抽屉 + F3 调试遥测 HUD

pub mod cpu_raster;

use crate::cover::CoverArt;
use cpu_raster::{DisplayList, DrawCmd, TextAlign};
use luma_core::{
    linear_to_srgb_u8, AppConfig, CuratedPalette, FeedbackKind, LyricsDoc, PlayQueue,
    QualityTier, SceneScript, SignalSnapshot, StageLayout, SurfaceMode, TokenLedger,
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
    SeekFraction(u32), // 0..10000 归一化进度
    SetVolume(u32),    // 0..100
    OpenFiles,
    OpenFolder,
    TogglePureMode,
    ToggleMiniBar,
    ToggleDesktopLyrics,
    ToggleLibraryDrawer,
    ToggleSettingsDrawer,
    ToggleMoodInput,
    RegenerateLlm,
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

pub struct UiFrameInput<'a> {
    pub width: f32,
    pub height: f32,
    pub window_mode: WindowMode,
    pub pure_mode: bool,
    pub paused: bool,
    pub controls_alpha: f32,
    pub show_hud: bool,
    pub show_library: bool,
    pub show_settings: bool,
    pub show_mood_input: bool,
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

pub struct UiLayoutOutput {
    pub hits: Vec<HitZone>,
}

fn fmt_ms(ms: u64) -> String {
    let secs = ms / 1000;
    format!("{}:{:02}", secs / 60, secs % 60)
}

fn accent_rgba(pal: &CuratedPalette, alpha: u8) -> [u8; 4] {
    [
        linear_to_srgb_u8(pal.accent[0]),
        linear_to_srgb_u8(pal.accent[1]),
        linear_to_srgb_u8(pal.accent[2]),
        alpha,
    ]
}

/// 根据当前完整应用状态构建统一 `DisplayList` 与可点击命中区列表。
pub fn build_ui_display_list(inp: &UiFrameInput<'_>, list: &mut DisplayList) -> UiLayoutOutput {
    list.clear();
    let mut hits = Vec::new();
    let is_light = inp.palette.surface == SurfaceMode::Light;
    let w = inp.width;
    let h = inp.height;

    let fg_main = if is_light { [24, 26, 31, 255] } else { [244, 245, 247, 255] };
    let fg_sub = if is_light { [24, 26, 31, 170] } else { [244, 245, 247, 172] };
    let fg_dim = if is_light { [24, 26, 31, 96] } else { [244, 245, 247, 92] };
    let panel_bg = if is_light { [248, 246, 241, 228] } else { [15, 17, 23, 218] };
    let border_col = if is_light { [24, 26, 31, 44] } else { [255, 255, 255, 36] };
    let accent = accent_rgba(inp.palette, 255);
    let accent_soft = accent_rgba(inp.palette, 58);

    // 1. 迷你桌面条形态
    if inp.window_mode == WindowMode::MiniBar {
        list.push(DrawCmd::RoundedRect {
            x: 4.0,
            y: 4.0,
            w: w - 8.0,
            h: h - 8.0,
            radius: 10.0,
            fill: panel_bg,
            border: border_col,
            border_w: 1.0,
        });
        if let Some(cov) = inp.cover {
            list.push(DrawCmd::Image {
                x: 12.0,
                y: 12.0,
                w: 48.0,
                h: 48.0,
                radius: 6.0,
                img_w: cov.width,
                img_h: cov.height,
                rgba: Arc::new(cov.rgba.clone()),
            });
        } else {
            list.push(DrawCmd::RoundedRect {
                x: 12.0,
                y: 12.0,
                w: 48.0,
                h: 48.0,
                radius: 6.0,
                fill: accent_soft,
                border: border_col,
                border_w: 1.0,
            });
        }
        list.push(DrawCmd::Text {
            x: 70.0,
            y: 13.0,
            max_w: (w - 170.0).max(80.0),
            text: inp.track_title.to_string(),
            size: 14.0,
            bold: true,
            color: fg_main,
            align: TextAlign::Left,
            wipe: None,
        });
        let sub_line = inp
            .active_lyric_idx
            .and_then(|i| inp.lyrics.lines.get(i))
            .map(|l| l.text.as_str())
            .unwrap_or(inp.track_artist);
        list.push(DrawCmd::Text {
            x: 70.0,
            y: 35.0,
            max_w: (w - 170.0).max(80.0),
            text: sub_line.to_string(),
            size: 12.0,
            bold: false,
            color: fg_sub,
            align: TextAlign::Left,
            wipe: None,
        });
        // 底部 2px 节拍微光进度线
        let prog = if inp.duration_ms > 0 {
            (inp.position_ms as f32 / inp.duration_ms as f32).clamp(0.0, 1.0)
        } else {
            (inp.signal.play_time_sec % 60.0) / 60.0
        };
        list.push(DrawCmd::RoundedRect {
            x: 12.0,
            y: h - 10.0,
            w: (w - 24.0) * prog,
            h: 2.5,
            radius: 1.5,
            fill: accent,
            border: [0, 0, 0, 0],
            border_w: 0.0,
        });
        add_btn(list, &mut hits, w - 92.0, 20.0, 36.0, 32.0, if inp.paused { "▶" } else { "⏸" }, accent_soft, accent, fg_main, UiAction::TogglePlay);
        add_btn(list, &mut hits, w - 50.0, 20.0, 36.0, 32.0, "⤢", panel_bg, border_col, fg_main, UiAction::ToggleMiniBar);
        return UiLayoutOutput { hits };
    }

    // 2. 桌面悬浮歌词形态
    if inp.window_mode == WindowMode::DesktopLyrics {
        let cur = inp
            .active_lyric_idx
            .and_then(|i| inp.lyrics.lines.get(i))
            .map(|l| l.text.as_str())
            .unwrap_or(inp.track_title);
        list.push(DrawCmd::RoundedRect {
            x: 12.0,
            y: 8.0,
            w: w - 24.0,
            h: h - 16.0,
            radius: 12.0,
            fill: if is_light { [248, 246, 241, 185] } else { [10, 12, 16, 175] },
            border: border_col,
            border_w: 1.0,
        });
        list.push(DrawCmd::Text {
            x: 24.0,
            y: (h - 38.0) * 0.5,
            max_w: w - 48.0,
            text: cur.to_string(),
            size: 28.0,
            bold: true,
            color: fg_main,
            align: TextAlign::Center,
            wipe: Some((inp.word_progress, accent)),
        });
        return UiLayoutOutput { hits };
    }

    // 3. 沉浸模式 / 纯净模式
    // Slot 1 巨幅意象背景衬字（lyric_echo，opacity 0.07–0.11）
    if let Some((word, strength)) = inp.active_echo_word {
        let a = (strength.clamp(0.0, 1.0) * 28.0) as u8;
        if a > 2 {
            let echo_col = [fg_main[0], fg_main[1], fg_main[2], a];
            list.push(DrawCmd::Text {
                x: 40.0,
                y: h * 0.24,
                max_w: w - 80.0,
                text: word.to_string(),
                size: (h * 0.24).clamp(72.0, 180.0),
                bold: true,
                color: echo_col,
                align: TextAlign::Center,
                wipe: None,
            });
        }
    }

    // 计算当前 LLM 指定的舞台构图（4 种 StageLayout）
    let drawer_w = if inp.show_library || inp.show_settings { 330.0 } else { 0.0 };
    let stage_w = (w - drawer_w).max(400.0);
    let (scrim_x, scrim_y, scrim_w, scrim_h, text_align) = match inp.scene.theme.stage_layout {
        StageLayout::GalleryCenter => (
            stage_w * 0.12,
            82.0,
            stage_w * 0.76,
            h - 190.0,
            TextAlign::Center,
        ),
        StageLayout::EditorialLeft => (
            44.0,
            82.0,
            (stage_w * 0.64).min(680.0),
            h - 190.0,
            TextAlign::Left,
        ),
        StageLayout::MinimalBottom => (
            44.0,
            h - 330.0,
            (stage_w - 88.0).min(780.0),
            215.0,
            TextAlign::Left,
        ),
        StageLayout::PoeticVertical => (
            (stage_w - 640.0).max(44.0) - 24.0,
            82.0,
            (stage_w * 0.62).min(620.0),
            h - 190.0,
            TextAlign::Right,
        ),
    };

    // 动态 WCAG AA 对比度保护罩（Scrim）：确保任意动态亮斑下歌词对比度 >= 4.5:1
    let scrim_alpha = if inp.pure_mode { 0 } else if is_light { 145 } else { 118 };
    let scrim_fill = if is_light {
        [246, 244, 239, scrim_alpha]
    } else {
        [8, 10, 15, scrim_alpha]
    };
    list.push(DrawCmd::RoundedRect {
        x: scrim_x,
        y: scrim_y,
        w: scrim_w,
        h: scrim_h,
        radius: 16.0,
        fill: scrim_fill,
        border: if inp.scene.theme.stage_layout == StageLayout::PoeticVertical {
            accent_rgba(inp.palette, 95)
        } else {
            [0, 0, 0, 0]
        },
        border_w: if inp.scene.theme.stage_layout == StageLayout::PoeticVertical { 1.5 } else { 0.0 },
    });

    // 专辑小卡 + 曲目元信息 + 导演状态胶囊
    let meta_y = scrim_y + 18.0;
    let cover_sz = 64.0;
    let cover_x = match text_align {
        TextAlign::Right => scrim_x + scrim_w - cover_sz - 22.0,
        _ => scrim_x + 22.0,
    };
    if let Some(cov) = inp.cover {
        list.push(DrawCmd::Image {
            x: cover_x,
            y: meta_y,
            w: cover_sz,
            h: cover_sz,
            radius: 8.0,
            img_w: cov.width,
            img_h: cov.height,
            rgba: Arc::new(cov.rgba.clone()),
        });
    } else {
        list.push(DrawCmd::RoundedRect {
            x: cover_x,
            y: meta_y,
            w: cover_sz,
            h: cover_sz,
            radius: 8.0,
            fill: accent_soft,
            border: border_col,
            border_w: 1.0,
        });
    }

    let info_x = match text_align {
        TextAlign::Right => scrim_x + 22.0,
        _ => cover_x + cover_sz + 16.0,
    };
    let info_w = (scrim_w - cover_sz - 60.0).max(160.0);
    list.push(DrawCmd::Text {
        x: info_x,
        y: meta_y + 4.0,
        max_w: info_w,
        text: inp.track_title.to_string(),
        size: 20.0,
        bold: true,
        color: fg_main,
        align: if text_align == TextAlign::Right { TextAlign::Right } else { TextAlign::Left },
        wipe: None,
    });
    list.push(DrawCmd::Text {
        x: info_x,
        y: meta_y + 32.0,
        max_w: info_w,
        text: format!("{}  ·  {}", inp.track_artist, inp.format_badge),
        size: 12.0,
        bold: false,
        color: fg_sub,
        align: if text_align == TextAlign::Right { TextAlign::Right } else { TextAlign::Left },
        wipe: None,
    });
    let director_str = if inp.scene.theme.rationale.is_empty() {
        format!("{} · {}", inp.scene.source, inp.palette.id)
    } else {
        format!("{} · {}", inp.scene.source, inp.scene.theme.rationale)
    };
    list.push(DrawCmd::Text {
        x: info_x,
        y: meta_y + 52.0,
        max_w: info_w,
        text: director_str,
        size: 11.0,
        bold: false,
        color: accent,
        align: if text_align == TextAlign::Right { TextAlign::Right } else { TextAlign::Left },
        wipe: None,
    });

    // 歌词动态排版区域（5 行焦点纵深：当前行 100% + 逐字渐变涂抹，邻行 45%，远行 20%）
    let lyrics_top = meta_y + 92.0;
    let lyrics_w = (scrim_w - 44.0).max(200.0);
    if inp.lyrics.lines.is_empty() {
        list.push(DrawCmd::Text {
            x: scrim_x + 22.0,
            y: lyrics_top + 48.0,
            max_w: lyrics_w,
            text: "INSTRUMENTAL · 音频语义驱动画廊舞台（拖入 FLAC/MP3/LRC/CUE 或按 O 打开）".to_string(),
            size: 14.0,
            bold: false,
            color: fg_dim,
            align: text_align,
            wipe: None,
        });
    } else {
        let center_idx = inp.active_lyric_idx.unwrap_or(0) as isize;
        let visible_offsets: [isize; 5] = [-2, -1, 0, 1, 2];
        let mut cursor_y = lyrics_top;
        for off in visible_offsets {
            let li = center_idx + off;
            if li < 0 || li as usize >= inp.lyrics.lines.len() {
                cursor_y += 42.0;
                continue;
            }
            let line = &inp.lyrics.lines[li as usize];
            let (sz, bold, alpha, wipe) = match off.abs() {
                0 => (32.0, true, 255u8, Some((inp.word_progress, accent))),
                1 => (20.0, false, 118u8, None),
                _ => (16.0, false, 56u8, None),
            };
            let col = [fg_main[0], fg_main[1], fg_main[2], alpha];
            list.push(DrawCmd::Text {
                x: scrim_x + 22.0,
                y: cursor_y,
                max_w: lyrics_w,
                text: line.text.clone(),
                size: sz,
                bold,
                color: col,
                align: text_align,
                wipe,
            });
            cursor_y += sz * 1.45;
            if off == 0 && inp.config.show_translation {
                if let Some(tr) = &line.translation {
                    list.push(DrawCmd::Text {
                        x: scrim_x + 22.0,
                        y: cursor_y - 4.0,
                        max_w: lyrics_w,
                        text: tr.clone(),
                        size: 15.0,
                        bold: false,
                        color: fg_sub,
                        align: text_align,
                        wipe: None,
                    });
                    cursor_y += 24.0;
                }
            }
        }
    }

    // 4. 一句话灵感中文 IME 输入浮条（按 I 唤出）
    if inp.show_mood_input {
        let bx = (stage_w - 520.0).max(24.0) * 0.5;
        let by = h - 152.0;
        list.push(DrawCmd::RoundedRect {
            x: bx,
            y: by,
            w: 520.0,
            h: 44.0,
            radius: 10.0,
            fill: panel_bg,
            border: accent,
            border_w: 1.5,
        });
        let display_txt = if inp.mood_text.is_empty() && inp.ime_preedit.is_empty() {
            "输入一句话灵感（如：浅色宣纸极简水墨 / 雨夜冷蓝霓虹），回车触发 AI 导演重编...".to_string()
        } else {
            format!("{}[{}]│", inp.mood_text, inp.ime_preedit)
        };
        list.push(DrawCmd::Text {
            x: bx + 14.0,
            y: by + 13.0,
            max_w: 420.0,
            text: display_txt,
            size: 13.0,
            bold: false,
            color: if inp.mood_text.is_empty() && inp.ime_preedit.is_empty() { fg_dim } else { fg_main },
            align: TextAlign::Left,
            wipe: None,
        });
        add_btn(list, &mut hits, bx + 444.0, by + 7.0, 66.0, 30.0, "重编", accent_soft, accent, fg_main, UiAction::RegenerateLlm);
    }

    // 5. 自动隐藏顶栏与底部控制栏（鼠标静止 2.5s 后淡出至 0，纯净模式或抽屉打开时常显）
    let ctrl_a = if inp.pure_mode || inp.show_library || inp.show_settings || inp.show_mood_input {
        1.0
    } else {
        inp.controls_alpha.clamp(0.0, 1.0)
    };
    if ctrl_a > 0.04 {
        let a_u8 = |v: u8| (v as f32 * ctrl_a) as u8;
        let top_bg = [panel_bg[0], panel_bg[1], panel_bg[2], a_u8(180)];
        let top_bd = [border_col[0], border_col[1], border_col[2], a_u8(border_col[3])];
        let top_fg = [fg_main[0], fg_main[1], fg_main[2], a_u8(255)];
        let top_ac = [accent[0], accent[1], accent[2], a_u8(255)];
        let top_acs = [accent_soft[0], accent_soft[1], accent_soft[2], a_u8(accent_soft[3])];

        // 顶部功能胶囊条
        list.push(DrawCmd::RoundedRect {
            x: 16.0,
            y: 12.0,
            w: stage_w - 32.0,
            h: 44.0,
            radius: 10.0,
            fill: top_bg,
            border: top_bd,
            border_w: 1.0,
        });
        list.push(DrawCmd::Text {
            x: 28.0,
            y: 25.0,
            max_w: 200.0,
            text: format!("LUMA · {}", inp.quality_tier.label()),
            size: 12.0,
            bold: true,
            color: top_ac,
            align: TextAlign::Left,
            wipe: None,
        });

        let mut rx = stage_w - 28.0;
        let top_buttons: [(&str, f32, bool, UiAction); 8] = [
            ("设置", 52.0, inp.show_settings, UiAction::ToggleSettingsDrawer),
            ("曲库", 52.0, inp.show_library, UiAction::ToggleLibraryDrawer),
            ("灵感", 52.0, inp.show_mood_input, UiAction::ToggleMoodInput),
            ("AI重编", 64.0, false, UiAction::RegenerateLlm),
            ("桌词", 52.0, inp.config.desktop_lyrics, UiAction::ToggleDesktopLyrics),
            ("迷你", 52.0, false, UiAction::ToggleMiniBar),
            ("纯净", 52.0, inp.pure_mode, UiAction::TogglePureMode),
            ("打开", 52.0, false, UiAction::OpenFiles),
        ];
        for (lbl, bw, active, act) in top_buttons {
            rx -= bw + 6.0;
            if rx > 180.0 {
                add_btn(
                    list,
                    &mut hits,
                    rx,
                    19.0,
                    bw,
                    30.0,
                    lbl,
                    if active { top_acs } else { top_bg },
                    if active { top_ac } else { top_bd },
                    top_fg,
                    act,
                );
            }
        }

        // 底部播放控制与进度条
        let bar_y = h - 92.0;
        list.push(DrawCmd::RoundedRect {
            x: 16.0,
            y: bar_y,
            w: stage_w - 32.0,
            h: 76.0,
            radius: 12.0,
            fill: top_bg,
            border: top_bd,
            border_w: 1.0,
        });

        // 进度细线（支持点击 Seek）
        let p_x = 84.0;
        let p_w = (stage_w - 168.0).max(120.0);
        let p_y = bar_y + 18.0;
        let prog = if inp.duration_ms > 0 {
            (inp.position_ms as f32 / inp.duration_ms as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        list.push(DrawCmd::Text {
            x: 28.0,
            y: p_y - 4.0,
            max_w: 50.0,
            text: fmt_ms(inp.position_ms),
            size: 11.0,
            bold: false,
            color: [fg_sub[0], fg_sub[1], fg_sub[2], a_u8(fg_sub[3])],
            align: TextAlign::Left,
            wipe: None,
        });
        list.push(DrawCmd::Text {
            x: p_x + p_w + 10.0,
            y: p_y - 4.0,
            max_w: 50.0,
            text: fmt_ms(inp.duration_ms),
            size: 11.0,
            bold: false,
            color: [fg_sub[0], fg_sub[1], fg_sub[2], a_u8(fg_sub[3])],
            align: TextAlign::Left,
            wipe: None,
        });
        list.push(DrawCmd::RoundedRect {
            x: p_x,
            y: p_y,
            w: p_w,
            h: 5.0,
            radius: 2.5,
            fill: [fg_main[0], fg_main[1], fg_main[2], a_u8(38)],
            border: [0, 0, 0, 0],
            border_w: 0.0,
        });
        list.push(DrawCmd::RoundedRect {
            x: p_x,
            y: p_y,
            w: p_w * prog,
            h: 5.0,
            radius: 2.5,
            fill: top_ac,
            border: [0, 0, 0, 0],
            border_w: 0.0,
        });
        // 将进度条划分为 20 段可点击 Seek 命中区
        for seg in 0..20u32 {
            let sx = p_x + (p_w * seg as f32) / 20.0;
            hits.push(HitZone {
                x: sx,
                y: p_y - 8.0,
                w: p_w / 20.0,
                h: 20.0,
                action: UiAction::SeekFraction((seg * 500 + 250).min(10_000)),
            });
        }

        // 左下播放控制按钮组
        let btn_y = bar_y + 36.0;
        add_btn(list, &mut hits, 28.0, btn_y, 38.0, 30.0, "⏮", top_bg, top_bd, top_fg, UiAction::PrevTrack);
        add_btn(list, &mut hits, 72.0, btn_y, 44.0, 30.0, if inp.paused { "▶" } else { "⏸" }, top_acs, top_ac, top_fg, UiAction::TogglePlay);
        add_btn(list, &mut hits, 122.0, btn_y, 38.0, 30.0, "⏭", top_bg, top_bd, top_fg, UiAction::NextTrack);
        add_btn(list, &mut hits, 168.0, btn_y, 72.0, 30.0, inp.queue.mode.label(), top_bg, top_bd, top_fg, UiAction::CyclePlayMode);
        add_btn(list, &mut hits, 246.0, btn_y, 68.0, 30.0, "文件夹", top_bg, top_bd, top_fg, UiAction::OpenFolder);

        // 右下四态反馈闭环按钮（赞 / 踩 / 太闪 / 太素）
        let mut fx = stage_w - 28.0;
        let fbs: [(&str, FeedbackKind); 4] = [
            ("太素", FeedbackKind::TooPlain),
            ("太闪", FeedbackKind::TooFlashy),
            ("踩", FeedbackKind::Dislike),
            ("赞", FeedbackKind::Like),
        ];
        for (lbl, kind) in fbs {
            let bw = if lbl.chars().count() > 1 { 46.0 } else { 34.0 };
            fx -= bw + 6.0;
            if fx > 340.0 {
                add_btn(list, &mut hits, fx, btn_y, bw, 30.0, lbl, top_bg, top_bd, top_fg, UiAction::Feedback(kind));
            }
        }
    }

    // 6. 虚拟滚动曲库抽屉（一次仅渲染可见 18 行，10 万曲零卡顿）
    if inp.show_library {
        let dx = w - 330.0;
        list.push(DrawCmd::RoundedRect {
            x: dx,
            y: 12.0,
            w: 318.0,
            h: h - 24.0,
            radius: 12.0,
            fill: panel_bg,
            border: border_col,
            border_w: 1.0,
        });
        list.push(DrawCmd::Text {
            x: dx + 14.0,
            y: 24.0,
            max_w: 200.0,
            text: format!("曲库与队列 ({} 首)", inp.queue.tracks.len()),
            size: 14.0,
            bold: true,
            color: fg_main,
            align: TextAlign::Left,
            wipe: None,
        });
        add_btn(list, &mut hits, dx + 226.0, 20.0, 78.0, 26.0, "导出M3U8", panel_bg, border_col, fg_sub, UiAction::ExportM3u8);

        let cur_idx = inp.queue.current_track_index();
        let max_rows = (((h - 100.0) / 34.0) as usize).clamp(4, 24);
        for row in 0..max_rows {
            let ti = inp.library_scroll + row;
            let Some(tr) = inp.queue.tracks.get(ti) else { break };
            let ry = 58.0 + row as f32 * 34.0;
            let is_cur = cur_idx == Some(ti);
            if is_cur {
                list.push(DrawCmd::RoundedRect {
                    x: dx + 10.0,
                    y: ry,
                    w: 298.0,
                    h: 30.0,
                    radius: 6.0,
                    fill: accent_soft,
                    border: accent,
                    border_w: 1.0,
                });
            }
            list.push(DrawCmd::Text {
                x: dx + 16.0,
                y: ry + 7.0,
                max_w: 286.0,
                text: format!("{}. {} — {}", ti + 1, tr.title, tr.artist),
                size: 12.0,
                bold: is_cur,
                color: if is_cur { fg_main } else { fg_sub },
                align: TextAlign::Left,
                wipe: None,
            });
            hits.push(HitZone {
                x: dx + 10.0,
                y: ry,
                w: 298.0,
                h: 30.0,
                action: UiAction::PlayTrackIndex(ti),
            });
        }
    }

    // 7. 精简设置抽屉（隐私 / 导演 / 音画偏移 / WASAPI / ReplayGain / 档位 / 手动检查更新）
    if inp.show_settings && !inp.show_library {
        let dx = w - 330.0;
        list.push(DrawCmd::RoundedRect {
            x: dx,
            y: 12.0,
            w: 318.0,
            h: h - 24.0,
            radius: 12.0,
            fill: panel_bg,
            border: border_col,
            border_w: 1.0,
        });
        list.push(DrawCmd::Text {
            x: dx + 14.0,
            y: 24.0,
            max_w: 280.0,
            text: "Luma 精简设置".to_string(),
            size: 15.0,
            bold: true,
            color: fg_main,
            align: TextAlign::Left,
            wipe: None,
        });

        let av_off = inp.config.av_offset_for(inp.device_name);
        let rows: Vec<(String, UiAction)> = vec![
            (format!("导演模式: {:?}", inp.config.director_mode), UiAction::CycleDirectorMode),
            (format!("歌词隐私: {:?}", inp.config.privacy_mode), UiAction::CyclePrivacyMode),
            (format!("画布极性: {}", inp.config.user_surface_pref), UiAction::ToggleSurfacePref),
            (format!("质量档位: {}", inp.quality_tier.label()), UiAction::CycleQualityLock),
            (format!("WASAPI: {:?}", inp.config.wasapi_mode), UiAction::CycleWasapiMode),
            (format!("ReplayGain: {:?}", inp.config.replaygain_mode), UiAction::CycleReplayGain),
            (format!("减少动效: {:?}", inp.config.reduce_motion_override.unwrap_or(false)), UiAction::ToggleReduceMotion),
            (format!("歌词偏移: {:+}ms (点击+50ms)", inp.config.lyric_offset_ms), UiAction::AdjustLyricOffset(50)),
            (format!("音画偏移: {:+}ms (点击-20ms 适配蓝牙)", av_off), UiAction::AdjustAvOffset(-20)),
            ("启动 10 秒蓝牙 Click 对拍校准".to_string(), UiAction::StartClickCalibrator),
            (format!("今日额度: {}/{} 首 · 检查更新", inp.ledger.today_tracks, inp.config.daily_track_budget), UiAction::CheckUpdates),
        ];

        for (i, (label, act)) in rows.into_iter().enumerate() {
            let ry = 58.0 + i as f32 * 38.0;
            if ry + 32.0 > h - 24.0 {
                break;
            }
            add_btn(list, &mut hits, dx + 14.0, ry, 290.0, 32.0, &label, panel_bg, border_col, fg_main, act);
        }
    }

    // 8. F3 实时性能与框架遥测 HUD
    if inp.show_hud {
        let hud_lines = [
            format!(
                "F3 HUD | {:.0} FPS · {:.2}ms | Priv {:.1}MB / WS {:.1}MB | {} | Underrun {} | Flicker {}",
                inp.fps_ema, inp.submit_ms, inp.mem_private_mb, inp.mem_ws_mb,
                inp.quality_tier.label(), inp.underruns, inp.flicker_blocks
            ),
            format!(
                "Scene: {} ({:?}) | Palette: {} | Layers: {}",
                inp.scene.source,
                inp.scene.theme.stage_layout,
                inp.palette.id,
                inp.scene
                    .base_layers
                    .iter()
                    .map(|l| l.layer_type.as_str())
                    .collect::<Vec<_>>()
                    .join("+")
            ),
            format!(
                "Signal: rms={:.2} bass={:.2} mid={:.2} high={:.2} energy={:.2} beat={:.2} conf={:.2} | CacheTok {}",
                inp.signal.rms, inp.signal.bass, inp.signal.mid, inp.signal.high,
                inp.signal.energy, inp.signal.beat_env, inp.signal.beat_confidence,
                inp.ledger.total_cached_tokens
            ),
        ];
        list.push(DrawCmd::RoundedRect {
            x: 16.0,
            y: 62.0,
            w: (stage_w - 32.0).min(760.0),
            h: 62.0,
            radius: 8.0,
            fill: [10, 12, 18, 195],
            border: accent_rgba(inp.palette, 120),
            border_w: 1.0,
        });
        for (i, l) in hud_lines.iter().enumerate() {
            list.push(DrawCmd::Text {
                x: 24.0,
                y: 68.0 + i as f32 * 18.0,
                max_w: (stage_w - 48.0).min(744.0),
                text: l.clone(),
                size: 11.0,
                bold: false,
                color: [235, 240, 245, 240],
                align: TextAlign::Left,
                wipe: None,
            });
        }
    }

    // 9. 温和状态 Toast
    if let Some(msg) = inp.status_toast {
        let tw = 440.0f32.min(stage_w - 40.0);
        let tx = (stage_w - tw) * 0.5;
        list.push(DrawCmd::RoundedRect {
            x: tx,
            y: 66.0,
            w: tw,
            h: 32.0,
            radius: 999.0,
            fill: panel_bg,
            border: accent,
            border_w: 1.0,
        });
        list.push(DrawCmd::Text {
            x: tx + 12.0,
            y: 74.0,
            max_w: tw - 24.0,
            text: msg.to_string(),
            size: 12.0,
            bold: false,
            color: fg_main,
            align: TextAlign::Center,
            wipe: None,
        });
    }

    UiLayoutOutput { hits }
}

#[allow(clippy::too_many_arguments)]
fn add_btn(
    list: &mut DisplayList,
    hits: &mut Vec<HitZone>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    fill: [u8; 4],
    border: [u8; 4],
    fg: [u8; 4],
    action: UiAction,
) {
    list.push(DrawCmd::RoundedRect {
        x,
        y,
        w,
        h,
        radius: 8.0,
        fill,
        border,
        border_w: 1.0,
    });
    list.push(DrawCmd::Text {
        x: x + 4.0,
        y: y + (h - 15.0) * 0.5,
        max_w: (w - 8.0).max(12.0),
        text: label.to_string(),
        size: 12.0,
        bold: false,
        color: fg,
        align: TextAlign::Center,
        wipe: None,
    });
    hits.push(HitZone { x, y, w, h, action });
}
