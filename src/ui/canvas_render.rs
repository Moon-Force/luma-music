//! 电影级程序化光影与开放式可组合视觉舞台渲染器（Makoto Shinkai / Apple Music / TeamLab 画廊美学）：
//! - 彻底摒弃廉价单色扁平简笔画与粗硬描边，所有原语均通过硬件顶点着色三角网格（`egui::Mesh`）
//!   实现真实的**光学羽化衰减、多景深视差、f/1.4 散景亮环、水墨远山雾气消融、体积光柱、
//!   丝绸光带、渐变尾迹雨丝与 3D 翻滚渐变花瓣**；
//! - 即使 LLM 输出任意自定义 SVG `Path` / `Circle` / `Line`，也会自动套用半透明大气渐变与柔光羽化，
//!   杜绝任何死白刺眼大块或贴纸轮廓感。

use egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use luma_core::{
    linear_to_srgb_u8, parse_svg_path, CanvasElement, CompiledExpr, CuratedPalette, SignalSnapshot,
    SurfaceMode, SvgSubpath,
};
use std::collections::HashMap;
use std::f32::consts::{PI, TAU};

/// 预编译缓存：避免每帧重复解析 SVG Path、重复耳切三角剖分或重编绑定表达式（0 分配热路径）。
#[derive(Default)]
pub struct CanvasRenderCache {
    svg_cache: HashMap<String, Vec<SvgSubpath>>,
    tri_cache: HashMap<String, Vec<Vec<u32>>>,
    expr_cache: HashMap<String, Option<CompiledExpr>>,
}

impl CanvasRenderCache {
    fn get_svg(&mut self, d: &str) -> &[SvgSubpath] {
        if !self.svg_cache.contains_key(d) {
            if self.svg_cache.len() > 256 {
                self.svg_cache.clear();
                self.tri_cache.clear();
            }
            let subs = parse_svg_path(d);
            let tris: Vec<Vec<u32>> = subs
                .iter()
                .map(|sp| {
                    let pts: Vec<Pos2> = sp.points.iter().map(|p| Pos2::new(p[0], p[1])).collect();
                    ear_clip_indices(&pts)
                })
                .collect();
            self.svg_cache.insert(d.to_string(), subs);
            self.tri_cache.insert(d.to_string(), tris);
        }
        self.svg_cache.get(d).map(|v| v.as_slice()).unwrap_or(&[])
    }

    fn get_tris(&self, d: &str, subpath_idx: usize) -> Option<&[u32]> {
        self.tri_cache
            .get(d)
            .and_then(|v| v.get(subpath_idx))
            .map(|t| t.as_slice())
    }

    fn eval_expr(
        &mut self,
        expr: &Option<String>,
        sig: &SignalSnapshot,
        time: f32,
        default: f32,
    ) -> f32 {
        let Some(s) = expr else {
            return default;
        };
        if !self.expr_cache.contains_key(s) {
            if self.expr_cache.len() > 256 {
                self.expr_cache.clear();
            }
            self.expr_cache
                .insert(s.clone(), CompiledExpr::compile(s).ok());
        }
        self.expr_cache
            .get(s)
            .and_then(|opt| opt.as_ref())
            .map(|c| c.eval(sig, time, 0.016, default, -2000.0, 2000.0))
            .unwrap_or(default)
    }
}

#[derive(Clone, Copy)]
struct Transform2D {
    origin: [f32; 2],
    offset: [f32; 2],
    scale: f32,
    rotate: f32,
    alpha: f32,
}

impl Transform2D {
    fn identity(alpha: f32) -> Self {
        Self {
            origin: [500.0, 500.0],
            offset: [0.0, 0.0],
            scale: 1.0,
            rotate: 0.0,
            alpha,
        }
    }

    fn map_pt(&self, x: f32, y: f32, rect: Rect) -> Pos2 {
        let lx = (x - self.origin[0]) * self.scale;
        let ly = (y - self.origin[1]) * self.scale;
        let (s, c) = self.rotate.sin_cos();
        let rx = lx * c - ly * s + self.origin[0] + self.offset[0];
        let ry = lx * s + ly * c + self.origin[1] + self.offset[1];
        Pos2::new(
            rect.left() + (rx / 1000.0) * rect.width(),
            rect.top() + (ry / 1000.0) * rect.height(),
        )
    }
}

/// 将一套可组合 `CanvasElement` 实时绘制到 `egui::Painter`（位于流光背景之上、前景歌词与控件之下）。
#[allow(clippy::too_many_arguments)]
pub fn paint_composable_elements(
    painter: &Painter,
    rect: Rect,
    elements: &[CanvasElement],
    palette: &CuratedPalette,
    sig: &SignalSnapshot,
    time: f32,
    master_alpha: f32,
    cache: &mut CanvasRenderCache,
) {
    if elements.is_empty() || master_alpha <= 0.01 {
        return;
    }
    let root = Transform2D::identity(master_alpha.clamp(0.0, 1.0));
    paint_list(painter, rect, elements, palette, sig, time, root, cache);
}

