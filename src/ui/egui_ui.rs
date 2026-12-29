//! 基于 `egui 0.31`（原生 Windows DPI 自动缩放 + 原生中文 IME + 流畅滑块/滚动区）的
//! Apple Music + 椒盐音乐 + Liquid Glass 融合前端，内嵌 OpenAI Intelligent UI 开放式矢量舞台。

use crate::cover::CoverArt;
use crate::ui::canvas_render::{paint_composable_elements, CanvasRenderCache};
use crate::ui::{Rect as UiRect, UiAction, WindowMode};
use egui::{
    Align, Color32, ColorImage, Context, CornerRadius, FontData, FontDefinitions, FontFamily,
    FontId, Frame, Id, LayerId, Layout, Margin, Order, Pos2, Rect, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, TextEdit, TextureHandle, TextureOptions, Ui, Vec2,
};
use luma_core::{
    linear_to_srgb_u8, AppConfig, CanvasElement, CuratedPalette, FeedbackKind, LyricsDoc,
    LyricVisualScene, PlayMode, PlayQueue, QualityTier, SceneScript, SignalSnapshot, StageLayout,
    SurfaceMode, TokenLedger, CURATED_PALETTES,
};
use std::path::Path;
use std::sync::Arc;

/// 一次性为 `egui` 注册清晰的系统中文/英文字体（Microsoft YaHei + Segoe UI 双回退，无需打包 1.3MB 冗余字体）。
pub fn init_egui_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::empty();
    const CANDIDATES: [(&str, &str); 5] = [
        ("msyh", r"C:\Windows\Fonts\msyh.ttc"),
        ("segoe", r"C:\Windows\Fonts\segoeui.ttf"),
        ("simhei", r"C:\Windows\Fonts\simhei.ttf"),
        ("noto_cjk", "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
        ("dejavu", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
    ];
    let mut loaded = 0usize;
    for (name, path_str) in CANDIDATES {
        let p = Path::new(path_str);
        if p.exists() {
            if let Ok(bytes) = std::fs::read(p) {
                fonts
                    .font_data
                    .insert(name.to_string(), Arc::new(FontData::from_owned(bytes)));
                fonts
                    .families
                    .entry(FontFamily::Proportional)
                    .or_default()
                    .push(name.to_string());
                fonts
                    .families
                    .entry(FontFamily::Monospace)
                    .or_default()
                    .push(name.to_string());
                loaded += 1;
                if loaded >= 2 {
                    break;
                }
            }
        }
    }
    ctx.set_fonts(fonts);
}

/// GPU 封面/程序化黑胶纹理缓存（仅切歌或切色板时重建一次，常规帧零 CPU 拷贝）。
#[derive(Default)]
pub struct CoverTextureCache {
    key: String,
    tex: Option<TextureHandle>,
}

impl CoverTextureCache {
    pub fn get_or_update(
        &mut self,
        ctx: &Context,
        track_id: &str,
        cover: Option<&CoverArt>,
        pal: &CuratedPalette,
    ) -> &TextureHandle {
        let desired_key = if cover.is_some() {
            format!("cover:{track_id}")
        } else {
            format!("vinyl:{}:{:?}", pal.id, pal.surface)
        };
        if self.key != desired_key || self.tex.is_none() {
            let img = if let Some(c) = cover {
                ColorImage::from_rgba_unmultiplied([c.width as usize, c.height as usize], &c.rgba)
            } else {
                generate_vinyl_color_image(320, pal)
            };
            self.tex = Some(ctx.load_texture(
                &desired_key,
                img,
                TextureOptions::LINEAR,
            ));
            self.key = desired_key;
        }
        // SAFETY/Guarantee: 上方分支必初始化 self.tex
        self.tex.as_ref().unwrap_or_else(|| unreachable!())
    }
}

pub struct EguiFrameInput<'a> {
    pub window_mode: WindowMode,
    pub paused: bool,
    pub muted: bool,
    pub volume: f32,
    pub controls_alpha: f32,
    pub cover_scale: f32,
    pub lyric_scroll_pos: f32,
    pub time: f32,
    pub show_hud: bool,
    pub show_ai_popover: bool,
    pub show_library: bool,
    pub show_settings: bool,
    pub queue: &'a PlayQueue,
    pub track_id: &'a str,
    pub track_title: &'a str,
    pub track_artist: &'a str,
    pub format_badge: &'a str,
    pub duration_ms: u64,
    pub position_ms: u64,
    pub lyrics: &'a LyricsDoc,
    pub active_lyric_idx: Option<usize>,
    pub word_progress: f32,
    pub active_echo_word: Option<(&'a str, f32)>,
    pub active_visual: Option<&'a LyricVisualScene>,
    pub visual_alpha: f32,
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
pub struct EguiFrameOutput {
    pub actions: Vec<UiAction>,
    pub set_volume: Option<f32>,
    pub prompt_mood_submit: Option<String>,
    pub glass_rect0_px: UiRect,
    pub glass_rect1_px: UiRect,
    pub glass_radius0_px: f32,
    pub glass_radius1_px: f32,
    pub split_scrim: f32,
    pub lyrics_on_right: bool,
    pub start_drag_window: bool,
    pub toggle_maximize: bool,
    pub want_keyboard: bool,
}

fn fmt_ms(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

fn pal_rgb(lin: [f32; 3]) -> [u8; 3] {
    [
        linear_to_srgb_u8(lin[0]),
        linear_to_srgb_u8(lin[1]),
        linear_to_srgb_u8(lin[2]),
    ]
}

fn c32(rgb: [u8; 3], a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], a)
}

fn to_phys_rect(r: Rect, ppp: f32) -> UiRect {
    UiRect {
        x: r.left() * ppp,
        y: r.top() * ppp,
        w: r.width() * ppp,
        h: r.height() * ppp,
    }
}

/// 构建完整一帧 DPI 自适应 `egui` 界面 + OpenAI Intelligent UI 可组合矢量艺术层。
pub fn build_egui_frame(
    ctx: &Context,
    inp: &EguiFrameInput<'_>,
    mood_text: &mut String,
    cover_cache: &mut CoverTextureCache,
    canvas_cache: &mut CanvasRenderCache,
) -> EguiFrameOutput {
    let mut out = EguiFrameOutput::default();
    let is_light = inp.palette.surface == SurfaceMode::Light;
    let ppp = ctx.pixels_per_point();
    let screen = ctx.screen_rect();
    let w = screen.width();
    let h = screen.height();

    let pri_rgb = pal_rgb(inp.palette.primary);
    let acc_rgb = pal_rgb(inp.palette.accent);
    let accent = c32(acc_rgb, 255);
    let accent_soft = c32(acc_rgb, if is_light { 42 } else { 58 });
    let fg_main = if is_light { Color32::from_rgb(24, 26, 32) } else { Color32::from_rgb(248, 250, 254) };
    let fg_sub = if is_light { Color32::from_rgba_unmultiplied(28, 32, 40, 185) } else { Color32::from_rgba_unmultiplied(236, 240, 248, 190) };
    let fg_dim = if is_light { Color32::from_rgba_unmultiplied(28, 32, 40, 118) } else { Color32::from_rgba_unmultiplied(230, 236, 246, 128) };
    let glass_tint = if is_light {
        Color32::from_rgba_unmultiplied(252, 250, 246, 212)
    } else {
        Color32::from_rgba_unmultiplied(15, 19, 28, 182)
    };
    let glass_border = if is_light {
        Color32::from_rgba_unmultiplied(24, 26, 32, 48)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 52)
    };
    let pill_bg = if is_light {
        Color32::from_rgba_unmultiplied(24, 26, 32, 26)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 28)
    };
    let pill_hover = if is_light {
        Color32::from_rgba_unmultiplied(24, 26, 32, 46)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 54)
    };

    // 设置全局精致深/浅自适应透明样式（确保浅色宣纸模式下所有按钮/文字高对比度清晰可读）
    let mut style = (*ctx.style()).clone();
    style.visuals = if is_light { egui::Visuals::light() } else { egui::Visuals::dark() };
    style.visuals.window_fill = Color32::TRANSPARENT;
    style.visuals.panel_fill = Color32::TRANSPARENT;
    style.visuals.extreme_bg_color = if is_light {
        Color32::from_rgba_unmultiplied(24, 26, 32, 16)
    } else {
        Color32::from_rgba_unmultiplied(6, 9, 14, 185)
    };
    style.visuals.override_text_color = Some(fg_main);
    style.visuals.widgets.inactive.weak_bg_fill = pill_bg;
    style.visuals.widgets.inactive.bg_fill = pill_bg;
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, glass_border);
    style.visuals.widgets.hovered.weak_bg_fill = pill_hover;
    style.visuals.widgets.hovered.bg_fill = pill_hover;
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, accent);
    style.visuals.widgets.active.weak_bg_fill = accent_soft;
    style.visuals.widgets.active.bg_fill = accent_soft;
    style.visuals.widgets.inactive.corner_radius = CornerRadius::same(10);
    style.visuals.widgets.hovered.corner_radius = CornerRadius::same(10);
    style.visuals.widgets.active.corner_radius = CornerRadius::same(10);
    ctx.set_style(style);

    let cover_tex_id = cover_cache
        .get_or_update(ctx, inp.track_id, inp.cover, inp.palette)
        .id();

    // -------------------------------------------------------------------------
    // 形态 1：迷你桌面条（清晰易点 DPI 自适应）
    // -------------------------------------------------------------------------
    if inp.window_mode == WindowMode::MiniBar {
        let card = screen.shrink(4.0);
        out.glass_rect0_px = to_phys_rect(card, ppp);
        out.glass_radius0_px = 18.0 * ppp;
        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                let painter = ui.painter();
                painter.rect(card, CornerRadius::same(18), glass_tint, Stroke::new(1.0_f32, glass_border), StrokeKind::Inside);
                let drag_resp = ui.interact(card, Id::new("mini_drag"), Sense::click_and_drag());
                if drag_resp.drag_started() {
                    out.start_drag_window = true;
                }
                let cov_sz = (h - 24.0).clamp(44.0, 62.0);
                let cov_r = Rect::from_min_size(Pos2::new(14.0, (h - cov_sz) * 0.5), Vec2::splat(cov_sz));
                painter.image(cover_tex_id, cov_r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                let tx = cov_r.right() + 14.0;
                painter.text(Pos2::new(tx, cov_r.top() + 8.0), egui::Align2::LEFT_TOP, inp.track_title, FontId::proportional(15.0), fg_main);
                let sub = inp.active_lyric_idx.and_then(|i| inp.lyrics.lines.get(i)).map(|l| l.text.as_str()).unwrap_or(inp.track_artist);
                painter.text(Pos2::new(tx, cov_r.top() + 30.0), egui::Align2::LEFT_TOP, sub, FontId::proportional(12.5), fg_sub);

                let cy = h * 0.5;
                if draw_round_fab(ui, Pos2::new(w - 110.0, cy), 20.0, inp.paused, is_light) {
                    out.actions.push(UiAction::TogglePlay);
                }
                if draw_vec_icon_btn(ui, Pos2::new(w - 66.0, cy), 18.0, VecIcon::Next, fg_main, pill_hover, false, "下一曲") {
                    out.actions.push(UiAction::NextTrack);
                }
                if draw_vec_icon_btn(ui, Pos2::new(w - 28.0, cy), 17.0, VecIcon::Expand, fg_sub, pill_hover, false, "展开主界面") {
                    out.actions.push(UiAction::ToggleMiniBar);
                }
            });
        return out;
    }

    // -------------------------------------------------------------------------
    // 形态 2：桌面悬浮歌词
    // -------------------------------------------------------------------------
    if inp.window_mode == WindowMode::DesktopLyrics {
        let pill = screen.shrink(6.0);
        out.glass_rect0_px = to_phys_rect(pill, ppp);
        out.glass_radius0_px = 20.0 * ppp;
        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                ui.painter().rect(pill, CornerRadius::same(20), glass_tint, Stroke::new(1.0_f32, glass_border), StrokeKind::Inside);
                let drag_resp = ui.interact(pill, Id::new("dlyr_drag"), Sense::click_and_drag());
                if drag_resp.drag_started() {
                    out.start_drag_window = true;
                }
                let cur = inp.active_lyric_idx.and_then(|i| inp.lyrics.lines.get(i)).map(|l| l.text.as_str()).unwrap_or(inp.track_title);
                ui.painter().text(pill.center(), egui::Align2::CENTER_CENTER, cur, FontId::proportional(28.0), fg_main);
            });
        return out;
    }

    // -------------------------------------------------------------------------
    // 形态 3：沉浸主舞台（底层 OpenAI Intelligent UI 开放矢量层 + 顶层大按钮清晰 UI）
    // -------------------------------------------------------------------------

    // 3.1 背景艺术层：渲染 LLM 现场自由组合出的开放式 SVG Path / 粒子发射器 / 动态群组！
    let bg_painter = ctx.layer_painter(LayerId::background());
    if let Some(vis) = inp.active_visual {
        paint_composable_elements(
            &bg_painter,
            screen,
            &vis.elements,
            inp.palette,
            inp.signal,
            inp.time,
            inp.visual_alpha,
            canvas_cache,
        );
    }

    // 3.2 Slot 1 巨幅意象背景衬字（lyric_echo，7% 极克制透明水印）
    if let Some((word, strength)) = inp.active_echo_word {
        let a = (strength.clamp(0.0, 1.0) * 20.0) as u8;
        if a > 2 {
            bg_painter.text(
                Pos2::new(w * 0.56, h * 0.34),
                egui::Align2::CENTER_CENTER,
                word,
                FontId::proportional((h * 0.25).clamp(80.0, 180.0)),
                Color32::from_rgba_unmultiplied(fg_main.r(), fg_main.g(), fg_main.b(), a),
            );
        }
    }

    // 3.3 舞台构图与主体交互层（始终保持左封面右歌词黄金分屏，PoeticVertical 附加诗意竖线装饰，避免 AI 右区主构图与封面控制区重叠）
    let has_lyrics = !inp.lyrics.lines.is_empty();
    let use_split = has_lyrics && w >= 720.0 && inp.scene.theme.stage_layout != StageLayout::MinimalBottom;
    let is_poetic_accent = use_split && inp.scene.theme.stage_layout == StageLayout::PoeticVertical;
    out.split_scrim = if use_split { 0.80 } else { 0.22 };
    out.lyrics_on_right = true;

    egui::CentralPanel::default()
        .frame(Frame::NONE)
        .show(ctx, |ui| {
            // A. 顶部隐形拖拽区域（48dp 高，支持拖拽移动 & 双击最大化）
            let drag_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new((w - 390.0).max(160.0), 50.0));
            let drag_resp = ui.interact(drag_rect, Id::new("top_drag_strip"), Sense::click_and_drag());
            if drag_resp.double_clicked() {
                out.toggle_maximize = true;
            } else if drag_resp.drag_started() {
                out.start_drag_window = true;
            }

            // B. 左上角清晰状态标识（显示当前色板 + AI 现场自由构图标题与原语统计）
            let any_overlay = inp.show_ai_popover || inp.show_library || inp.show_settings;
            let chrome_a = if any_overlay { 1.0 } else { inp.controls_alpha.clamp(0.45, 1.0) };
            let status_txt = if let Some(vis) = inp.active_visual {
                let tag = if vis.from_llm { "AI 实时构图" } else { "即时意象" };
                format!(
                    "{}  ·  {}：{} ({} 原语)",
                    inp.palette.name,
                    tag,
                    vis.title,
                    count_elements(&vis.elements)
                )
            } else if !inp.scene.theme.rationale.is_empty() {
                format!("{}  ·  {}", inp.palette.name, inp.scene.theme.rationale)
            } else {
                format!("Luma  ·  {}", inp.palette.name)
            };
            ui.painter().circle_filled(
                Pos2::new(24.0, 26.0),
                5.0,
                Color32::from_rgba_unmultiplied(acc_rgb[0], acc_rgb[1], acc_rgb[2], (255.0 * chrome_a) as u8),
            );
            ui.painter().text(
                Pos2::new(38.0, 26.0),
                egui::Align2::LEFT_CENTER,
                status_txt,
                FontId::proportional(13.5),
                Color32::from_rgba_unmultiplied(fg_sub.r(), fg_sub.g(), fg_sub.b(), (215.0 * chrome_a) as u8),
            );

            // C. 右上角清晰大尺寸玻璃胶囊功能按钮 + 舒适窗口控制（彻底告别看不清的小点！）
            let top_y = 10.0;
            let btn_h = 34.0;
            let mut rx = w - 14.0;

            // 关闭 × / 最大化 □ / 最小化 —（36x34dp 舒适矢量点击区）
            let win_btns = [
                (VecIcon::Close, UiAction::WindowClose, true, "关闭"),
                (VecIcon::Maximize, UiAction::WindowToggleMaximize, false, "最大化 / 还原"),
                (VecIcon::Minimize, UiAction::WindowMinimize, false, "最小化"),
            ];
            for (icon, act, is_close, tip) in win_btns {
                rx -= 38.0;
                let r = Rect::from_min_size(Pos2::new(rx, top_y), Vec2::new(36.0, btn_h));
                let resp = ui.interact(r, Id::new(tip), Sense::click()).on_hover_text(tip);
                if resp.hovered() {
                    let bg = if is_close { Color32::from_rgb(228, 66, 66) } else { pill_hover };
                    ui.painter().rect_filled(r, CornerRadius::same(10), bg);
                }
                let col = if resp.hovered() && is_close { Color32::WHITE } else { fg_main };
                paint_vec_icon(ui.painter(), r.center(), 6.5, icon, col);
                if resp.clicked() {
                    out.actions.push(act);
                }
            }

            // 细分隔线
            rx -= 12.0;
            ui.painter().line_segment(
                [Pos2::new(rx, top_y + 7.0), Pos2::new(rx, top_y + btn_h - 7.0)],
                Stroke::new(1.0_f32, glass_border),
            );
            rx -= 10.0;

            // 3 枚清晰带矢量图标+汉字的大胶囊按钮：设置 / 队列 / AI 舞台
            let q_lbl = if inp.queue.tracks.is_empty() {
                "队列".to_string()
            } else {
                format!("队列 {}", inp.queue.tracks.len())
            };
            let nav_pills: [(VecIcon, &str, f32, bool, UiAction); 3] = [
                (VecIcon::Gear, "设置", 84.0, inp.show_settings, UiAction::ToggleSettingsDrawer),
                (VecIcon::Queue, &q_lbl, 92.0, inp.show_library, UiAction::ToggleLibraryDrawer),
                (VecIcon::Sparkles, "AI 舞台", 104.0, inp.show_ai_popover, UiAction::ToggleAiPopover),
            ];
            for (icon, lbl, bw, active, act) in nav_pills {
                rx -= bw + 8.0;
                let r = Rect::from_min_size(Pos2::new(rx, top_y), Vec2::new(bw, btn_h));
                let resp = ui.interact(r, Id::new(("nav_pill", lbl)), Sense::click());
                let fill = if active {
                    accent_soft
                } else if resp.hovered() {
                    pill_hover
                } else {
                    pill_bg
                };
                let stroke = Stroke::new(1.0_f32, if active { accent } else { glass_border });
                ui.painter().rect(r, CornerRadius::same(12), fill, stroke, StrokeKind::Inside);
                let txt_col = if active { accent } else { fg_main };
                paint_vec_icon(ui.painter(), Pos2::new(r.left() + 19.0, r.center().y), 6.5, icon, txt_col);
                ui.painter().text(
                    Pos2::new(r.left() + 33.0, r.center().y),
                    egui::Align2::LEFT_CENTER,
                    lbl,
                    FontId::proportional(13.5),
                    txt_col,
                );
                if resp.clicked() {
                    out.actions.push(act);
                }
            }

            // D. 左侧（或居中）大封面 + 元信息 + 连续进度条 + 大尺寸主播放控制 + 音量条
            let art_base = if use_split {
                (h * 0.39).min(w * 0.27).clamp(210.0, 310.0)
            } else {
                (h * 0.41).clamp(220.0, 316.0)
            };
            let panel_w = art_base.max(300.0);
            let total_h = art_base + 24.0 + 54.0 + 36.0 + 68.0 + 44.0;
            let col_cx = if use_split {
                w * 0.25
            } else {
                w * 0.50
            };
            let art_top = ((h - total_h) * 0.5 + 12.0).max(66.0);
            let scale = inp.cover_scale.clamp(0.90, 1.04);
            let art_sz = art_base * scale;
            let art_rect = Rect::from_center_size(
                Pos2::new(col_cx, art_top + art_base * 0.5),
                Vec2::splat(art_sz),
            );

            // 平滑高斯环境投影（egui 原生解析圆角高斯阴影，零矩形阶梯条纹）
            if !is_light {
                ui.painter().add(
                    egui::Shadow {
                        offset: [0, 10],
                        blur: 44,
                        spread: 2,
                        color: c32(pri_rgb, 68),
                    }
                    .as_shape(art_rect, CornerRadius::same(20)),
                );
            }
            ui.painter().add(
                egui::Shadow {
                    offset: [0, 14],
                    blur: 32,
                    spread: 0,
                    color: Color32::from_black_alpha(if is_light { 38 } else { 115 }),
                }
                .as_shape(art_rect, CornerRadius::same(20)),
            );

            // 专辑封面 / 黑胶唱片（带平滑圆角与 1px 高光微边）
            egui::Image::new((cover_tex_id, art_rect.size()))
                .corner_radius(CornerRadius::same(20))
                .paint_at(ui, art_rect);
            ui.painter().rect_stroke(
                art_rect,
                CornerRadius::same(20),
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, if is_light { 110 } else { 52 })),
                StrokeKind::Inside,
            );

            // 曲名 + 歌手 + 无损音质徽标
            let ctrl_left = col_cx - panel_w * 0.5;
            let info_y = art_top + art_base + 24.0;
            let (t_pos, t_align) = if use_split {
                (Pos2::new(ctrl_left, info_y), egui::Align2::LEFT_TOP)
            } else {
                (Pos2::new(col_cx, info_y), egui::Align2::CENTER_TOP)
            };
            ui.painter().text(t_pos, t_align, inp.track_title, FontId::proportional(22.0), fg_main);
            ui.painter().text(
                t_pos + Vec2::new(0.0, 30.0),
                t_align,
                format!("{}  ·  {}", inp.track_artist, inp.format_badge),
                FontId::proportional(13.5),
                fg_sub,
            );

            // 流畅连续进度条（24dp 舒适热区，支持点击与拖拽 Seek）
            let scrub_y = info_y + 66.0;
            let scrub_rect = Rect::from_min_size(Pos2::new(ctrl_left, scrub_y - 10.0), Vec2::new(panel_w, 24.0));
            let scrub_resp = ui.interact(scrub_rect, Id::new("seek_bar"), Sense::click_and_drag());
            let prog = if inp.duration_ms > 0 {
                (inp.position_ms as f32 / inp.duration_ms as f32).clamp(0.0, 1.0)
            } else {
                (inp.signal.play_time_sec % 60.0) / 60.0
            };
            if (scrub_resp.clicked() || scrub_resp.dragged()) && inp.duration_ms > 0 {
                if let Some(pos) = scrub_resp.interact_pointer_pos() {
                    let frac = ((pos.x - ctrl_left) / panel_w).clamp(0.0, 1.0);
                    out.actions.push(UiAction::SeekMs((inp.duration_ms as f32 * frac) as u64));
                }
            }
            let rail_h = if scrub_resp.hovered() || scrub_resp.dragged() { 7.0 } else { 4.5 };
            let rail_r = Rect::from_min_size(Pos2::new(ctrl_left, scrub_y - rail_h * 0.5), Vec2::new(panel_w, rail_h));
            ui.painter().rect_filled(rail_r, CornerRadius::same(4), pill_bg);
            let fill_r = Rect::from_min_size(rail_r.min, Vec2::new((panel_w * prog).max(rail_h), rail_h));
            let prog_col = if is_light { Color32::from_rgb(28, 30, 38) } else { Color32::WHITE };
            ui.painter().rect_filled(fill_r, CornerRadius::same(4), prog_col);
            if scrub_resp.hovered() || scrub_resp.dragged() {
                ui.painter().circle_filled(Pos2::new(ctrl_left + panel_w * prog, scrub_y), 7.5, prog_col);
            }
            ui.painter().text(Pos2::new(ctrl_left, scrub_y + 12.0), egui::Align2::LEFT_TOP, fmt_ms(inp.position_ms), FontId::proportional(12.0), fg_dim);
            ui.painter().text(
                Pos2::new(ctrl_left + panel_w, scrub_y + 12.0),
                egui::Align2::RIGHT_TOP,
                if inp.duration_ms > 0 { fmt_ms(inp.duration_ms) } else { "∞".into() },
                FontId::proportional(12.0),
                fg_dim,
            );

            // 大尺寸清晰主播放控制条（58dp 主播放大圆钮 + 40–44dp 矢量控制按钮，零方块零模糊！）
            let trans_cy = scrub_y + 62.0;
            let (mode_icon, mode_tip) = match inp.queue.mode {
                PlayMode::Shuffle => (VecIcon::Shuffle, "随机播放（点击切换）"),
                PlayMode::RepeatAll => (VecIcon::Repeat, "列表循环（点击切换）"),
                PlayMode::RepeatOne => (VecIcon::RepeatOne, "单曲循环（点击切换）"),
                PlayMode::Sequential => (VecIcon::Sequential, "顺序播放（点击切换）"),
            };
            if draw_vec_icon_btn(ui, Pos2::new(col_cx - 122.0, trans_cy), 21.0, mode_icon, if inp.queue.mode != PlayMode::Sequential { accent } else { fg_sub }, pill_hover, false, mode_tip) {
                out.actions.push(UiAction::CyclePlayMode);
            }
            if draw_vec_icon_btn(ui, Pos2::new(col_cx - 66.0, trans_cy), 23.0, VecIcon::Prev, fg_main, pill_hover, false, "上一曲 (Left)") {
                out.actions.push(UiAction::PrevTrack);
            }
            if draw_round_fab(ui, Pos2::new(col_cx, trans_cy), 29.0, inp.paused, is_light) {
                out.actions.push(UiAction::TogglePlay);
            }
            if draw_vec_icon_btn(ui, Pos2::new(col_cx + 66.0, trans_cy), 23.0, VecIcon::Next, fg_main, pill_hover, false, "下一曲 (Right)") {
                out.actions.push(UiAction::NextTrack);
            }
            if draw_vec_icon_btn(ui, Pos2::new(col_cx + 122.0, trans_cy), 21.0, VecIcon::Folder, fg_sub, pill_hover, false, "打开本地音乐 / CUE (O)") {
                out.actions.push(UiAction::OpenFiles);
            }

            // 清晰内联音量滑块（34dp 矢量静音按钮 + 172dp 连续拖拽条）
            let vol_cy = trans_cy + 50.0;
            let vol_w = 172.0;
            let v_left = col_cx - vol_w * 0.5 + 14.0;
            let spk_icon = if inp.muted || inp.volume <= 0.005 { VecIcon::VolumeMuted } else { VecIcon::VolumeHigh };
            if draw_vec_icon_btn(ui, Pos2::new(v_left - 24.0, vol_cy), 18.0, spk_icon, fg_sub, pill_hover, false, "静音 / 恢复") {
                out.actions.push(UiAction::ToggleMute);
            }
            let v_rect = Rect::from_min_size(Pos2::new(v_left, vol_cy - 10.0), Vec2::new(vol_w, 20.0));
            let v_resp = ui.interact(v_rect, Id::new("vol_bar"), Sense::click_and_drag());
            let v_val = if inp.muted { 0.0 } else { inp.volume.clamp(0.0, 1.0) };
            if v_resp.clicked() || v_resp.dragged() {
                if let Some(pos) = v_resp.interact_pointer_pos() {
                    out.set_volume = Some(((pos.x - v_left) / vol_w).clamp(0.0, 1.0));
                }
            }
            let vh = if v_resp.hovered() || v_resp.dragged() { 6.0 } else { 4.0 };
            ui.painter().rect_filled(Rect::from_min_size(Pos2::new(v_left, vol_cy - vh * 0.5), Vec2::new(vol_w, vh)), CornerRadius::same(3), pill_bg);
            ui.painter().rect_filled(Rect::from_min_size(Pos2::new(v_left, vol_cy - vh * 0.5), Vec2::new((vol_w * v_val).max(vh), vh)), CornerRadius::same(3), prog_col);
            if v_resp.hovered() || v_resp.dragged() {
                ui.painter().circle_filled(Pos2::new(v_left + vol_w * v_val, vol_cy), 6.5, prog_col);
            }

            // E. 右侧裸浮巨字弹簧歌词（零灰黑框，自动隐藏制作人员元信息行，支持点击任意行跳转！）
            if use_split {
                let lyr_x = (col_cx + panel_w * 0.5 + 56.0).max(w * 0.47);
                let lyr_w = (w - lyr_x - 56.0).max(260.0);
                let lyr_align = egui::Align2::LEFT_TOP;
                if is_poetic_accent {
                    ui.painter().line_segment(
                        [Pos2::new(lyr_x - 24.0, h * 0.18), Pos2::new(lyr_x - 24.0, h * 0.82)],
                        Stroke::new(1.5_f32, c32(acc_rgb, 110)),
                    );
                }

                let center_y = h * 0.44;
                let line_step = 74.0f32;
                let scroll = inp.lyric_scroll_pos;
                let start_i = (scroll.floor() as isize - 4).max(0) as usize;
                let end_i = ((scroll.ceil() as isize + 5).max(0) as usize).min(inp.lyrics.lines.len());
                let cur_is_real = inp
                    .active_lyric_idx
                    .and_then(|ai| inp.lyrics.lines.get(ai))
                    .map(|l| !l.is_credit)
                    .unwrap_or(false);

                for li in start_i..end_i {
                    let line = &inp.lyrics.lines[li];
                    if line.is_credit && cur_is_real {
                        continue;
                    }
                    let dist = li as f32 - scroll;
                    let abs_d = dist.abs();
                    let extra_below = if dist > 0.4 && inp.config.show_translation {
                        let has_tr = inp.active_lyric_idx.and_then(|ai| inp.lyrics.lines.get(ai)).and_then(|l| l.translation.as_ref()).is_some();
                        if has_tr { 32.0 } else { 0.0 }
                    } else {
                        0.0
                    };
                    let ly = center_y + dist * line_step + extra_below;
                    if ly < 68.0 || ly > h - 68.0 {
                        continue;
                    }
                    let edge_fade = ((ly - 68.0) / 72.0).clamp(0.0, 1.0) * ((h - 68.0 - ly) / 80.0).clamp(0.0, 1.0);
                    let is_active = inp.active_lyric_idx == Some(li);

                    let row_r = Rect::from_min_size(Pos2::new(lyr_x - 10.0, ly - 6.0), Vec2::new(lyr_w + 20.0, 52.0));
                    let row_resp = if !any_overlay {
                        Some(ui.interact(row_r, Id::new(("lyr_row", li)), Sense::click()))
                    } else {
                        None
                    };
                    let hovered = row_resp.as_ref().map(|r| r.hovered()).unwrap_or(false);
                    if hovered && !is_active {
                        ui.painter().rect_filled(row_r, CornerRadius::same(12), pill_bg);
                    }
                    if row_resp.as_ref().map(|r| r.clicked()).unwrap_or(false) {
                        out.actions.push(UiAction::SeekMs(line.time_ms));
                    }

                    let (sz, base_a): (f32, f32) = if is_active {
                        (31.0, 1.0)
                    } else if abs_d < 1.35 {
                        (21.0, 0.48)
                    } else if abs_d < 2.35 {
                        (18.5, 0.28)
                    } else {
                        (16.5, 0.14)
                    };
                    let fa = ((base_a + if hovered { 0.28_f32 } else { 0.0_f32 }).min(1.0) * edge_fade * 255.0) as u8;
                    let anchor_x = if lyr_align == egui::Align2::RIGHT_TOP { lyr_x + lyr_w } else { lyr_x };

                    // 轻柔投影保证在任意绚烂 AI 矢量画面前清晰锐利
                    if !is_light && is_active {
                        ui.painter().text(
                            Pos2::new(anchor_x, ly + 2.0),
                            lyr_align,
                            &line.text,
                            FontId::proportional(sz),
                            Color32::from_rgba_unmultiplied(4, 6, 12, (110.0 * edge_fade) as u8),
                        );
                    }
                    ui.painter().text(
                        Pos2::new(anchor_x, ly),
                        lyr_align,
                        &line.text,
                        FontId::proportional(sz),
                        Color32::from_rgba_unmultiplied(fg_main.r(), fg_main.g(), fg_main.b(), fa),
                    );

                    // 当前行底部极细流光进度指示线（丝滑逐字节奏感）
                    if is_active {
                        let bar_w = (lyr_w * 0.55).min(280.0);
                        let bx = if lyr_align == egui::Align2::RIGHT_TOP { anchor_x - bar_w } else { anchor_x };
                        ui.painter().rect_filled(
                            Rect::from_min_size(Pos2::new(bx, ly + 39.0), Vec2::new(bar_w * inp.word_progress.clamp(0.02, 1.0), 2.5)),
                            CornerRadius::same(2),
                            c32(acc_rgb, (215.0 * edge_fade) as u8),
                        );
                        if inp.config.show_translation {
                            if let Some(tr) = &line.translation {
                                ui.painter().text(
                                    Pos2::new(anchor_x, ly + 46.0),
                                    lyr_align,
                                    tr,
                                    FontId::proportional(15.0),
                                    Color32::from_rgba_unmultiplied(fg_sub.r(), fg_sub.g(), fg_sub.b(), (205.0 * edge_fade) as u8),
                                );
                            }
                        }
                    }
                }
            } else if inp.queue.tracks.is_empty() {
                let pr = Rect::from_center_size(Pos2::new(w * 0.5, h - 34.0), Vec2::new(340.0, 36.0));
                let presp = ui.interact(pr, Id::new("empty_hint"), Sense::click());
                ui.painter().rect(pr, CornerRadius::same(18), if presp.hovered() { pill_hover } else { pill_bg }, Stroke::new(1.0_f32, glass_border), StrokeKind::Inside);
                paint_vec_icon(ui.painter(), Pos2::new(pr.left() + 24.0, pr.center().y), 6.5, VecIcon::Folder, fg_sub);
                ui.painter().text(Pos2::new(pr.left() + 38.0, pr.center().y), egui::Align2::LEFT_CENTER, "拖入 FLAC / MP3 / CUE，或点此添加本地音乐", FontId::proportional(13.0), fg_sub);
                if presp.clicked() {
                    out.actions.push(UiAction::OpenFiles);
                }
            }

            // F. 底部 Toast
            if let Some(toast) = inp.status_toast {
                let tw = (toast.chars().count() as f32 * 13.0 + 44.0).clamp(200.0, (w - 80.0).min(520.0));
                let tr = Rect::from_center_size(Pos2::new(w * 0.5, h - 36.0), Vec2::new(tw, 36.0));
                out.glass_rect1_px = to_phys_rect(tr, ppp);
                out.glass_radius1_px = 18.0 * ppp;
                ui.painter().rect(tr, CornerRadius::same(18), if is_light { Color32::from_rgba_unmultiplied(248, 246, 241, 225) } else { Color32::from_rgba_unmultiplied(16, 20, 28, 205) }, Stroke::new(1.0_f32, glass_border), StrokeKind::Inside);
                ui.painter().text(tr.center(), egui::Align2::CENTER_CENTER, toast, FontId::proportional(13.0), fg_main);
            }
        });

    // -------------------------------------------------------------------------
    // 3.4 Liquid Glass 浮层 A：✦ AI 舞台（OpenAI Intelligent UI 实时开放式创作面板）
    // -------------------------------------------------------------------------
    if inp.show_ai_popover {
        let pw = 382.0;
        let area_resp = egui::Area::new(Id::new("ai_studio_popover"))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new((w - pw - 16.0).max(12.0), 54.0))
            .show(ctx, |ui| {
                Frame::NONE
                    .fill(glass_tint)
                    .stroke(Stroke::new(1.0_f32, glass_border))
                    .corner_radius(CornerRadius::same(20))
                    .inner_margin(Margin::same(18))
                    .show(ui, |ui| {
                        ui.set_width(pw - 36.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("AI 智能视觉舞台").size(16.0).strong().color(fg_main));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(&inp.scene.source).size(11.5).color(fg_dim));
                            });
                        });
                        ui.add_space(6.0);

                        // 当前 AI 现场自由构图信息卡
                        let vis_summary = if let Some(vis) = inp.active_visual {
                            format!(
                                "当前画布：「{}」 · {} 个可组合原语{}",
                                vis.title,
                                count_elements(&vis.elements),
                                if vis.from_llm { " (LLM 实时创作)" } else { " (本地保底)" }
                            )
                        } else {
                            format!("“{}”", inp.scene.theme.rationale)
                        };
                        ui.label(RichText::new(vis_summary).size(13.0).color(accent));
                        ui.add_space(10.0);

                        // 原生 Windows 中文 IME 自由灵感输入框（画任何想象中的画面！）
                        ui.label(RichText::new("告诉 AI 你想画什么（不限题材，纸船/鲸鱼/摩天轮/下雨/爱心均可）").size(12.0).color(fg_dim));
                        ui.add_space(4.0);
                        let te = ui.add_sized(
                            [pw - 36.0, 36.0],
                            TextEdit::singleline(mood_text)
                                .font(FontId::proportional(14.0))
                                .hint_text("例如：黄昏河面漂浮的纸船 / 蓝鲸游过星空"),
                        );
                        if te.has_focus() {
                            out.want_keyboard = true;
                        }
                        let enter_hit = te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        ui.add_space(8.0);

                        let regen_btn = ui.add_sized(
                            [pw - 36.0, 38.0],
                            egui::Button::new(RichText::new("让 AI 现场构图并流式绘制").size(14.0).strong().color(fg_main))
                                .fill(accent_soft)
                                .stroke(Stroke::new(1.0_f32, accent)),
                        );
                        if enter_hit || regen_btn.clicked() {
                            let m = mood_text.trim().to_string();
                            if !m.is_empty() {
                                out.prompt_mood_submit = Some(m);
                            } else {
                                out.actions.push(UiAction::RegenerateLlm);
                            }
                        }

                        ui.add_space(12.0);
                        ui.label(RichText::new("一键开放式 AI 绘画示例（实时调用 DeepSeek 自由组合 SVG）").size(12.0).color(fg_dim));
                        ui.add_space(5.0);
                        const DEMOS: [(&str, &str); 6] = [
                            ("雨夜纸船", "雨夜河面上随波晃动的白色纸船、细雨与水面涟漪"),
                            ("心动玫瑰", "浪漫温柔的玫瑰与向上飘浮的半透明玻璃爱心"),
                            ("星海蓝鲸", "一头发光蓝鲸缓缓游过璀璨星河与流星云海"),
                            ("冬夜初雪", "安静冬夜飘落的六瓣雪花与窗前暖灯"),
                            ("樱花微风", "春风吹拂下翩翩飞舞的粉色樱花瓣与弯月"),
                            ("霓虹摩天轮", "午夜城市霓虹散景与缓缓旋转的发光摩天轮"),
                        ];
                        egui::Grid::new("ai_demo_grid").num_columns(3).spacing([8.0, 8.0]).show(ui, |ui| {
                            for (idx, (lbl, prompt)) in DEMOS.iter().enumerate() {
                                if ui.add_sized([108.0, 32.0], egui::Button::new(RichText::new(*lbl).size(13.0))).clicked() {
                                    *mood_text = (*prompt).to_string();
                                    out.prompt_mood_submit = Some((*prompt).to_string());
                                }
                                if idx % 3 == 2 {
                                    ui.end_row();
                                }
                            }
                        });

                        // 若当前歌曲已有 AI 歌词分镜，展示可点击跳转的分镜时间轴（实时验收每一段歌词如何驱动画面！）
                        if !inp.scene.lyric_visuals.is_empty() && !inp.lyrics.lines.is_empty() {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(format!(
                                    "本曲 AI 歌词分镜（{} 幕 · 点击跳至该段画面）",
                                    inp.scene.lyric_visuals.len()
                                ))
                                .size(12.0)
                                .color(fg_dim),
                            );
                            ui.add_space(5.0);
                            egui::Grid::new("ai_storyboard_grid")
                                .num_columns(2)
                                .spacing([8.0, 6.0])
                                .show(ui, |ui| {
                                    for (vi, vis) in inp.scene.lyric_visuals.iter().take(8).enumerate() {
                                        let is_cur = inp
                                            .active_lyric_idx
                                            .map(|li| vis.from_line <= li && li <= vis.to_line)
                                            .unwrap_or(false);
                                        let lbl = format!("L{}-{} {}", vis.from_line, vis.to_line, vis.title);
                                        let mut btn = egui::Button::new(
                                            RichText::new(lbl)
                                                .size(12.0)
                                                .color(if is_cur { accent } else { fg_main }),
                                        );
                                        if is_cur {
                                            btn = btn.fill(accent_soft).stroke(Stroke::new(1.0_f32, accent));
                                        }
                                        if ui.add_sized([166.0, 28.0], btn).clicked() {
                                            if let Some(line) = inp.lyrics.lines.get(vis.from_line) {
                                                out.actions.push(UiAction::SeekMs(line.time_ms));
                                            }
                                        }
                                        if vi % 2 == 1 {
                                            ui.end_row();
                                        }
                                    }
                                });
                        }

                        ui.add_space(12.0);
                        ui.label(RichText::new("策展色板快选").size(12.0).color(fg_dim));
                        ui.add_space(5.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            for &p_idx in &[0usize, 1, 2, 4, 10, 18] {
                                if let Some(pal) = CURATED_PALETTES.get(p_idx) {
                                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                                    let is_sel = inp.palette.id == pal.id;
                                    if is_sel {
                                        ui.painter().circle_stroke(r.center(), 16.0, Stroke::new(2.0_f32, accent));
                                    }
                                    ui.painter().circle_filled(r.center(), 12.5, c32(pal_rgb(pal.primary), 255));
                                    ui.painter().circle_filled(r.center() + Vec2::new(4.5, 4.5), 4.5, c32(pal_rgb(pal.accent), 255));
                                    if resp.on_hover_text(pal.name).clicked() {
                                        out.actions.push(UiAction::PreviewPalette(p_idx));
                                    }
                                }
                            }
                        });

                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            let fbs = [
                                ("喜欢", FeedbackKind::Like),
                                ("不喜欢", FeedbackKind::Dislike),
                                ("太闪", FeedbackKind::TooFlashy),
                                ("太素", FeedbackKind::TooPlain),
                            ];
                            for (lbl, kind) in fbs {
                                if ui.add_sized([80.0, 32.0], egui::Button::new(RichText::new(lbl).size(13.0))).clicked() {
                                    out.actions.push(UiAction::Feedback(kind));
                                }
                            }
                        });
                    });
            });
        out.glass_rect0_px = to_phys_rect(area_resp.response.rect, ppp);
        out.glass_radius0_px = 20.0 * ppp;
    }

    // -------------------------------------------------------------------------
    // 3.5 Liquid Glass 浮层 B：☰ 播放队列与本地曲库抽屉
    // -------------------------------------------------------------------------
    if inp.show_library && !inp.show_ai_popover {
        let dw = 368.0;
        let dh = (h - 72.0).max(280.0);
        let area_resp = egui::Area::new(Id::new("library_drawer"))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new((w - dw - 16.0).max(12.0), 54.0))
            .show(ctx, |ui| {
                Frame::NONE
                    .fill(glass_tint)
                    .stroke(Stroke::new(1.0_f32, glass_border))
                    .corner_radius(CornerRadius::same(20))
                    .inner_margin(Margin::same(16))
                    .show(ui, |ui| {
                        ui.set_width(dw - 32.0);
                        ui.set_height(dh - 32.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("待播队列 · {}", inp.queue.tracks.len())).size(16.0).strong().color(fg_main));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add_sized([58.0, 30.0], egui::Button::new(RichText::new("导出").size(12.5))).clicked() {
                                    out.actions.push(UiAction::ExportM3u8);
                                }
                                if ui.add_sized([68.0, 30.0], egui::Button::new(RichText::new("+目录").size(12.5))).clicked() {
                                    out.actions.push(UiAction::OpenFolder);
                                }
                                if ui.add_sized([68.0, 30.0], egui::Button::new(RichText::new("+文件").size(12.5))).clicked() {
                                    out.actions.push(UiAction::OpenFiles);
                                }
                            });
                        });
                        ui.add_space(10.0);
                        if inp.queue.tracks.is_empty() {
                            ui.add_space(28.0);
                            ui.label(RichText::new("当前队列为空。\n直接拖入音频文件、文件夹或 .cue，\n或点击上方 +文件 / +目录 添加音乐。").size(13.5).color(fg_dim));
                        } else {
                            let cur_idx = inp.queue.current_track_index();
                            ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                                for (ti, tr) in inp.queue.tracks.iter().enumerate() {
                                    let is_cur = cur_idx == Some(ti);
                                    let (r, resp) = ui.allocate_exact_size(Vec2::new(dw - 40.0, 48.0), Sense::click());
                                    if is_cur || resp.hovered() {
                                        ui.painter().rect_filled(r, CornerRadius::same(11), if is_cur { accent_soft } else { pill_hover });
                                    }
                                    if is_cur {
                                        ui.painter().rect_filled(
                                            Rect::from_min_size(Pos2::new(r.left() + 4.0, r.top() + 12.0), Vec2::new(3.5, 24.0)),
                                            CornerRadius::same(2),
                                            accent,
                                        );
                                    }
                                    ui.painter().text(Pos2::new(r.left() + 16.0, r.top() + 7.0), egui::Align2::LEFT_TOP, &tr.title, FontId::proportional(14.0), fg_main);
                                    ui.painter().text(Pos2::new(r.left() + 16.0, r.top() + 27.0), egui::Align2::LEFT_TOP, &tr.artist, FontId::proportional(12.0), fg_dim);
                                    ui.painter().text(Pos2::new(r.right() - 10.0, r.center().y), egui::Align2::RIGHT_CENTER, fmt_ms(tr.duration_ms), FontId::proportional(12.0), fg_dim);
                                    if resp.clicked() {
                                        out.actions.push(UiAction::PlayTrackIndex(ti));
                                    }
                                }
                            });
                        }
                    });
            });
        out.glass_rect0_px = to_phys_rect(area_resp.response.rect, ppp);
        out.glass_radius0_px = 20.0 * ppp;
    }

    // -------------------------------------------------------------------------
    // 3.6 Liquid Glass 浮层 C：⚙ 设置与视图形态抽屉
    // -------------------------------------------------------------------------
    if inp.show_settings && !inp.show_library && !inp.show_ai_popover {
        let dw = 368.0;
        let area_resp = egui::Area::new(Id::new("settings_drawer"))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new((w - dw - 16.0).max(12.0), 54.0))
            .show(ctx, |ui| {
                Frame::NONE
                    .fill(glass_tint)
                    .stroke(Stroke::new(1.0_f32, glass_border))
                    .corner_radius(CornerRadius::same(20))
                    .inner_margin(Margin::same(18))
                    .show(ui, |ui| {
                        ui.set_width(dw - 36.0);
                        ui.label(RichText::new("视图与音频设置").size(16.0).strong().color(fg_main));
                        ui.add_space(10.0);

                        ui.horizontal(|ui| {
                            let mw = (dw - 36.0 - 16.0) / 3.0;
                            if ui.add_sized([mw, 36.0], egui::Button::new(RichText::new("纯净模式").size(13.0).color(fg_main))).clicked() {
                                out.actions.push(UiAction::TogglePureMode);
                            }
                            if ui.add_sized([mw, 36.0], egui::Button::new(RichText::new("迷你条").size(13.0).color(fg_main))).clicked() {
                                out.actions.push(UiAction::ToggleMiniBar);
                            }
                            if ui.add_sized([mw, 36.0], egui::Button::new(RichText::new("桌面歌词").size(13.0).color(fg_main))).clicked() {
                                out.actions.push(UiAction::ToggleDesktopLyrics);
                            }
                        });
                        ui.add_space(10.0);

                        let av_off = inp.config.av_offset_for(inp.device_name);
                        let rows: [(&str, String, UiAction); 10] = [
                            ("导演引擎", format!("{:?}", inp.config.director_mode), UiAction::CycleDirectorMode),
                            ("歌词隐私", format!("{:?}", inp.config.privacy_mode), UiAction::CyclePrivacyMode),
                            ("画布极性", inp.config.user_surface_pref.clone(), UiAction::ToggleSurfacePref),
                            ("渲染档位", inp.quality_tier.label().to_string(), UiAction::CycleQualityLock),
                            ("WASAPI 输出", format!("{:?}", inp.config.wasapi_mode), UiAction::CycleWasapiMode),
                            ("ReplayGain", format!("{:?}", inp.config.replaygain_mode), UiAction::CycleReplayGain),
                            ("减少动效", if inp.config.reduce_motion_override.unwrap_or(false) { "开启".into() } else { "跟随系统".into() }, UiAction::ToggleReduceMotion),
                            ("歌词偏移", format!("{:+} ms", inp.config.lyric_offset_ms), UiAction::AdjustLyricOffset(50)),
                            ("蓝牙音画延迟", format!("{:+} ms", av_off), UiAction::AdjustAvOffset(-20)),
                            ("今日 AI 额度", format!("{}/{} · 检查更新", inp.ledger.today_tracks, inp.config.daily_track_budget), UiAction::CheckUpdates),
                        ];
                        for (k, v, act) in rows {
                            let (r, resp) = ui.allocate_exact_size(Vec2::new(dw - 36.0, 38.0), Sense::click());
                            if resp.hovered() {
                                ui.painter().rect_filled(r, CornerRadius::same(10), pill_hover);
                            }
                            ui.painter().text(Pos2::new(r.left() + 10.0, r.center().y), egui::Align2::LEFT_CENTER, k, FontId::proportional(13.5), fg_main);
                            ui.painter().text(Pos2::new(r.right() - 10.0, r.center().y), egui::Align2::RIGHT_CENTER, v, FontId::proportional(13.0), accent);
                            if resp.clicked() {
                                out.actions.push(act);
                            }
                        }
                    });
            });
        out.glass_rect0_px = to_phys_rect(area_resp.response.rect, ppp);
        out.glass_radius0_px = 20.0 * ppp;
    }

    // 3.7 F3 遥测 HUD
    if inp.show_hud {
        egui::Area::new(Id::new("f3_hud"))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new(18.0, 56.0))
            .show(ctx, |ui| {
                Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(10, 14, 20, 205))
                    .stroke(Stroke::new(1.0_f32, glass_border))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "F3 HUD · {:.0} FPS · {:.2}ms GPU · Priv {:.1}MB / WS {:.1}MB · {} · Underrun {} · Flicker {}",
                                inp.fps_ema, inp.submit_ms, inp.mem_private_mb, inp.mem_ws_mb,
                                inp.quality_tier.label(), inp.underruns, inp.flicker_blocks
                            ))
                            .size(12.5)
                            .color(Color32::from_rgb(156, 232, 198)),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Palette: {} | Layout: {} | DPI: {:.0}% | Today {} req · KV Cache {:.0}% ({}/{} tok)",
                                inp.palette.id,
                                inp.scene.theme.stage_layout.as_str(),
                                ppp * 100.0,
                                inp.ledger.today_tracks,
                                inp.ledger.cache_hit_ratio() * 100.0,
                                inp.ledger.total_cached_tokens,
                                inp.ledger.total_prompt_tokens,
                            ))
                            .size(12.0)
                            .color(Color32::from_rgb(186, 214, 242)),
                        );
                    });
            });
    }

    out
}