#[allow(clippy::too_many_arguments)]
fn paint_list(
    painter: &Painter,
    rect: Rect,
    elements: &[CanvasElement],
    palette: &CuratedPalette,
    sig: &SignalSnapshot,
    time: f32,
    parent: Transform2D,
    cache: &mut CanvasRenderCache,
) {
    let unit = rect.width().min(rect.height()) / 1000.0;
    let is_light = palette.surface == SurfaceMode::Light;

    for el in elements {
        match el {
            CanvasElement::Atmosphere {
                effect,
                color,
                secondary_color,
                density,
                speed,
                wind,
                opacity,
                area,
            } => {
                let c1 = resolve_color(color, palette, is_light);
                let c2 = secondary_color
                    .as_deref()
                    .map(|c| resolve_color(c, palette, is_light))
                    .unwrap_or_else(|| resolve_color("accent", palette, is_light));
                let eff_a = (opacity * parent.alpha).clamp(0.0, 0.95);
                paint_atmosphere(
                    painter,
                    rect,
                    effect,
                    c1,
                    c2,
                    *density,
                    *speed,
                    *wind,
                    eff_a,
                    area,
                    is_light,
                    sig,
                    time,
                );
            }
            CanvasElement::HtmlScene { .. } => {
                // `HtmlScene` 由 WebView2 沙盒舞台原生执行 HTML/CSS/SVG/Canvas2D，egui 兜底路径安全忽略。
            }
            CanvasElement::Glow {
                x,
                y,
                r,
                color,
                opacity,
                dx,
                dy,
                scale,
            } => {
                let edx = cache.eval_expr(dx, sig, time, 0.0);
                let edy = cache.eval_expr(dy, sig, time, 0.0);
                let esc = cache.eval_expr(scale, sig, time, 1.0).clamp(0.2, 2.8);
                let pos = parent.map_pt(x + edx, y + edy, rect);
                let rad = (r * esc * parent.scale * unit).max(12.0);
                let rgb = resolve_color(color, palette, is_light);
                let a = (opacity * parent.alpha * if is_light { 0.34 } else { 0.48 }).clamp(0.0, 0.44);
                paint_smooth_radial_glow(painter, pos, rad, rgb, a);
            }
            CanvasElement::Circle {
                x,
                y,
                r,
                ry,
                fill,
                stroke,
                stroke_w,
                glow,
                opacity,
                dx,
                dy,
                scale,
            } => {
                let edx = cache.eval_expr(dx, sig, time, 0.0);
                let edy = cache.eval_expr(dy, sig, time, 0.0);
                let esc = cache.eval_expr(scale, sig, time, 1.0).clamp(0.15, 3.0);
                let pos = parent.map_pt(x + edx, y + edy, rect);
                let rx = (r * esc * parent.scale * unit).max(2.0);
                let ry_px = (ry.unwrap_or(*r) * esc * parent.scale * unit).max(2.0);
                let a = (opacity * parent.alpha).clamp(0.0, 0.85);

                // 自动美学护栏：大半径圆形一律转为电影柔光球/散景光冕，绝不出现刺眼死白大圆盘！
                if let Some(fc) = fill {
                    let rgb = resolve_color(fc, palette, is_light);
                    if (rx - ry_px).abs() < 2.0 {
                        if *r > 85.0 {
                            paint_smooth_radial_glow(painter, pos, rx * 1.35, rgb, a * 0.32);
                            paint_bokeh_orb(painter, pos, rx, rgb, a * 0.28, is_light);
                        } else {
                            if *glow {
                                paint_smooth_radial_glow(painter, pos, rx * 2.1, rgb, a * 0.30);
                            }
                            paint_bokeh_orb(painter, pos, rx, rgb, a * 0.52, is_light);
                        }
                    } else {
                        paint_soft_ellipse_ripple(painter, pos, rx, ry_px, rgb, a * 0.45);
                    }
                }
                if let Some(sc) = stroke {
                    let rgb = resolve_color(sc, palette, is_light);
                    if (rx - ry_px).abs() < 2.0 {
                        paint_soft_ring_mesh(
                            painter,
                            pos,
                            rx,
                            rx,
                            (stroke_w * unit * 1.1).clamp(1.0, 3.2),
                            rgb,
                            a * 0.48,
                        );
                    } else {
                        paint_soft_ellipse_ripple(painter, pos, rx, ry_px, rgb, a * 0.52);
                    }
                }
            }
            CanvasElement::Line {
                x1,
                y1,
                x2,
                y2,
                stroke,
                stroke_w,
                glow,
                opacity,
                dx,
                dy,
            } => {
                let edx = cache.eval_expr(dx, sig, time, 0.0);
                let edy = cache.eval_expr(dy, sig, time, 0.0);
                let p1 = parent.map_pt(x1 + edx, y1 + edy, rect);
                let p2 = parent.map_pt(x2 + edx, y2 + edy, rect);
                let rgb = resolve_color(stroke, palette, is_light);
                let a = (opacity * parent.alpha * 0.65).clamp(0.0, 0.72);
                let sw = (stroke_w * unit * 1.2).clamp(1.0, 6.0);
                // 渐变尖锐柔光束（两端自然淡出至 0，绝无生硬等宽木棍！）
                if *glow {
                    paint_tapered_beam(painter, p1, p2, sw * 3.0, rgb, 0.0, a * 0.22, 0.0);
                }
                paint_tapered_beam(painter, p1, p2, sw, rgb, 0.0, a, 0.0);
            }
            CanvasElement::Path {
                d,
                fill,
                stroke,
                stroke_w,
                glow,
                opacity,
                dx,
                dy,
                scale,
                rotate,
            } => {
                let edx = cache.eval_expr(dx, sig, time, 0.0);
                let edy = cache.eval_expr(dy, sig, time, 0.0);
                let esc = cache.eval_expr(scale, sig, time, 1.0).clamp(0.15, 3.0);
                let erot = cache.eval_expr(rotate, sig, time, 0.0);
                let a = (opacity * parent.alpha).clamp(0.0, 0.85);
                let sw = (stroke_w * unit * 0.95).clamp(0.8, 2.2);

                let subpaths = cache.get_svg(d).to_vec();
                if subpaths.is_empty() {
                    continue;
                }
                let (mut sx, mut sy, mut cnt) = (0.0f32, 0.0f32, 0usize);
                for sp in &subpaths {
                    for p in &sp.points {
                        sx += p[0];
                        sy += p[1];
                        cnt += 1;
                    }
                }
                let center = if cnt > 0 {
                    [sx / cnt as f32, sy / cnt as f32]
                } else {
                    [500.0, 500.0]
                };
                let (rs, rc) = erot.sin_cos();

                for (si, sp) in subpaths.iter().enumerate() {
                    let screen_pts: Vec<Pos2> = sp
                        .points
                        .iter()
                        .map(|p| {
                            let lx = (p[0] - center[0]) * esc;
                            let ly = (p[1] - center[1]) * esc;
                            let tx = lx * rc - ly * rs + center[0] + edx;
                            let ty = lx * rs + ly * rc + center[1] + edy;
                            parent.map_pt(tx, ty, rect)
                        })
                        .collect();
                    if screen_pts.len() < 2 {
                        continue;
                    }
                    // 自动雾化美学护栏：所有自定义 Path 一律采用半透明顶亮底淡大气渐变（封顶 30% 透明度），
                    // 彻底杜绝廉价不透明贴纸块或死白几何块！
                    if let Some(fc) = fill {
                        if screen_pts.len() >= 3 {
                            let rgb = resolve_color(fc, palette, is_light);
                            let cap_a = (a * if is_light { 0.24 } else { 0.30 }).clamp(0.0, 0.32);
                            if let Some(ti) = cache.get_tris(d, si).filter(|t| !t.is_empty()) {
                                fill_vertical_gradient_polygon(painter, &screen_pts, ti, rgb, cap_a, cap_a * 0.14);
                            }
                        }
                    }
                    if let Some(sc) = stroke {
                        let rgb = resolve_color(sc, palette, is_light);
                        let edge_a = (a * 0.42).clamp(0.0, 0.45);
                        if *glow {
                            let s1 = Stroke::new(sw * 2.8, rgba(rgb, edge_a * 0.18));
                            if sp.closed {
                                painter.add(Shape::closed_line(screen_pts.clone(), s1));
                            } else {
                                painter.add(Shape::line(screen_pts.clone(), s1));
                            }
                        }
                        let st = Stroke::new(sw, rgba(rgb, edge_a));
                        if sp.closed {
                            painter.add(Shape::closed_line(screen_pts, st));
                        } else {
                            painter.add(Shape::line(screen_pts, st));
                        }
                    }
                }
            }
            CanvasElement::Emitter {
                shape,
                shape_path,
                motion,
                count,
                size,
                speed,
                wind,
                color,
                opacity,
                glow,
                area,
            } => {
                paint_emitter(
                    painter,
                    rect,
                    shape,
                    shape_path.as_deref(),
                    motion,
                    *count,
                    *size * unit * 1.1,
                    *speed,
                    *wind,
                    resolve_color(color, palette, is_light),
                    (opacity * parent.alpha).clamp(0.0, 0.92),
                    *glow,
                    area,
                    is_light,
                    sig,
                    time,
                    cache,
                );
            }
            CanvasElement::Group {
                cx,
                cy,
                dx,
                dy,
                scale,
                rotate,
                opacity,
                children,
            } => {
                let edx = cache.eval_expr(dx, sig, time, 0.0);
                let edy = cache.eval_expr(dy, sig, time, 0.0);
                let esc = cache.eval_expr(scale, sig, time, 1.0).clamp(0.15, 3.0);
                let erot = cache.eval_expr(rotate, sig, time, 0.0);
                let child_tf = Transform2D {
                    origin: [*cx, *cy],
                    offset: [parent.offset[0] + edx, parent.offset[1] + edy],
                    scale: parent.scale * esc,
                    rotate: parent.rotate + erot,
                    alpha: (parent.alpha * opacity).clamp(0.0, 1.0),
                };
                paint_list(painter, rect, children, palette, sig, time, child_tf, cache);
            }
        }
    }
}

// =============================================================================
// 14 种电影级程序化大气视觉引擎（Makoto Shinkai / TeamLab / Apple Music 水准）
// =============================================================================

#[allow(clippy::too_many_arguments)]
fn paint_atmosphere(
    painter: &Painter,
    rect: Rect,
    effect: &str,
    c1: [u8; 3],
    c2: [u8; 3],
    density: f32,
    speed: f32,
    wind: f32,
    alpha: f32,
    area: &str,
    is_light: bool,
    sig: &SignalSnapshot,
    time: f32,
) {
    let dens = density.clamp(0.25, 1.5);
    let spd = speed.clamp(0.15, 2.5);
    let unit = rect.width().min(rect.height()) / 1000.0;
    let beat = sig.beat_env;
    let energy = sig.energy;

    match effect {
        // 1. 新海诚式多景深视差细雨 + 柔雾水面涟漪（渐变尾迹，零硬白棍）
        "rain_parallax" => {
            // 底部淡淡冷雾层
            paint_horizon_fog(painter, rect, c2, alpha * if is_light { 0.14 } else { 0.18 }, 0.68, 1.0);
            let n = (115.0 * dens) as u32;
            let slant = if wind.abs() < 0.02 { -0.18 } else { wind * 0.45 };
            for i in 0..n {
                let h1 = hash_u32(i.wrapping_mul(2654435761) ^ 0xA17);
                let h2 = hash_u32(i.wrapping_mul(2246822519) ^ 0xB29);
                let h3 = hash_u32(i.wrapping_mul(3266489917) ^ 0xC31);
                // 3 层景深：远景细淡、中景清透、近景长柔光
                let depth = 0.25 + h3 * h3 * 0.95;
                let fall_spd = (0.38 + depth * 0.52) * spd;
                let cyc = (h2 + time * fall_spd).rem_euclid(1.0);
                let nx = (h1 + slant * cyc * 0.55).rem_euclid(1.0);
                let ny = -0.05 + cyc * 1.12;
                let px = rect.left() + nx * rect.width();
                let py = rect.top() + ny * rect.height();
                let len = (24.0 + depth * 72.0) * unit;
                let w_px = (0.75 + depth * 1.35) * unit.max(0.75);
                let fade = smoothstep(0.0, 0.10, cyc) * (1.0 - smoothstep(0.84, 1.0, cyc));
                let a = alpha * fade * (0.14 + depth * 0.36) * if is_light { 0.85 } else { 1.0 };
                let tail = Pos2::new(px - slant * len * 0.42, py - len);
                let head = Pos2::new(px, py);
                let col = mix_rgb(c1, c2, h1 * 0.35);
                paint_tapered_beam(painter, tail, head, w_px, col, 0.0, a * 0.55, a);
            }
            // 下方柔光水涟漪（仅 10 处疏朗散布，羽化边缘）
            let nr = (10.0 * dens).max(5.0) as u32;
            for i in 0..nr {
                let h1 = hash_u32(i.wrapping_mul(1597334677) ^ 0xD41);
                let h2 = hash_u32(i.wrapping_mul(3812015801) ^ 0xE53);
                let cyc = (h2 + time * 0.28 * spd).rem_euclid(1.0);
                let rx = (14.0 + cyc * 72.0) * unit;
                let ry = rx * 0.26;
                let px = rect.left() + (0.08 + h1 * 0.84) * rect.width();
                let py = rect.top() + (0.74 + hash_u32(i ^ 0x77) * 0.22) * rect.height();
                let fa = alpha * smoothstep(0.0, 0.12, cyc) * (1.0 - cyc).powf(1.4) * 0.42;
                paint_soft_ellipse_ripple(painter, Pos2::new(px, py), rx, ry, c2, fa);
            }
        }

        // 2. 电影 f/1.4 浅景深散景光斑（光学亮边圆环 + 柔焦内透，瞬间电影大片感！）
        "city_bokeh" => {
            let n = (28.0 * dens).clamp(10.0, 48.0) as u32;
            let (xmin, xmax, ymin, ymax) = area_bounds(area);
            for i in 0..n {
                let h1 = hash_u32(i.wrapping_mul(2654435761) ^ 0x111);
                let h2 = hash_u32(i.wrapping_mul(2246822519) ^ 0x222);
                let h3 = hash_u32(i.wrapping_mul(3266489917) ^ 0x333);
                let h4 = hash_u32(i.wrapping_mul(668265263) ^ 0x444);
                let nx = (h1 + time * 0.012 * spd * (h3 - 0.5) + wind * 0.015 * time).rem_euclid(1.0);
                let ny = (h2 + (time * 0.28 * spd + h1 * TAU).sin() * 0.025).clamp(0.02, 0.98);
                let px = rect.left() + (xmin + nx * (xmax - xmin)) * rect.width();
                let py = rect.top() + (ymin + ny * (ymax - ymin)) * rect.height();
                let rad = (14.0 + h3 * h3 * 54.0) * unit * (1.0 + beat * 0.08);
                let pulse = 0.65 + 0.35 * (time * (0.9 + h4 * 1.4) + h1 * 17.0).sin();
                let col = mix_rgb(c1, c2, h4);
                let a = alpha * pulse * (0.14 + (1.0 - h3) * 0.22) * if is_light { 0.72 } else { 1.0 };
                paint_bokeh_orb(painter, Pos2::new(px, py), rad, col, a, is_light);
            }
        }

        // 3. 三层水墨 / 宋代天青雾隐远山（96段平滑笔触 + 指数雾气渐变消融，千里江山画卷！）
        "mist_mountains" => {
            for layer in 0..3 {
                let lf = layer as f32;
                let base_y = 0.56 + lf * 0.13;
                let amp = (0.105 - lf * 0.022) * rect.height();
                let freq = 1.65 + lf * 0.95;
                let phase = lf * 2.3 + time * 0.022 * spd * (lf + 1.0);
                let mut ridge_col = mix_rgb(c1, c2, lf * 0.42);
                if is_light {
                    // 浅色宣纸上调为温润沉静的宋代淡墨天青，告别刺眼粉蓝
                    let ink_celadon = mix_rgb([74, 98, 108], [108, 128, 134], lf * 0.35);
                    ridge_col = mix_rgb(ridge_col, ink_celadon, 0.58);
                }
                let top_a = alpha * (0.13 + lf * 0.09) * if is_light { 0.82 } else { 0.78 };
                paint_mist_ridge(
                    painter,
                    rect,
                    base_y,
                    amp,
                    freq,
                    phase,
                    ridge_col,
                    top_a,
                    top_a * 0.03,
                );
            }
            let fog_col = if is_light { mix_rgb(c2, [224, 234, 232], 0.65) } else { c2 };
            paint_horizon_fog(painter, rect, fog_col, alpha * 0.20, 0.72, 1.0);
        }

        // 4. 多缕流动半透明丝绸光带 / 袅袅炊烟 / 柔波极光（两端及上下边缘全羽化）
        "silk_waves" => {
            let strands = (5.0 * dens).clamp(3.0, 7.0) as usize;
            let base_y_center = match area {
                "top" => 0.30,
                "bottom" => 0.76,
                _ => 0.56,
            };
            for s in 0..strands {
                let sf = s as f32;
                let col = mix_rgb(c1, c2, sf / strands.max(1) as f32);
                let y_off = base_y_center + (sf - strands as f32 * 0.5) * 0.048;
                let amp = (18.0 + sf * 7.0 + energy * 18.0) * unit;
                let half_thick = (16.0 + (sf % 3.0) * 10.0) * unit;
                let phase = time * (0.45 + sf * 0.12) * spd + sf * 1.35;
                let a = alpha * (0.12 + 0.06 * (1.0 - sf / strands as f32)) * if is_light { 0.78 } else { 1.0 };
                paint_feathered_ribbon(painter, rect, y_off, amp, half_thick, 2.2 + sf * 0.45, phase, col, a);
            }
        }

        // 5. 斜射体积耶稣光束（新海诚式天光斜洒，顶点柔和退让右上角顶栏，绝不冲淡顶栏按钮！）
        "light_shafts" => {
            let origin = Pos2::new(rect.left() + rect.width() * 0.96, rect.top() - rect.height() * 0.14);
            paint_smooth_radial_glow(
                painter,
                Pos2::new(rect.left() + rect.width() * 0.94, rect.top() + rect.height() * 0.02),
                rect.height() * 0.44,
                c1,
                alpha * if is_light { 0.16 } else { 0.22 },
            );
            let rays = (6.0 * dens).clamp(4.0, 8.0) as usize;
            for i in 0..rays {
                let fi = i as f32;
                let sway = (time * (0.20 + fi * 0.05) * spd + fi * 1.7).sin() * 0.04;
                let ang = 2.12 + (fi / rays as f32) * 0.56 + sway;
                let spread = 0.042 + hash_u32(i as u32 ^ 0x91) * 0.048;
                let len = rect.width().hypot(rect.height()) * (0.70 + hash_u32(i as u32 ^ 0x52) * 0.26);
                let col = mix_rgb(c1, c2, (fi / rays as f32) * 0.45);
                let a = alpha * (0.052 + 0.032 * (time * 0.5 + fi).sin().abs()) * (1.0 + energy * 0.20);
                paint_volumetric_shaft(painter, origin, ang, spread, len, col, a);
            }
        }

        // 6. 炽热熔金余烬火焰（底部热浪渐变 + 发光火星拖尾 + 暖焦散景，零卡通三角火苗！）
        "ember_fire" => {
            // 底部熔金热晕
            paint_smooth_radial_glow(
                painter,
                Pos2::new(rect.left() + rect.width() * 0.65, rect.bottom() + rect.height() * 0.05),
                rect.height() * 0.58 * (1.0 + beat * 0.14),
                c1,
                alpha * 0.34,
            );
            paint_horizon_fog(painter, rect, c2, alpha * 0.24, 0.72, 1.0);
            let n = (75.0 * dens).clamp(28.0, 120.0) as u32;
            let (xmin, xmax, _, _) = area_bounds(area);
            for i in 0..n {
                let h1 = hash_u32(i.wrapping_mul(2654435761) ^ 0xF01);
                let h2 = hash_u32(i.wrapping_mul(2246822519) ^ 0xF02);
                let h3 = hash_u32(i.wrapping_mul(3266489917) ^ 0xF03);
                let cyc = (h2 + time * (0.14 + h3 * 0.16) * spd).rem_euclid(1.0);
                let sway = (time * (1.4 + h3 * 1.2) + h1 * TAU).sin() * 0.045 * cyc;
                let nx = (h1 + wind * cyc * 0.30 + sway).rem_euclid(1.0);
                let ny = 1.04 - cyc * 0.92;
                let px = rect.left() + (xmin + nx * (xmax - xmin)) * rect.width();
                let py = rect.top() + ny * rect.height();
                let fade = smoothstep(0.0, 0.12, cyc) * (1.0 - smoothstep(0.68, 1.0, cyc));
                let r = (2.5 + h3 * h3 * 12.0) * unit * (1.0 + beat * 0.16);
                let col = mix_rgb([255, 232, 165], mix_rgb(c1, c2, cyc), cyc.min(0.85));
                let a = alpha * fade * (0.35 + h3 * 0.55);
                // 柔和余烬光晕 + 炽白核心 + 细微上升热尾迹
                paint_smooth_radial_glow(painter, Pos2::new(px, py), r * 3.4, col, a * 0.42);
                let tail = Pos2::new(px - sway * 24.0, py + r * 3.2);
                paint_tapered_beam(painter, tail, Pos2::new(px, py), r * 0.65, col, 0.0, a * 0.55, a * 0.9);
            }
        }

        // 7. 柔焦光学散景爱心（电影浪漫光斑，柔和渐变发光体，绝无粗硬塑料描边！）
        "bokeh_hearts" => {
            paint_smooth_radial_glow(
                painter,
                Pos2::new(rect.left() + rect.width() * 0.68, rect.top() + rect.height() * 0.44),
                rect.height() * 0.46 * (1.0 + beat * 0.15),
                c1,
                alpha * 0.24,
            );
            let n = (26.0 * dens).clamp(12.0, 42.0) as u32;
            let (xmin, xmax, ymin, ymax) = area_bounds(area);
            for i in 0..n {
                let h1 = hash_u32(i.wrapping_mul(2654435761) ^ 0x551);
                let h2 = hash_u32(i.wrapping_mul(2246822519) ^ 0x552);
                let h3 = hash_u32(i.wrapping_mul(3266489917) ^ 0x553);
                let cyc = (h2 + time * (0.055 + h3 * 0.05) * spd).rem_euclid(1.0);
                let sway = (time * (0.7 + h3 * 0.6) + h1 * TAU).sin() * 0.032;
                let nx = (h1 + sway + wind * cyc * 0.2).rem_euclid(1.0);
                let ny = 1.0 - cyc;
                let px = rect.left() + (xmin + nx * (xmax - xmin)) * rect.width();
                let py = rect.top() + (ymin + ny * (ymax - ymin)) * rect.height();
                let fade = smoothstep(0.0, 0.16, cyc) * (1.0 - smoothstep(0.76, 1.0, cyc));
                let sz = (12.0 + h3 * h3 * 30.0) * unit * (1.0 + beat * 0.10);
                let col = mix_rgb(c1, c2, h1 * 0.45);
                let a = alpha * fade * (0.20 + h3 * 0.34);
                paint_soft_bokeh_heart(painter, Pos2::new(px, py), sz, sway * 4.5, col, a);
            }
            // 伴生柔焦金色圆散景增强高级镜头感
            for i in 0..14u32 {
                let h1 = hash_u32(i.wrapping_mul(1597334677) ^ 0x661);
                let h2 = hash_u32(i.wrapping_mul(3812015801) ^ 0x662);
                let h3 = hash_u32(i ^ 0x663);
                let px = rect.left() + h1 * rect.width();
                let py = rect.top() + ((h2 - time * 0.025 * spd).rem_euclid(1.0)) * rect.height();
                paint_bokeh_orb(painter, Pos2::new(px, py), (14.0 + h3 * 34.0) * unit, c2, alpha * 0.16, is_light);
            }
        }

        // 8. 3D 翻滚双色渐变花瓣（花心→瓣尖自然着色 + 前景虚化景深，适配小黄花/樱花/玫瑰）
        "petals_3d" => {
            let n = (44.0 * dens).clamp(18.0, 72.0) as u32;
            let (xmin, xmax, _, _) = area_bounds(area);
            for i in 0..n {
                let h1 = hash_u32(i.wrapping_mul(2654435761) ^ 0x771);
                let h2 = hash_u32(i.wrapping_mul(2246822519) ^ 0x772);
                let h3 = hash_u32(i.wrapping_mul(3266489917) ^ 0x773);
                let h4 = hash_u32(i.wrapping_mul(668265263) ^ 0x774);
                let depth = 0.4 + h3 * 0.9;
                let cyc = (h2 + time * (0.08 + depth * 0.07) * spd).rem_euclid(1.0);
                let flutter = (time * (1.2 + h4 * 1.1) + h1 * TAU).sin();
                let w_dir = if wind.abs() < 0.02 { -0.28 } else { wind };
                let nx = (h1 + w_dir * cyc * 0.65 + flutter * 0.035).rem_euclid(1.0);
                let ny = -0.05 + cyc * 1.10;
                let px = rect.left() + (xmin + nx * (xmax - xmin)) * rect.width();
                let py = rect.top() + ny * rect.height();
                let fade = smoothstep(0.0, 0.10, cyc) * (1.0 - smoothstep(0.84, 1.0, cyc));
                let rot = time * (0.55 + h4 * 0.8) + h1 * TAU;
                let tumble = 0.35 + 0.65 * (time * (1.8 + h3 * 1.2) + h2 * 13.0).cos().abs();
                let sz = (9.0 + depth * depth * 15.0) * unit;
                let a = alpha * fade * (0.35 + (1.0 - (depth - 0.85).abs()) * 0.42);
                let tip = mix_rgb(c1, [255, 252, 244], 0.35 * h4);
                paint_shaded_petal(painter, Pos2::new(px, py), sz, tumble, rot, c2, tip, a);
            }
        }

        // 9. 多景深柔焦冬夜飘雪（大前景虚化雪团 + 中景柔和雪粒，零硬星号！）
        "snow_bokeh" => {
            let n = (62.0 * dens).clamp(24.0, 96.0) as u32;
            for i in 0..n {
                let h1 = hash_u32(i.wrapping_mul(2654435761) ^ 0x881);
                let h2 = hash_u32(i.wrapping_mul(2246822519) ^ 0x882);
                let h3 = hash_u32(i.wrapping_mul(3266489917) ^ 0x883);
                let depth = 0.3 + h3 * h3 * 1.1;
                let cyc = (h2 + time * (0.055 + depth * 0.06) * spd).rem_euclid(1.0);
                let sway = (time * (0.8 + h1) + h3 * TAU).sin() * 0.028;
                let nx = (h1 + wind * cyc * 0.35 + sway).rem_euclid(1.0);
                let ny = -0.05 + cyc * 1.10;
                let px = rect.left() + nx * rect.width();
                let py = rect.top() + ny * rect.height();
                let fade = smoothstep(0.0, 0.08, cyc) * (1.0 - smoothstep(0.86, 1.0, cyc));
                let r = (3.0 + depth * depth * 15.0) * unit;
                let a = alpha * fade * (0.20 + (1.0 - h3 * 0.45) * 0.48);
                let col = mix_rgb(c1, [248, 252, 255], 0.55);
                paint_smooth_radial_glow(painter, Pos2::new(px, py), r * 1.8, col, a * 0.55);
                paint_smooth_radial_glow(painter, Pos2::new(px, py), r * 0.72, col, a * 0.90);
            }
        }

        // 10. 随风旋舞半透明渐变落叶 / 垂柳叶
        "leaves_drift" => {
            let n = (34.0 * dens).clamp(14.0, 56.0) as u32;
            for i in 0..n {
                let h1 = hash_u32(i.wrapping_mul(2654435761) ^ 0x991);
                let h2 = hash_u32(i.wrapping_mul(2246822519) ^ 0x992);
                let h3 = hash_u32(i.wrapping_mul(3266489917) ^ 0x993);
                let cyc = (h2 + time * (0.075 + h3 * 0.06) * spd).rem_euclid(1.0);
                let w_dir = if wind.abs() < 0.02 { -0.45 } else { wind };
                let nx = (h1 + w_dir * cyc * 0.8 + (time * 1.1 + h1 * 9.0).sin() * 0.04).rem_euclid(1.0);
                let ny = -0.05 + cyc * 1.10;
                let px = rect.left() + nx * rect.width();
                let py = rect.top() + ny * rect.height();
                let fade = smoothstep(0.0, 0.12, cyc) * (1.0 - smoothstep(0.84, 1.0, cyc));
                let rot = time * (0.65 + h3 * 0.9) + h1 * TAU;
                let tumble = 0.30 + 0.70 * (time * 1.6 + h2 * 10.0).cos().abs();
                let sz = (12.0 + h3 * 16.0) * unit;
                let a = alpha * fade * (0.34 + h3 * 0.34);
                paint_shaded_leaf(painter, Pos2::new(px, py), sz, tumble, rot, c1, c2, a);
            }
        }

        // 11. 渐变长尾流星雨 + 十字变焦光学星芒（针状渐变光束，深空质感！）
        "meteor_shower" => {
            // 璀璨细碎背景星尘 + 针状光学主星
            let ns = (46.0 * dens).clamp(18.0, 72.0) as u32;
            for i in 0..ns {
                let h1 = hash_u32(i.wrapping_mul(2654435761) ^ 0x311);
                let h2 = hash_u32(i.wrapping_mul(2246822519) ^ 0x312);
                let h3 = hash_u32(i.wrapping_mul(3266489917) ^ 0x313);
                let px = rect.left() + h1 * rect.width();
                let py = rect.top() + (0.04 + h2 * 0.72) * rect.height();
                let tw = 0.35 + 0.65 * (time * (1.2 + h3 * 2.4) + h1 * 23.0).sin().abs();
                let col = mix_rgb(c1, c2, h3);
                let a = alpha * tw * (0.35 + h3 * 0.55);
                if h3 > 0.76 {
                    // 光学针状十字星芒（含 1 颗最亮主星）
                    let ray_len = (16.0 + (h3 - 0.76) * 145.0) * unit * (1.0 + beat * 0.18);
                    paint_anamorphic_star(painter, Pos2::new(px, py), ray_len, col, a);
                } else {
                    paint_smooth_radial_glow(painter, Pos2::new(px, py), (2.5 + h3 * 5.0) * unit, col, a * 0.85);
                }
            }
            // 4 颗渐变长尾斜划流星（丝滑归零尾迹）
            for m in 0..4u32 {
                let h1 = hash_u32(m.wrapping_mul(1597334677) ^ 0x411);
                let cyc = (time * (0.20 + h1 * 0.12) * spd + m as f32 * 0.27).rem_euclid(1.0);
                if cyc > 0.62 {
                    continue;
                }
                let p = cyc / 0.62;
                let fade = smoothstep(0.0, 0.14, p) * (1.0 - smoothstep(0.68, 1.0, p));
                let sx = rect.left() + (0.35 + h1 * 0.62) * rect.width();
                let sy = rect.top() + (0.04 + hash_u32(m ^ 0x42) * 0.28) * rect.height();
                let travel = rect.width() * 0.34;
                let head = Pos2::new(sx - p * travel, sy + p * travel * 0.48);
                let tail_len = travel * 0.42 * fade;
                let tail = Pos2::new(head.x + tail_len, head.y - tail_len * 0.48);
                let col = mix_rgb([255, 255, 255], c1, 0.4);
                paint_tapered_beam(painter, tail, head, 4.5 * unit, col, 0.0, alpha * fade * 0.24, alpha * fade * 0.55);
                paint_tapered_beam(painter, tail, head, 1.8 * unit, [255, 255, 255], 0.0, alpha * fade * 0.45, alpha * fade * 0.95);
                paint_smooth_radial_glow(painter, head, 12.0 * unit, col, alpha * fade * 0.72);
            }
        }

        // 12. 水面月光 / 灯影横向波光粼粼渐变反射带
        "water_shimmer" => {
            paint_horizon_fog(painter, rect, c1, alpha * 0.18, 0.72, 1.0);
            let n = (38.0 * dens).clamp(16.0, 60.0) as u32;
            for i in 0..n {
                let h1 = hash_u32(i.wrapping_mul(2654435761) ^ 0xA41);
                let h2 = hash_u32(i.wrapping_mul(2246822519) ^ 0xA42);
                let depth = h2; // 0=靠近水平线(短细), 1=靠近前景(宽长)
                let py = rect.top() + (0.72 + depth * 0.26) * rect.height();
                let drift = (time * (0.6 + h1 * 0.8) * spd + i as f32 * 2.1).sin() * 24.0 * unit;
                let px = rect.left() + (0.14 + h1 * 0.78) * rect.width() + drift;
                let half_w = (22.0 + depth * 86.0) * unit;
                let thick = (1.4 + depth * 3.8) * unit;
                let tw = 0.35 + 0.65 * (time * (1.8 + h1 * 2.0) + i as f32 * 5.0).sin().abs();
                let col = mix_rgb(c1, c2, h1);
                let a = alpha * tw * (0.14 + depth * 0.22);
                paint_tapered_beam(
                    painter,
                    Pos2::new(px - half_w, py),
                    Pos2::new(px + half_w, py),
                    thick,
                    col,
                    0.0,
                    a,
                    0.0,
                );
            }
        }

        // 13. 大气柔光天体明月 / 落日（多层光冕 + 柔和天际，绝不死白刺眼）
        "celestial_orb" => {
            let cx = rect.left() + rect.width() * 0.76;
            let cy = rect.top() + rect.height() * 0.25 + (time * 0.4 * spd).sin() * 6.0 * unit;
            let c = Pos2::new(cx, cy);
            let r = (64.0 * dens.clamp(0.7, 1.3)) * unit * (1.0 + beat * 0.04);
            paint_smooth_radial_glow(painter, c, r * 4.2, c2, alpha * if is_light { 0.18 } else { 0.26 });
            paint_smooth_radial_glow(painter, c, r * 2.3, c1, alpha * if is_light { 0.28 } else { 0.38 });
            // 柔和天体本体（核心暖白向边缘平滑过渡为 c1，绝无硬黑/硬白边缘）
            paint_celestial_disc(painter, c, r, mix_rgb([255, 252, 242], c1, 0.25), c1, alpha * 0.78);
        }

        // 14. 温暖漂浮孔明灯 / 成都街角暖光灯晕（极度治愈的电影夜色氛围）
        "lantern_glow" => {
            let n = (18.0 * dens).clamp(8.0, 30.0) as u32;
            let (xmin, xmax, _, _) = area_bounds(area);
            for i in 0..n {
                let h1 = hash_u32(i.wrapping_mul(2654435761) ^ 0xB71);
                let h2 = hash_u32(i.wrapping_mul(2246822519) ^ 0xB72);
                let h3 = hash_u32(i.wrapping_mul(3266489917) ^ 0xB73);
                let cyc = (h2 + time * (0.032 + h3 * 0.035) * spd).rem_euclid(1.0);
                let sway = (time * (0.55 + h3 * 0.4) + h1 * TAU).sin() * 0.025;
                let nx = (h1 + sway + wind * cyc * 0.25).rem_euclid(1.0);
                let ny = 1.02 - cyc * 0.94;
                let px = rect.left() + (xmin + nx * (xmax - xmin)) * rect.width();
                let py = rect.top() + ny * rect.height();
                let fade = smoothstep(0.0, 0.16, cyc) * (1.0 - smoothstep(0.76, 1.0, cyc));
                let r = (10.0 + h3 * h3 * 24.0) * unit;
                let flicker = 0.82 + 0.18 * (time * (2.6 + h1 * 2.0) + i as f32 * 7.0).sin();
                let a = alpha * fade * flicker * (0.28 + h3 * 0.36);
                let warm_core = [255, 238, 196];
                let halo_col = mix_rgb(c1, c2, h1 * 0.4);
                paint_smooth_radial_glow(painter, Pos2::new(px, py), r * 3.4, halo_col, a * 0.42);
                paint_smooth_radial_glow(painter, Pos2::new(px, py), r * 1.15, warm_core, a * 0.78);
            }
        }

        _ => {
            // 未知名称优雅回退为电影散景
            paint_atmosphere(
                painter, rect, "city_bokeh", c1, c2, density, speed, wind, alpha, area, is_light, sig, time,
            );
        }
    }
}