fn count_elements(elems: &[CanvasElement]) -> usize {
    elems
        .iter()
        .map(|e| match e {
            CanvasElement::Group { children, .. } => 1 + count_elements(children),
            _ => 1,
        })
        .sum()
}

fn draw_round_fab(ui: &mut Ui, center: Pos2, base_r: f32, paused: bool, is_light: bool) -> bool {
    let rect = Rect::from_center_size(center, Vec2::splat(base_r * 2.2));
    let resp = ui
        .interact(rect, Id::new(("play_fab", center.x as i32)), Sense::click())
        .on_hover_text(if paused { "播放 (Space)" } else { "暂停 (Space)" });
    let r = if resp.hovered() { base_r + 2.0 } else { base_r };
    let fill = if is_light { Color32::from_rgb(24, 26, 32) } else { Color32::WHITE };
    let icon_col = if is_light { Color32::WHITE } else { Color32::from_rgb(16, 18, 24) };
    ui.painter().circle_filled(center + Vec2::new(0.0, 5.0), r + 3.0, Color32::from_rgba_unmultiplied(0, 0, 0, 75));
    ui.painter().circle_filled(center, r, fill);
    if paused {
        // 矢量播放三角（视觉重心略右移）
        let s = r * 0.42;
        let pts = vec![
            Pos2::new(center.x - s * 0.65, center.y - s),
            Pos2::new(center.x - s * 0.65, center.y + s),
            Pos2::new(center.x + s * 1.10, center.y),
        ];
        ui.painter().add(egui::Shape::convex_polygon(pts, icon_col, Stroke::NONE));
    } else {
        // 矢量暂停双竖条
        let bw = r * 0.22;
        let bh = r * 0.72;
        let gap = r * 0.16;
        ui.painter().rect_filled(Rect::from_center_size(Pos2::new(center.x - gap - bw * 0.5, center.y), Vec2::new(bw, bh)), CornerRadius::same(2), icon_col);
        ui.painter().rect_filled(Rect::from_center_size(Pos2::new(center.x + gap + bw * 0.5, center.y), Vec2::new(bw, bh)), CornerRadius::same(2), icon_col);
    }
    resp.clicked()
}