// =============================================================================
// 美化后的兼容 Emitter（所有形状全面升级为光学渐变 Mesh，彻底告别卡通描边）
// =============================================================================

#[allow(clippy::too_many_arguments)]
fn paint_emitter(
    painter: &Painter,
    rect: Rect,
    shape: &str,
    shape_path: Option<&str>,
    motion: &str,
    count: u32,
    size_px: f32,
    speed: f32,
    wind: f32,
    rgb: [u8; 3],
    alpha: f32,
    glow: bool,
    area: &str,
    is_light: bool,
    sig: &SignalSnapshot,
    time: f32,
    cache: &mut CanvasRenderCache,
) {
    let custom_subpaths = shape_path.map(|d| {
        let subs = cache.get_svg(d).to_vec();
        let tris: Vec<Vec<u32>> = (0..subs.len())
            .map(|idx| cache.get_tris(d, idx).unwrap_or(&[]).to_vec())
            .collect();
        (subs, tris)
    });
    let (x_min, x_max, y_min, y_max) = area_bounds(area);

    for i in 0..count {
        let h1 = hash_u32(i.wrapping_mul(2654435761) ^ 0x51A7);
        let h2 = hash_u32(i.wrapping_mul(2246822519) ^ 0x9E37);
        let h3 = hash_u32(i.wrapping_mul(3266489917) ^ 0xC2B2);
        let h4 = hash_u32(i.wrapping_mul(668265263) ^ 0x1656);

        let depth = 0.45 + h3 * 0.90;
        let p_size = (size_px * depth * (1.0 + sig.beat_env * 0.12)).max(3.0);
        let p_alpha = alpha * (0.34 + h4 * 0.56);
        let spd = speed * (0.65 + h3 * 0.7);

        let (nx, ny, rot, life_fade) = match motion {
            "fall" => {
                let cyc = (h2 + time * 0.16 * spd).rem_euclid(1.0);
                let sway = (time * (0.9 + h4) + h1 * TAU).sin() * 0.025 * (1.0 - wind.abs().min(0.8));
                let x = (h1 + wind * cyc * 0.45 + sway).rem_euclid(1.0);
                let fade = smoothstep(0.0, 0.08, cyc) * (1.0 - smoothstep(0.86, 1.0, cyc));
                (x, cyc, time * (0.55 + h4) + h1 * TAU, fade)
            }
            "rise" => {
                let cyc = (h2 + time * 0.11 * spd).rem_euclid(1.0);
                let y = 1.0 - cyc;
                let sway = (time * (1.1 + h3 * 0.8) + h1 * TAU).sin() * 0.030;
                let x = (h1 + wind * cyc * 0.35 + sway).rem_euclid(1.0);
                let fade = smoothstep(0.0, 0.14, cyc) * (1.0 - smoothstep(0.78, 1.0, cyc));
                (x, y, sway * 6.0, fade)
            }
            "swirl" => {
                let ang = h1 * TAU + time * 0.32 * spd;
                let rad = 0.12 + h2 * 0.38 + (time * 0.7 + h3 * TAU).sin() * 0.04;
                let x = 0.56 + ang.cos() * rad;
                let y = 0.50 + ang.sin() * rad * 0.76;
                (x.clamp(0.02, 0.98), y.clamp(0.04, 0.96), ang + PI * 0.5, 1.0)
            }
            "orbit" => {
                let ang = h1 * TAU + time * 0.38 * spd;
                let rad = 0.16 + h2 * 0.30;
                let x = 0.58 + ang.cos() * rad;
                let y = 0.48 + ang.sin() * rad * 0.62;
                (x, y, ang, 1.0)
            }
            "ripple" => {
                let cyc = (h2 + time * 0.32 * spd).rem_euclid(1.0);
                let fade = smoothstep(0.0, 0.10, cyc) * (1.0 - cyc).powf(1.3);
                (h1, h4, cyc, fade)
            }
            _ => {
                let x = (h1 + (time * 0.035 * spd * (h3 - 0.5) + wind * 0.04 * time)).rem_euclid(1.0);
                let y = (h2 + (time * 0.40 + h1 * TAU).sin() * 0.035).clamp(0.02, 0.98);
                let tw = 0.50 + 0.50 * (time * (1.8 + h4 * 2.2) + h1 * 19.0).sin();
                (x, y, time * 0.32 + h1 * TAU, tw)
            }
        };

        let px = rect.left() + (x_min + nx * (x_max - x_min)) * rect.width();
        let py = rect.top() + (y_min + ny * (y_max - y_min)) * rect.height();
        let pos = Pos2::new(px, py);
        let fa = (p_alpha * life_fade).clamp(0.0, 0.85);
        if fa <= 0.02 {
            continue;
        }

        if let Some((subs, tris)) = custom_subpaths.as_ref().filter(|(s, _)| !s.is_empty()) {
            let sc = p_size / 18.0;
            let (rs, rc) = rot.sin_cos();
            if glow {
                paint_smooth_radial_glow(painter, pos, p_size * 0.95, rgb, fa * 0.24);
            }
            for (si, sp) in subs.iter().enumerate() {
                let pts: Vec<Pos2> = sp
                    .points
                    .iter()
                    .map(|p| {
                        let lx = p[0] * sc;
                        let ly = p[1] * sc;
                        Pos2::new(px + lx * rc - ly * rs, py + lx * rs + ly * rc)
                    })
                    .collect();
                if pts.len() >= 3 && sp.closed {
                    if let Some(ti) = tris.get(si).filter(|t| !t.is_empty()) {
                        fill_vertical_gradient_polygon(painter, &pts, ti, rgb, fa * 0.55, fa * 0.14);
                    }
                } else if pts.len() >= 2 {
                    painter.add(Shape::line(pts, Stroke::new(1.1_f32, rgba(rgb, fa * 0.55))));
                }
            }
            continue;
        }

        match shape {
            "streak" => {
                let len = p_size * 2.1;
                let slant = wind * len * 0.45;
                let tail = Pos2::new(px - slant * 0.5, py - len * 0.65);
                let head = Pos2::new(px + slant * 0.5, py + len * 0.35);
                paint_tapered_beam(painter, tail, head, (1.0 + depth * 0.9).min(2.2), rgb, 0.0, fa * 0.42, fa * 0.78);
            }
            "ring" => {
                let exp_scale = if motion == "ripple" { 0.25 + rot * 1.9 } else { 1.0 };
                let rx = p_size * exp_scale;
                let ry = if motion == "ripple" { rx * 0.28 } else { rx };
                paint_soft_ellipse_ripple(painter, pos, rx, ry, rgb, fa * 0.52);
            }
            "heart" => {
                paint_soft_bokeh_heart(painter, pos, p_size * 0.68, rot * 0.25, rgb, fa * 0.58);
            }
            "snowflake" => {
                let r = p_size * 0.45;
                paint_smooth_radial_glow(painter, pos, r * 1.9, rgb, fa * 0.42);
                paint_smooth_radial_glow(painter, pos, r * 0.75, [252, 254, 255], fa * 0.82);
            }
            "petal" => {
                let tumble = 0.38 + 0.62 * (time * 2.0 + h1 * 11.0).cos().abs();
                paint_shaded_petal(painter, pos, p_size * 0.58, tumble, rot, mix_rgb(rgb, [255, 240, 220], 0.4), rgb, fa * 0.75);
            }
            "star" => {
                paint_anamorphic_star(painter, pos, p_size * 0.85, rgb, fa * 0.85);
            }
            "butterfly" => {
                let flap = 0.35 + 0.65 * (time * 6.5 + h1 * 14.0).sin().abs();
                let sz = p_size * 0.55;
                paint_smooth_radial_glow(painter, pos, sz * 1.8, rgb, fa * 0.24);
                paint_shaded_petal(painter, pos + Vec2::new(-sz * 0.35 * flap, -sz * 0.1), sz * 0.8, flap, -0.55, [255, 255, 255], rgb, fa * 0.68);
                paint_shaded_petal(painter, pos + Vec2::new(sz * 0.35 * flap, -sz * 0.1), sz * 0.8, flap, 0.55, [255, 255, 255], rgb, fa * 0.68);
            }
            _ => {
                paint_bokeh_orb(painter, pos, p_size * 0.45, rgb, fa * 0.42, is_light);
            }
        }
    }
}

// =============================================================================
// 电影级硬件顶点渐变网格工具库（全部 0 硬描边、全光学平滑羽化）
// =============================================================================

/// 硬件顶点插值平滑径向光晕（3 圈高斯近似衰减，零同心圆条带）。
fn paint_smooth_radial_glow(painter: &Painter, center: Pos2, radius: f32, rgb: [u8; 3], peak_alpha: f32) {
    if radius <= 1.0 || peak_alpha <= 0.004 {
        return;
    }
    const SEG: usize = 32;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, rgba(rgb, peak_alpha));
    let r1 = radius * 0.36;
    let r2 = radius * 0.70;
    let c1 = rgba(rgb, peak_alpha * 0.46);
    let c2 = rgba(rgb, peak_alpha * 0.12);
    let c3 = rgba(rgb, 0.0);
    for (r, col) in [(r1, c1), (r2, c2), (radius, c3)] {
        for i in 0..SEG {
            let th = (i as f32 / SEG as f32) * TAU;
            mesh.colored_vertex(Pos2::new(center.x + th.cos() * r, center.y + th.sin() * r), col);
        }
    }
    for i in 0..SEG {
        let next = (i + 1) % SEG;
        let a0 = (1 + i) as u32;
        let a1 = (1 + next) as u32;
        let b0 = (1 + SEG + i) as u32;
        let b1 = (1 + SEG + next) as u32;
        let d0 = (1 + SEG * 2 + i) as u32;
        let d1 = (1 + SEG * 2 + next) as u32;
        mesh.add_triangle(0, a0, a1);
        mesh.add_triangle(a0, b0, b1);
        mesh.add_triangle(a0, b1, a1);
        mesh.add_triangle(b0, d0, d1);
        mesh.add_triangle(b0, d1, b1);
    }
    painter.add(Shape::mesh(mesh));
}