#[derive(Clone, Copy)]
enum VecIcon {
    Prev,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Sequential,
    Folder,
    VolumeHigh,
    VolumeMuted,
    Sparkles,
    Queue,
    Gear,
    Minimize,
    Maximize,
    Close,
    Expand,
}

#[allow(clippy::too_many_arguments)]
fn draw_vec_icon_btn(
    ui: &mut Ui,
    center: Pos2,
    r: f32,
    icon: VecIcon,
    color: Color32,
    hover_bg: Color32,
    active: bool,
    tooltip: &str,
) -> bool {
    let rect = Rect::from_center_size(center, Vec2::splat(r * 2.0));
    let resp = ui
        .interact(rect, Id::new((tooltip, center.x as i32)), Sense::click())
        .on_hover_text(tooltip);
    if resp.hovered() || active {
        ui.painter().circle_filled(center, r, hover_bg);
    }
    paint_vec_icon(ui.painter(), center, r * 0.44, icon, color);
    resp.clicked()
}

/// 几何矢量图标绘制（零 Emoji 字体缺失风险，任意 DPI 锐利如 Apple Music）。
fn paint_vec_icon(p: &egui::Painter, c: Pos2, s: f32, icon: VecIcon, col: Color32) {
    let sw = (s * 0.22).clamp(1.5, 2.4);
    let st = Stroke::new(sw, col);
    match icon {
        VecIcon::Prev => {
            let bx = c.x - s * 0.72;
            p.rect_filled(Rect::from_center_size(Pos2::new(bx, c.y), Vec2::new(sw * 1.15, s * 1.55)), CornerRadius::same(1), col);
            p.add(egui::Shape::convex_polygon(
                vec![Pos2::new(bx + sw * 0.9, c.y), Pos2::new(c.x + s * 0.78, c.y - s * 0.78), Pos2::new(c.x + s * 0.78, c.y + s * 0.78)],
                col,
                Stroke::NONE,
            ));
        }
        VecIcon::Next => {
            let bx = c.x + s * 0.72;
            p.rect_filled(Rect::from_center_size(Pos2::new(bx, c.y), Vec2::new(sw * 1.15, s * 1.55)), CornerRadius::same(1), col);
            p.add(egui::Shape::convex_polygon(
                vec![Pos2::new(bx - sw * 0.9, c.y), Pos2::new(c.x - s * 0.78, c.y - s * 0.78), Pos2::new(c.x - s * 0.78, c.y + s * 0.78)],
                col,
                Stroke::NONE,
            ));
        }
        VecIcon::Shuffle => {
            p.line_segment([Pos2::new(c.x - s * 0.85, c.y + s * 0.50), Pos2::new(c.x + s * 0.80, c.y - s * 0.50)], st);
            p.line_segment([Pos2::new(c.x - s * 0.85, c.y - s * 0.50), Pos2::new(c.x + s * 0.80, c.y + s * 0.50)], st);
            p.line_segment([Pos2::new(c.x + s * 0.42, c.y - s * 0.76), Pos2::new(c.x + s * 0.85, c.y - s * 0.50)], st);
            p.line_segment([Pos2::new(c.x + s * 0.42, c.y + s * 0.76), Pos2::new(c.x + s * 0.85, c.y + s * 0.50)], st);
        }
        VecIcon::Repeat | VecIcon::RepeatOne => {
            let rr = Rect::from_center_size(c, Vec2::new(s * 1.65, s * 1.05));
            p.rect_stroke(rr, CornerRadius::same((s * 0.45) as u8), st, StrokeKind::Middle);
            // 小箭头提示循环方向
            p.line_segment([Pos2::new(rr.right() - s * 0.25, rr.top() - s * 0.25), Pos2::new(rr.right() + s * 0.05, rr.top())], st);
            if matches!(icon, VecIcon::RepeatOne) {
                p.text(c, egui::Align2::CENTER_CENTER, "1", FontId::proportional(s * 0.95), col);
            }
        }
        VecIcon::Sequential => {
            p.line_segment([Pos2::new(c.x - s * 0.85, c.y), Pos2::new(c.x + s * 0.80, c.y)], st);
            p.line_segment([Pos2::new(c.x + s * 0.35, c.y - s * 0.48), Pos2::new(c.x + s * 0.85, c.y)], st);
            p.line_segment([Pos2::new(c.x + s * 0.35, c.y + s * 0.48), Pos2::new(c.x + s * 0.85, c.y)], st);
        }
        VecIcon::Folder => {
            let body = Rect::from_min_max(Pos2::new(c.x - s * 0.85, c.y - s * 0.40), Pos2::new(c.x + s * 0.85, c.y + s * 0.68));
            p.rect_stroke(body, CornerRadius::same(2), st, StrokeKind::Middle);
            let tab = Rect::from_min_max(Pos2::new(c.x - s * 0.85, c.y - s * 0.72), Pos2::new(c.x - s * 0.12, c.y - s * 0.38));
            p.rect_filled(tab, CornerRadius::same(1), col);
        }
        VecIcon::VolumeHigh | VecIcon::VolumeMuted => {
            p.rect_filled(
                Rect::from_min_max(Pos2::new(c.x - s * 0.80, c.y - s * 0.30), Pos2::new(c.x - s * 0.30, c.y + s * 0.30)),
                CornerRadius::same(1),
                col,
            );
            let cone = vec![
                Pos2::new(c.x - s * 0.38, c.y),
                Pos2::new(c.x + s * 0.14, c.y - s * 0.74),
                Pos2::new(c.x + s * 0.14, c.y + s * 0.74),
            ];
            p.add(egui::Shape::convex_polygon(cone, col, Stroke::NONE));
            if matches!(icon, VecIcon::VolumeHigh) {
                p.line_segment([Pos2::new(c.x + s * 0.42, c.y - s * 0.38), Pos2::new(c.x + s * 0.56, c.y)], st);
                p.line_segment([Pos2::new(c.x + s * 0.56, c.y), Pos2::new(c.x + s * 0.42, c.y + s * 0.38)], st);
                p.line_segment([Pos2::new(c.x + s * 0.72, c.y - s * 0.62), Pos2::new(c.x + s * 0.90, c.y)], st);
                p.line_segment([Pos2::new(c.x + s * 0.90, c.y), Pos2::new(c.x + s * 0.72, c.y + s * 0.62)], st);
            } else {
                p.line_segment([Pos2::new(c.x + s * 0.35, c.y - s * 0.36), Pos2::new(c.x + s * 0.88, c.y + s * 0.36)], st);
                p.line_segment([Pos2::new(c.x + s * 0.88, c.y - s * 0.36), Pos2::new(c.x + s * 0.35, c.y + s * 0.36)], st);
            }
        }
        VecIcon::Sparkles => {
            // 四角星芒（AI 创意图标）
            let pts = vec![
                Pos2::new(c.x, c.y - s * 0.95),
                Pos2::new(c.x + s * 0.28, c.y - s * 0.28),
                Pos2::new(c.x + s * 0.95, c.y),
                Pos2::new(c.x + s * 0.28, c.y + s * 0.28),
                Pos2::new(c.x, c.y + s * 0.95),
                Pos2::new(c.x - s * 0.28, c.y + s * 0.28),
                Pos2::new(c.x - s * 0.95, c.y),
                Pos2::new(c.x - s * 0.28, c.y - s * 0.28),
            ];
            p.add(egui::Shape::closed_line(pts, Stroke::new(sw * 0.9, col)));
            p.circle_filled(c, s * 0.24, col);
        }
        VecIcon::Queue => {
            for dy in [-0.55, 0.0, 0.55] {
                p.line_segment([Pos2::new(c.x - s * 0.80, c.y + s * dy), Pos2::new(c.x + s * 0.80, c.y + s * dy)], st);
            }
        }
        VecIcon::Gear => {
            p.circle_stroke(c, s * 0.58, st);
            p.circle_filled(c, s * 0.22, col);
            for k in 0..6 {
                let a = k as f32 * std::f32::consts::TAU / 6.0;
                p.line_segment(
                    [c + Vec2::new(a.cos() * s * 0.58, a.sin() * s * 0.58), c + Vec2::new(a.cos() * s * 0.92, a.sin() * s * 0.92)],
                    st,
                );
            }
        }
        VecIcon::Minimize => {
            p.line_segment([Pos2::new(c.x - s * 0.78, c.y), Pos2::new(c.x + s * 0.78, c.y)], st);
        }
        VecIcon::Maximize => {
            let rr = Rect::from_center_size(c, Vec2::splat(s * 1.35));
            p.rect_stroke(rr, CornerRadius::same(2), st, StrokeKind::Middle);
        }
        VecIcon::Close => {
            p.line_segment([Pos2::new(c.x - s * 0.68, c.y - s * 0.68), Pos2::new(c.x + s * 0.68, c.y + s * 0.68)], st);
            p.line_segment([Pos2::new(c.x + s * 0.68, c.y - s * 0.68), Pos2::new(c.x - s * 0.68, c.y + s * 0.68)], st);
        }
        VecIcon::Expand => {
            p.line_segment([Pos2::new(c.x - s * 0.68, c.y + s * 0.68), Pos2::new(c.x + s * 0.68, c.y - s * 0.68)], st);
            p.line_segment([Pos2::new(c.x + s * 0.15, c.y - s * 0.68), Pos2::new(c.x + s * 0.68, c.y - s * 0.68)], st);
            p.line_segment([Pos2::new(c.x + s * 0.68, c.y - s * 0.15), Pos2::new(c.x + s * 0.68, c.y - s * 0.68)], st);
        }
    }
}