/// 电影 f/1.4 镜头散景光斑（柔光内部 + 微妙光学边缘亮环 + 最外层 0 羽化，绝无生硬边界！）。
fn paint_bokeh_orb(painter: &Painter, center: Pos2, radius: f32, rgb: [u8; 3], alpha: f32, is_light: bool) {
    if radius <= 1.5 || alpha <= 0.005 {
        return;
    }
    const SEG: usize = 28;
    let mut mesh = Mesh::default();
    let inner_a = alpha * if is_light { 0.45 } else { 0.52 };
    let rim_a = alpha * if is_light { 0.65 } else { 0.88 };
    let rim_col = mix_rgb(rgb, [255, 255, 255], 0.28);
    mesh.colored_vertex(center, rgba(rgb, inner_a * 0.72));
    for (frac, col) in [
        (0.76f32, rgba(rgb, inner_a)),
        (0.90f32, rgba(rim_col, rim_a)),
        (1.06f32, rgba(rgb, 0.0)),
    ] {
        let r = radius * frac;
        for i in 0..SEG {
            let th = (i as f32 / SEG as f32) * TAU;
            mesh.colored_vertex(Pos2::new(center.x + th.cos() * r, center.y + th.sin() * r), col);
        }
    }
    for i in 0..SEG {
        let next = (i + 1) % SEG;
        let a0 = (1 + i) as u32;
        let a1 = (1 + next) as u32;
        let b0 = (1 + SEG + i) as u32;
        let b1 = (1 + SEG + next) as u32;
        let d0 = (1 + SEG * 2 + i) as u32;
        let d1 = (1 + SEG * 2 + next) as u32;
        mesh.add_triangle(0, a0, a1);
        mesh.add_triangle(a0, b0, b1);
        mesh.add_triangle(a0, b1, a1);
        mesh.add_triangle(b0, d0, d1);
        mesh.add_triangle(b0, d1, b1);
    }
    painter.add(Shape::mesh(mesh));
}

/// 柔焦天体圆盘（核心暖白 → 边缘主题色 → 外圈羽化归零，零硬轮廓）。
fn paint_celestial_disc(painter: &Painter, center: Pos2, radius: f32, core: [u8; 3], rim: [u8; 3], alpha: f32) {
    const SEG: usize = 36;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, rgba(core, alpha));
    for (frac, col) in [
        (0.78f32, rgba(mix_rgb(core, rim, 0.45), alpha * 0.90)),
        (0.98f32, rgba(rim, alpha * 0.55)),
        (1.18f32, rgba(rim, 0.0)),
    ] {
        let r = radius * frac;
        for i in 0..SEG {
            let th = (i as f32 / SEG as f32) * TAU;
            mesh.colored_vertex(Pos2::new(center.x + th.cos() * r, center.y + th.sin() * r), col);
        }
    }
    for i in 0..SEG {
        let next = (i + 1) % SEG;
        let a0 = (1 + i) as u32;
        let a1 = (1 + next) as u32;
        let b0 = (1 + SEG + i) as u32;
        let b1 = (1 + SEG + next) as u32;
        let d0 = (1 + SEG * 2 + i) as u32;
        let d1 = (1 + SEG * 2 + next) as u32;
        mesh.add_triangle(0, a0, a1);
        mesh.add_triangle(a0, b0, b1);
        mesh.add_triangle(a0, b1, a1);
        mesh.add_triangle(b0, d0, d1);
        mesh.add_triangle(b0, d1, b1);
    }
    painter.add(Shape::mesh(mesh));
}

/// 羽化椭圆水波涟漪（内/外双向软羽化至 0，告别硬线条圆圈！）。
fn paint_soft_ellipse_ripple(painter: &Painter, center: Pos2, rx: f32, ry: f32, rgb: [u8; 3], alpha: f32) {
    paint_soft_ring_mesh(painter, center, rx, ry, (rx * 0.14).clamp(2.2, 8.0), rgb, alpha);
}

fn paint_soft_ring_mesh(painter: &Painter, center: Pos2, rx: f32, ry: f32, half_band: f32, rgb: [u8; 3], alpha: f32) {
    if rx <= 2.0 || ry <= 1.0 || alpha <= 0.005 {
        return;
    }
    const SEG: usize = 32;
    let mut mesh = Mesh::default();
    let scales = [
        ((rx - half_band).max(0.5), (ry - half_band * (ry / rx)).max(0.3), rgba(rgb, 0.0)),
        (rx, ry, rgba(rgb, alpha)),
        (rx + half_band, ry + half_band * (ry / rx), rgba(rgb, 0.0)),
    ];
    for (sx, sy, col) in scales {
        for i in 0..SEG {
            let th = (i as f32 / SEG as f32) * TAU;
            mesh.colored_vertex(Pos2::new(center.x + th.cos() * sx, center.y + th.sin() * sy), col);
        }
    }
    for i in 0..SEG {
        let next = (i + 1) % SEG;
        let a0 = i as u32;
        let a1 = next as u32;
        let b0 = (SEG + i) as u32;
        let b1 = (SEG + next) as u32;
        let c0 = (SEG * 2 + i) as u32;
        let c1 = (SEG * 2 + next) as u32;
        mesh.add_triangle(a0, b0, b1);
        mesh.add_triangle(a0, b1, a1);
        mesh.add_triangle(b0, c0, c1);
        mesh.add_triangle(b0, c1, b1);
    }
    painter.add(Shape::mesh(mesh));
}