/// 生成 320x320 高质感黑胶唱片纹理（无嵌入封面时的优雅兜底）。
fn generate_vinyl_color_image(size: usize, pal: &CuratedPalette) -> ColorImage {
    let mut pixels = vec![0u8; size * size * 4];
    let p_rgb = pal_rgb(pal.primary);
    let s_rgb = pal_rgb(pal.secondary);
    let a_rgb = pal_rgb(pal.accent);
    let is_light = pal.surface == SurfaceMode::Light;
    let sz_f = size as f32;
    let cx = sz_f * 0.5;
    let cy = sz_f * 0.5;
    let disc_r = sz_f * 0.415;
    let label_r = sz_f * 0.145;
    let hole_r = sz_f * 0.025;

    for py in 0..size {
        let fy = py as f32 / sz_f;
        let ry = py as f32 + 0.5 - cy;
        for px in 0..size {
            let fx = px as f32 / sz_f;
            let rx = px as f32 + 0.5 - cx;
            let rad = rx.hypot(ry);
            let diag = (fx * 0.6 + fy * 0.8).clamp(0.0, 1.0);
            let mut col = if is_light {
                [
                    236.0 * (1.0 - diag * 0.10) + p_rgb[0] as f32 * 0.08,
                    233.0 * (1.0 - diag * 0.10) + p_rgb[1] as f32 * 0.08,
                    227.0 * (1.0 - diag * 0.10) + p_rgb[2] as f32 * 0.08,
                ]
            } else {
                [
                    16.0 + p_rgb[0] as f32 * (0.28 - 0.10 * diag) + s_rgb[0] as f32 * (0.12 * diag),
                    18.0 + p_rgb[1] as f32 * (0.28 - 0.10 * diag) + s_rgb[1] as f32 * (0.12 * diag),
                    24.0 + p_rgb[2] as f32 * (0.28 - 0.10 * diag) + s_rgb[2] as f32 * (0.12 * diag),
                ]
            };

            if rad <= disc_r + 1.0 {
                let d_aa = (disc_r + 1.0 - rad).clamp(0.0, 1.0);
                let ang = ry.atan2(rx + 1e-6);
                let sheen = (2.0 * (ang - 0.72)).cos().max(0.0).powf(5.0) * 0.24
                    + (2.0 * (ang + 0.85)).cos().max(0.0).powf(8.0) * 0.12;
                let groove = ((rad * 1.45).sin() * 0.5 + 0.5) * 0.06;
                let v_col = if rad <= hole_r {
                    [col[0] * 0.75, col[1] * 0.75, col[2] * 0.75]
                } else if rad <= label_r {
                    let g = (ang.cos() * 0.5 + 0.5).clamp(0.0, 1.0);
                    [
                        p_rgb[0] as f32 * (0.45 + 0.35 * g) + a_rgb[0] as f32 * (0.45 - 0.25 * g),
                        p_rgb[1] as f32 * (0.45 + 0.35 * g) + a_rgb[1] as f32 * (0.45 - 0.25 * g),
                        p_rgb[2] as f32 * (0.45 + 0.35 * g) + a_rgb[2] as f32 * (0.45 - 0.25 * g),
                    ]
                } else {
                    let base = 15.0 + (groove + sheen) * 165.0;
                    [base + a_rgb[0] as f32 * sheen * 0.30, base + a_rgb[1] as f32 * sheen * 0.24, base + 4.0 + p_rgb[2] as f32 * sheen * 0.24]
                };
                for c in 0..3 {
                    col[c] = col[c] * (1.0 - d_aa) + v_col[c].clamp(0.0, 255.0) * d_aa;
                }
            }
            let idx = (py * size + px) * 4;
            pixels[idx] = col[0].round().clamp(0.0, 255.0) as u8;
            pixels[idx + 1] = col[1].round().clamp(0.0, 255.0) as u8;
            pixels[idx + 2] = col[2].round().clamp(0.0, 255.0) as u8;
            pixels[idx + 3] = 255;
        }
    }
    ColorImage::from_rgba_unmultiplied([size, size], &pixels)
}