/// 渐变尖锐光束 / 雨丝 / 流星尾迹（两端宽度与透明度均平滑渐变，绝无钝头硬直线！）。
#[allow(clippy::too_many_arguments)]
fn paint_tapered_beam(
    painter: &Painter,
    p0: Pos2,
    p1: Pos2,
    width: f32,
    rgb: [u8; 3],
    a0: f32,
    a_mid: f32,
    a1: f32,
) {
    let dir = p1 - p0;
    let len = dir.length();
    if len < 0.5 || (a0 <= 0.004 && a_mid <= 0.004 && a1 <= 0.004) {
        return;
    }
    let n = Vec2::new(-dir.y / len, dir.x / len) * (width * 0.5);
    let mid = Pos2::new((p0.x + p1.x) * 0.5, (p0.y + p1.y) * 0.5);
    let mut mesh = Mesh::default();
    let v0 = mesh.vertices.len() as u32;
    mesh.colored_vertex(p0, rgba(rgb, a0));
    mesh.colored_vertex(mid + n, rgba(rgb, a_mid * 0.35));
    mesh.colored_vertex(mid, rgba(rgb, a_mid));
    mesh.colored_vertex(mid - n, rgba(rgb, a_mid * 0.35));
    mesh.colored_vertex(p1 + n * 0.55, rgba(rgb, a1 * 0.25));
    mesh.colored_vertex(p1, rgba(rgb, a1));
    mesh.colored_vertex(p1 - n * 0.55, rgba(rgb, a1 * 0.25));
    // 尾部 -> 中段
    mesh.add_triangle(v0, v0 + 1, v0 + 2);
    mesh.add_triangle(v0, v0 + 2, v0 + 3);
    // 中段 -> 头部
    mesh.add_triangle(v0 + 1, v0 + 4, v0 + 5);
    mesh.add_triangle(v0 + 1, v0 + 5, v0 + 2);
    mesh.add_triangle(v0 + 2, v0 + 5, v0 + 6);
    mesh.add_triangle(v0 + 2, v0 + 6, v0 + 3);
    painter.add(Shape::mesh(mesh));
}

/// 光学变焦十字星芒（4 道针状渐变光束 + 柔光核心）。
fn paint_anamorphic_star(painter: &Painter, center: Pos2, ray_len: f32, rgb: [u8; 3], alpha: f32) {
    paint_smooth_radial_glow(painter, center, ray_len * 0.55, rgb, alpha * 0.42);
    let core = mix_rgb([255, 255, 255], rgb, 0.28);
    let hw = (ray_len * 0.08).clamp(1.2, 4.0);
    // 水平长光束（电影变焦镜头拉丝感）
    paint_tapered_beam(
        painter,
        Pos2::new(center.x - ray_len * 1.3, center.y),
        Pos2::new(center.x + ray_len * 1.3, center.y),
        hw,
        core,
        0.0,
        alpha * 0.92,
        0.0,
    );
    // 垂直光束
    paint_tapered_beam(
        painter,
        Pos2::new(center.x, center.y - ray_len * 0.95),
        Pos2::new(center.x, center.y + ray_len * 0.95),
        hw * 0.85,
        core,
        0.0,
        alpha * 0.82,
        0.0,
    );
    paint_smooth_radial_glow(painter, center, (ray_len * 0.16).max(2.0), [255, 255, 255], alpha * 0.95);
}

/// 柔焦光学散景爱心（内发光 + 羽化光晕，彻底告别粗硬描边卡通桃心！）。
fn paint_soft_bokeh_heart(painter: &Painter, center: Pos2, size: f32, rot: f32, rgb: [u8; 3], alpha: f32) {
    if size < 3.0 || alpha <= 0.005 {
        return;
    }
    paint_smooth_radial_glow(painter, center, size * 1.65, rgb, alpha * 0.34);
    const SEG: usize = 24;
    let (rs, rc) = rot.sin_cos();
    let sc = size * 0.055;
    let mut mesh = Mesh::default();
    let core_col = mix_rgb([255, 240, 246], rgb, 0.45);
    mesh.colored_vertex(center, rgba(core_col, alpha * 0.65));
    // 内轮廓与羽化外轮廓（零描边，柔和发散至 0）
    for (scale_mul, col) in [(0.92f32, rgba(rgb, alpha * 0.42)), (1.28f32, rgba(rgb, 0.0))] {
        for k in 0..SEG {
            let t = (k as f32 / SEG as f32) * TAU;
            let hx = 16.0 * t.sin().powi(3) * sc * scale_mul;
            let hy = -(13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos()) * sc * scale_mul;
            let p = Pos2::new(center.x + hx * rc - hy * rs, center.y + hx * rs + hy * rc);
            mesh.colored_vertex(p, col);
        }
    }
    for k in 0..SEG {
        let next = (k + 1) % SEG;
        let a0 = (1 + k) as u32;
        let a1 = (1 + next) as u32;
        let b0 = (1 + SEG + k) as u32;
        let b1 = (1 + SEG + next) as u32;
        mesh.add_triangle(0, a0, a1);
        mesh.add_triangle(a0, b0, b1);
        mesh.add_triangle(a0, b1, a1);
    }
    painter.add(Shape::mesh(mesh));
}

/// 3D 双色渐变花瓣（花心→瓣尖丝滑明暗过渡，柔和半透明）。
#[allow(clippy::too_many_arguments)]
fn paint_shaded_petal(
    painter: &Painter,
    center: Pos2,
    size: f32,
    tumble: f32,
    rot: f32,
    core_rgb: [u8; 3],
    tip_rgb: [u8; 3],
    alpha: f32,
) {
    const SEG: usize = 12;
    let (rs, rc) = rot.sin_cos();
    let rx = size * 0.42 * tumble;
    let ry = size * 0.72;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, rgba(core_rgb, alpha * 0.92));
    for k in 0..SEG {
        let t = (k as f32 / SEG as f32) * TAU;
        let lx = t.cos() * rx * (1.0 - 0.28 * t.sin());
        let ly = t.sin() * ry;
        let p = Pos2::new(center.x + lx * rc - ly * rs, center.y + lx * rs + ly * rc);
        let edge_col = mix_rgb(core_rgb, tip_rgb, (0.5 + 0.5 * t.sin()).clamp(0.0, 1.0));
        mesh.colored_vertex(p, rgba(edge_col, alpha * 0.36));
    }
    for k in 0..SEG {
        let next = (k + 1) % SEG;
        mesh.add_triangle(0, (1 + k) as u32, (1 + next) as u32);
    }
    painter.add(Shape::mesh(mesh));
}

/// 半透明渐变落叶 / 柳叶（尖叶轮廓 + 中心叶脉高光到叶缘淡出）。
#[allow(clippy::too_many_arguments)]
fn paint_shaded_leaf(
    painter: &Painter,
    center: Pos2,
    size: f32,
    tumble: f32,
    rot: f32,
    c1: [u8; 3],
    c2: [u8; 3],
    alpha: f32,
) {
    let (rs, rc) = rot.sin_cos();
    let rx = size * 0.34 * tumble;
    let ry = size * 0.88;
    let map = |lx: f32, ly: f32| Pos2::new(center.x + lx * rc - ly * rs, center.y + lx * rs + ly * rc);
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, rgba(mix_rgb(c1, c2, 0.35), alpha * 0.88));
    let outline = [
        (0.0, -ry, alpha * 0.25),
        (rx * 0.85, -ry * 0.32, alpha * 0.52),
        (rx, ry * 0.15, alpha * 0.52),
        (rx * 0.45, ry * 0.65, alpha * 0.38),
        (0.0, ry, alpha * 0.18),
        (-rx * 0.45, ry * 0.65, alpha * 0.38),
        (-rx, ry * 0.15, alpha * 0.52),
        (-rx * 0.85, -ry * 0.32, alpha * 0.52),
    ];
    for (lx, ly, a) in outline {
        mesh.colored_vertex(map(lx, ly), rgba(c2, a));
    }
    let n = outline.len();
    for k in 0..n {
        let next = (k + 1) % n;
        mesh.add_triangle(0, (1 + k) as u32, (1 + next) as u32);
    }
    painter.add(Shape::mesh(mesh));
}

/// 三层水墨雾隐远山（顶部平滑山脊 + 底部完全溶入透明薄雾）。
#[allow(clippy::too_many_arguments)]
fn paint_mist_ridge(
    painter: &Painter,
    rect: Rect,
    base_y_frac: f32,
    amp: f32,
    freq: f32,
    phase: f32,
    rgb: [u8; 3],
    crest_alpha: f32,
    bottom_alpha: f32,
) {
    const COLS: usize = 96;
    let mut mesh = Mesh::default();
    let y0 = rect.top() + rect.height() * base_y_frac;
    let y_bot = rect.bottom() + 4.0;
    for i in 0..=COLS {
        let u = i as f32 / COLS as f32;
        let x = rect.left() + u * rect.width();
        let h = (u * freq * TAU + phase).sin() * amp * 0.62
            + (u * freq * 1.87 * TAU - phase * 0.5).cos() * amp * 0.28
            + (u * freq * 3.1 * TAU + phase * 1.2).sin() * amp * 0.10;
        // 左侧专辑封面区山脊稍低，右侧舒展抬升，构图自然留白
        let slope_bias = (0.35 - u * 0.45) * amp * 0.7;
        let top_y = (y0 + h + slope_bias).clamp(rect.top() + 80.0, rect.bottom() - 20.0);
        let mid_y = top_y + (y_bot - top_y) * 0.45;
        mesh.colored_vertex(Pos2::new(x, top_y), rgba(rgb, crest_alpha));
        mesh.colored_vertex(Pos2::new(x, mid_y), rgba(rgb, crest_alpha * 0.45));
        mesh.colored_vertex(Pos2::new(x, y_bot), rgba(rgb, bottom_alpha));
    }
    for i in 0..COLS {
        let a = (i * 3) as u32;
        let b = ((i + 1) * 3) as u32;
        mesh.add_triangle(a, b, a + 1);
        mesh.add_triangle(b, b + 1, a + 1);
        mesh.add_triangle(a + 1, b + 1, a + 2);
        mesh.add_triangle(b + 1, b + 2, a + 2);
    }
    painter.add(Shape::mesh(mesh));
}

/// 流动羽化丝绸 / 袅袅炊烟光带（上下边缘与左右两端全部软衰减至 0）。
#[allow(clippy::too_many_arguments)]
fn paint_feathered_ribbon(
    painter: &Painter,
    rect: Rect,
    y_frac: f32,
    amp: f32,
    half_thick: f32,
    freq: f32,
    phase: f32,
    rgb: [u8; 3],
    alpha: f32,
) {
    const COLS: usize = 44;
    let mut mesh = Mesh::default();
    let cy = rect.top() + rect.height() * y_frac;
    for i in 0..=COLS {
        let u = i as f32 / COLS as f32;
        let x = rect.left() + u * rect.width();
        let edge_fade = smoothstep(0.0, 0.16, u) * (1.0 - smoothstep(0.84, 1.0, u));
        let y = cy
            + (u * freq * TAU + phase).sin() * amp
            + (u * freq * 1.9 * TAU - phase * 0.7).cos() * (amp * 0.38);
        let th = half_thick * (0.65 + 0.35 * (u * PI * 3.0 + phase).sin().abs());
        let ca = alpha * edge_fade;
        mesh.colored_vertex(Pos2::new(x, y - th), rgba(rgb, 0.0));
        mesh.colored_vertex(Pos2::new(x, y), rgba(rgb, ca));
        mesh.colored_vertex(Pos2::new(x, y + th), rgba(rgb, 0.0));
    }
    for i in 0..COLS {
        let a = (i * 3) as u32;
        let b = ((i + 1) * 3) as u32;
        mesh.add_triangle(a, b, a + 1);
        mesh.add_triangle(b, b + 1, a + 1);
        mesh.add_triangle(a + 1, b + 1, a + 2);
        mesh.add_triangle(b + 1, b + 2, a + 2);
    }
    painter.add(Shape::mesh(mesh));
}

/// 体积耶稣光束（从天顶斜洒，中心微亮，左右与远端软归零）。
fn paint_volumetric_shaft(
    painter: &Painter,
    origin: Pos2,
    angle: f32,
    half_spread: f32,
    len: f32,
    rgb: [u8; 3],
    alpha: f32,
) {
    let dir_c = Vec2::new(angle.cos(), angle.sin());
    let dir_l = Vec2::new((angle - half_spread).cos(), (angle - half_spread).sin());
    let dir_r = Vec2::new((angle + half_spread).cos(), (angle + half_spread).sin());
    let mut mesh = Mesh::default();
    mesh.colored_vertex(origin, rgba(rgb, alpha * 0.95));
    mesh.colored_vertex(origin + dir_l * (len * 0.55), rgba(rgb, 0.0));
    mesh.colored_vertex(origin + dir_c * (len * 0.55), rgba(rgb, alpha * 0.42));
    mesh.colored_vertex(origin + dir_r * (len * 0.55), rgba(rgb, 0.0));
    mesh.colored_vertex(origin + dir_l * len, rgba(rgb, 0.0));
    mesh.colored_vertex(origin + dir_c * len, rgba(rgb, 0.0));
    mesh.colored_vertex(origin + dir_r * len, rgba(rgb, 0.0));
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    mesh.add_triangle(1, 4, 5);
    mesh.add_triangle(1, 5, 2);
    mesh.add_triangle(2, 5, 6);
    mesh.add_triangle(2, 6, 3);
    painter.add(Shape::mesh(mesh));
}

/// 水平雾带（用于雨夜薄雾、水岸雾气、热浪地面光晕）。
fn paint_horizon_fog(painter: &Painter, rect: Rect, rgb: [u8; 3], alpha: f32, y_top_frac: f32, y_bot_frac: f32) {
    let y0 = rect.top() + rect.height() * y_top_frac;
    let y1 = rect.top() + rect.height() * y_bot_frac;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(Pos2::new(rect.left(), y0), rgba(rgb, 0.0));
    mesh.colored_vertex(Pos2::new(rect.right(), y0), rgba(rgb, 0.0));
    mesh.colored_vertex(Pos2::new(rect.right(), y1), rgba(rgb, alpha));
    mesh.colored_vertex(Pos2::new(rect.left(), y1), rgba(rgb, alpha));
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// 自定义多边形顶亮底淡大气渐变填充（杜绝扁平不透明塑料贴纸感）。
fn fill_vertical_gradient_polygon(
    painter: &Painter,
    pts: &[Pos2],
    tri_indices: &[u32],
    rgb: [u8; 3],
    top_alpha: f32,
    bot_alpha: f32,
) {
    if pts.len() < 3 || tri_indices.len() < 3 || top_alpha <= 0.004 {
        return;
    }
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in pts {
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    let span = (max_y - min_y).max(1.0);
    let mut mesh = Mesh::default();
    for &p in pts {
        let t = ((p.y - min_y) / span).clamp(0.0, 1.0);
        let a = top_alpha + (bot_alpha - top_alpha) * t;
        mesh.colored_vertex(p, rgba(rgb, a));
    }
    mesh.indices.extend_from_slice(tri_indices);
    painter.add(Shape::mesh(mesh));
}

/// 一次性计算任意凹多边形的耳切三角索引。
fn ear_clip_indices(pts: &[Pos2]) -> Vec<u32> {
    let n = pts.len();
    if n < 3 {
        return Vec::new();
    }
    let mut indices: Vec<usize> = (0..n).collect();
    let mut area2 = 0.0f32;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        area2 += a.x * b.y - b.x * a.y;
    }
    if area2.abs() < 1e-3 {
        return Vec::new();
    }
    if area2 < 0.0 {
        indices.reverse();
    }
    let mut out = Vec::with_capacity((n - 2) * 3);
    let mut guard = 0usize;
    while indices.len() > 3 && guard < n * n {
        guard += 1;
        let m = indices.len();
        let mut clipped = false;
        for i in 0..m {
            let i0 = indices[(i + m - 1) % m];
            let i1 = indices[i];
            let i2 = indices[(i + 1) % m];
            let (a, b, c) = (pts[i0], pts[i1], pts[i2]);
            let cross = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
            if cross <= 1e-4 {
                continue;
            }
            let mut contains_other = false;
            for &idx in &indices {
                if idx == i0 || idx == i1 || idx == i2 {
                    continue;
                }
                if point_in_tri(pts[idx], a, b, c) {
                    contains_other = true;
                    break;
                }
            }
            if !contains_other {
                out.push(i0 as u32);
                out.push(i1 as u32);
                out.push(i2 as u32);
                indices.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            break;
        }
    }
    if indices.len() == 3 {
        out.push(indices[0] as u32);
        out.push(indices[1] as u32);
        out.push(indices[2] as u32);
    }
    out
}

#[inline]
fn point_in_tri(p: Pos2, a: Pos2, b: Pos2, c: Pos2) -> bool {
    let c1 = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
    let c2 = (c.x - b.x) * (p.y - b.y) - (c.y - b.y) * (p.x - b.x);
    let c3 = (a.x - c.x) * (p.y - c.y) - (a.y - c.y) * (p.x - c.x);
    c1 >= -1e-4 && c2 >= -1e-4 && c3 >= -1e-4
}

fn area_bounds(area: &str) -> (f32, f32, f32, f32) {
    match area {
        "top" => (0.02, 0.98, 0.02, 0.50),
        "bottom" => (0.04, 0.96, 0.62, 0.98),
        "right" => (0.42, 0.98, 0.06, 0.94),
        "center" => (0.24, 0.86, 0.18, 0.82),
        _ => (0.0, 1.0, 0.0, 1.0),
    }
}

fn resolve_color(token: &str, pal: &CuratedPalette, is_light: bool) -> [u8; 3] {
    let t = token.trim();
    if let Some(hex) = t.strip_prefix('#') {
        if hex.len() == 6 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
            ) {
                return [r, g, b];
            }
        }
    }
    let to_u8 = |lin: [f32; 3]| {
        [
            linear_to_srgb_u8(lin[0]),
            linear_to_srgb_u8(lin[1]),
            linear_to_srgb_u8(lin[2]),
        ]
    };
    match t.to_ascii_lowercase().as_str() {
        "primary" => to_u8(pal.primary),
        "secondary" => to_u8(pal.secondary),
        "accent" => to_u8(pal.accent),
        "white" => if is_light { [64, 72, 86] } else { [244, 248, 255] },
        "rose" => [242, 128, 162],
        "sakura" => [250, 186, 208],
        "ice" => if is_light { [92, 134, 174] } else { [186, 222, 252] },
        "gold" => [248, 208, 128],
        "cyan" => if is_light { [56, 136, 164] } else { [116, 214, 238] },
        "amber" => [246, 162, 84],
        "violet" => [180, 146, 238],
        "emerald" => if is_light { [62, 142, 118] } else { [116, 216, 178] },
        _ => to_u8(pal.accent),
    }
}

#[inline]
fn mix_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let k = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * k).round() as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * k).round() as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * k).round() as u8,
    ]
}

#[inline]
fn rgba(rgb: [u8; 3], alpha: f32) -> Color32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], a)
}

#[inline]
fn hash_u32(mut x: u32) -> f32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    (x & 0x00FF_FFFF) as f32 / 16_777_216.0
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
