//! OpenAI Intelligent UI 开放式可组合矢量舞台渲染器（基于 `egui::Painter` 硬件加速三角剖分）：
//! - 在 DX12 6 槽位 HDR 背景之上、前景歌词与控件之下，60FPS 丝滑绘制 LLM 现场自由组合出的任意画面：
//!   标准 SVG Path（含任意凹多边形耳切三角剖分填充 + 多层柔光描边）、圆/椭圆、光束、氛围光晕、
//!   自定义 SVG 形状粒子发射器（纸飞机/音符/枫叶/爱心/雪花/蝴蝶/雨丝/涟漪...）与嵌套音频响应群组。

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

    fn eval_expr(&mut self, expr: &Option<String>, sig: &SignalSnapshot, time: f32, default: f32) -> f32 {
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
                let esc = cache.eval_expr(scale, sig, time, 1.0).clamp(0.2, 3.0);
                let pos = parent.map_pt(x + edx, y + edy, rect);
                let rad = (r * esc * parent.scale * unit).max(4.0);
                let base_rgb = resolve_color(color, palette, is_light);
                let a = (opacity * parent.alpha * if is_light { 0.42 } else { 0.58 }).clamp(0.0, 0.52);
                paint_smooth_radial_glow(painter, pos, rad, base_rgb, a);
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
                let esc = cache.eval_expr(scale, sig, time, 1.0).clamp(0.15, 3.5);
                let pos = parent.map_pt(x + edx, y + edy, rect);
                let rx = (r * esc * parent.scale * unit).max(1.5);
                let ry_px = (ry.unwrap_or(*r) * esc * parent.scale * unit).max(1.5);
                let a = (opacity * parent.alpha).clamp(0.0, 1.0);

                if (rx - ry_px).abs() < 0.8 {
                    if let Some(fc) = fill {
                        let rgb = resolve_color(fc, palette, is_light);
                        if *glow {
                            painter.circle_filled(pos, rx * 1.45, rgba(rgb, a * 0.14));
                            painter.circle_filled(pos, rx * 1.18, rgba(rgb, a * 0.24));
                        }
                        painter.circle_filled(pos, rx, rgba(rgb, a));
                    }
                    if let Some(sc) = stroke {
                        let rgb = resolve_color(sc, palette, is_light);
                        let sw = (stroke_w * unit * 1.4).max(1.0);
                        if *glow {
                            painter.circle_stroke(pos, rx, Stroke::new(sw * 3.0, rgba(rgb, a * 0.22)));
                        }
                        painter.circle_stroke(pos, rx, Stroke::new(sw, rgba(rgb, a)));
                    }
                } else {
                    // 椭圆采样闭合路径（适用于水洼涟漪、光环斜视）
                    let pts: Vec<Pos2> = (0..36)
                        .map(|k| {
                            let th = (k as f32 / 36.0) * TAU;
                            Pos2::new(pos.x + th.cos() * rx, pos.y + th.sin() * ry_px)
                        })
                        .collect();
                    if let Some(fc) = fill {
                        let rgb = resolve_color(fc, palette, is_light);
                        painter.add(Shape::convex_polygon(pts.clone(), rgba(rgb, a), Stroke::NONE));
                    }
                    if let Some(sc) = stroke {
                        let rgb = resolve_color(sc, palette, is_light);
                        let sw = (stroke_w * unit * 1.4).max(1.0);
                        if *glow {
                            painter.add(Shape::closed_line(pts.clone(), Stroke::new(sw * 2.8, rgba(rgb, a * 0.22))));
                        }
                        painter.add(Shape::closed_line(pts, Stroke::new(sw, rgba(rgb, a))));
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
                let a = (opacity * parent.alpha).clamp(0.0, 1.0);
                let sw = (stroke_w * unit * 1.4).max(1.0);
                if *glow {
                    painter.line_segment([p1, p2], Stroke::new(sw * 3.4, rgba(rgb, a * 0.16)));
                    painter.line_segment([p1, p2], Stroke::new(sw * 1.8, rgba(rgb, a * 0.30)));
                }
                painter.line_segment([p1, p2], Stroke::new(sw, rgba(rgb, a)));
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
                let esc = cache.eval_expr(scale, sig, time, 1.0).clamp(0.15, 3.5);
                let erot = cache.eval_expr(rotate, sig, time, 0.0);
                let a = (opacity * parent.alpha).clamp(0.0, 1.0);
                let sw = (stroke_w * unit * 1.4).max(1.0);

                let subpaths = cache.get_svg(d).to_vec();
                if subpaths.is_empty() {
                    continue;
                }
                // 计算路径质心以便局部旋转/缩放自然围绕物体中心
                let (mut sx, mut sy, mut cnt) = (0.0f32, 0.0f32, 0usize);
                for sp in &subpaths {
                    for p in &sp.points {
                        sx += p[0];
                        sy += p[1];
                        cnt += 1;
                    }
                }
                let center = if cnt > 0 { [sx / cnt as f32, sy / cnt as f32] } else { [500.0, 500.0] };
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
                    if let Some(fc) = fill {
                        if screen_pts.len() >= 3 {
                            let rgb = resolve_color(fc, palette, is_light);
                            if *glow {
                                let glow_stroke = Stroke::new(sw * 4.5, rgba(rgb, a * 0.14));
                                painter.add(Shape::closed_line(screen_pts.clone(), glow_stroke));
                            }
                            if let Some(ti) = cache.get_tris(d, si).filter(|t| !t.is_empty()) {
                                fill_indexed_polygon(painter, &screen_pts, ti, rgba(rgb, a));
                            } else {
                                fill_concave_polygon(painter, &screen_pts, rgba(rgb, a));
                            }
                        }
                    }
                    if let Some(sc) = stroke {
                        let rgb = resolve_color(sc, palette, is_light);
                        if *glow {
                            let s1 = Stroke::new(sw * 3.2, rgba(rgb, a * 0.18));
                            let s2 = Stroke::new(sw * 1.7, rgba(rgb, a * 0.34));
                            if sp.closed {
                                painter.add(Shape::closed_line(screen_pts.clone(), s1));
                                painter.add(Shape::closed_line(screen_pts.clone(), s2));
                            } else {
                                painter.add(Shape::line(screen_pts.clone(), s1));
                                painter.add(Shape::line(screen_pts.clone(), s2));
                            }
                        }
                        let st = Stroke::new(sw, rgba(rgb, a));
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
                    *size * unit * 1.15,
                    *speed,
                    *wind,
                    resolve_color(color, palette, is_light),
                    (opacity * parent.alpha).clamp(0.0, 1.0),
                    *glow,
                    area,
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
                let esc = cache.eval_expr(scale, sig, time, 1.0).clamp(0.15, 3.5);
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
    let (y_min, y_max, x_min, x_max) = match area {
        "top" => (0.02f32, 0.48f32, 0.02f32, 0.98f32),
        "bottom" => (0.64, 0.97, 0.04, 0.96),
        "right" => (0.06, 0.94, 0.42, 0.98),
        "center" => (0.20, 0.80, 0.25, 0.85),
        _ => (0.0, 1.0, 0.0, 1.0),
    };

    for i in 0..count {
        let h1 = hash_u32(i.wrapping_mul(2654435761) ^ 0x51A7);
        let h2 = hash_u32(i.wrapping_mul(2246822519) ^ 0x9E37);
        let h3 = hash_u32(i.wrapping_mul(3266489917) ^ 0xC2B2);
        let h4 = hash_u32(i.wrapping_mul(668265263) ^ 0x1656);

        let depth = 0.55 + h3 * 0.85;
        let p_size = (size_px * depth * (1.0 + sig.beat_env * 0.14)).max(2.0);
        let p_alpha = alpha * (0.42 + h4 * 0.58);
        let spd = speed * (0.65 + h3 * 0.7);

        // 根据运动物理场计算确定性循环位置（零状态存储，支持无缝 Seek！）
        let (nx, ny, rot, life_fade) = match motion {
            "fall" => {
                let cyc = (h2 + time * 0.18 * spd).rem_euclid(1.0);
                let sway = (time * (0.9 + h4) + h1 * TAU).sin() * 0.025 * (1.0 - wind.abs().min(0.8));
                let x = (h1 + wind * cyc * 0.45 + sway).rem_euclid(1.0);
                let fade = smoothstep(0.0, 0.08, cyc) * (1.0 - smoothstep(0.88, 1.0, cyc));
                (x, cyc, time * (0.6 + h4) + h1 * TAU, fade)
            }
            "rise" => {
                let cyc = (h2 + time * 0.13 * spd).rem_euclid(1.0);
                let y = 1.0 - cyc;
                let sway = (time * (1.2 + h3 * 0.8) + h1 * TAU).sin() * 0.032;
                let x = (h1 + wind * cyc * 0.35 + sway).rem_euclid(1.0);
                let fade = smoothstep(0.0, 0.14, cyc) * (1.0 - smoothstep(0.80, 1.0, cyc));
                (x, y, sway * 7.0, fade)
            }
            "swirl" => {
                let ang = h1 * TAU + time * 0.35 * spd;
                let rad = 0.12 + h2 * 0.38 + (time * 0.7 + h3 * TAU).sin() * 0.04;
                let x = 0.52 + ang.cos() * rad;
                let y = 0.50 + ang.sin() * rad * 0.78;
                (x.clamp(0.02, 0.98), y.clamp(0.04, 0.96), ang + PI * 0.5, 1.0)
            }
            "orbit" => {
                let ang = h1 * TAU + time * 0.42 * spd;
                let rad = 0.16 + h2 * 0.30;
                let x = 0.55 + ang.cos() * rad;
                let y = 0.48 + ang.sin() * rad * 0.62;
                (x, y, ang, 1.0)
            }
            "ripple" => {
                let cyc = (h2 + time * 0.36 * spd).rem_euclid(1.0);
                let fade = smoothstep(0.0, 0.10, cyc) * (1.0 - cyc);
                (h1, h4, cyc, fade) // rot 复用为涟漪扩散周期 0..1
            }
            _ => {
                // drift
                let x = (h1 + (time * 0.04 * spd * (h3 - 0.5) + wind * 0.05 * time)).rem_euclid(1.0);
                let y = (h2 + (time * 0.45 + h1 * TAU).sin() * 0.04).clamp(0.02, 0.98);
                let tw = 0.55 + 0.45 * (time * (2.0 + h4 * 2.5) + h1 * 19.0).sin();
                (x, y, time * 0.35 + h1 * TAU, tw)
            }
        };

        let px = rect.left() + (x_min + nx * (x_max - x_min)) * rect.width();
        let py = rect.top() + (y_min + ny * (y_max - y_min)) * rect.height();
        let pos = Pos2::new(px, py);
        let fa = (p_alpha * life_fade).clamp(0.0, 0.95);
        if fa <= 0.02 {
            continue;
        }

        // 若提供了自定义 SVG 形状路径（纸飞机/音符/枫叶/灯笼/气泡...），使用缓存三角剖分 O(V) 极速渲染！
        if let Some((subs, tris)) = custom_subpaths.as_ref().filter(|(s, _)| !s.is_empty()) {
            let sc = p_size / 16.0;
            let (rs, rc) = rot.sin_cos();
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
                    if glow {
                        painter.add(Shape::closed_line(pts.clone(), Stroke::new(3.5_f32, rgba(rgb, fa * 0.25))));
                    }
                    if let Some(ti) = tris.get(si).filter(|t| !t.is_empty()) {
                        fill_indexed_polygon(painter, &pts, ti, rgba(rgb, fa * 0.72));
                    }
                    painter.add(Shape::closed_line(pts, Stroke::new(1.3_f32, rgba(rgb, fa))));
                } else if pts.len() >= 2 {
                    painter.add(Shape::line(pts, Stroke::new(1.6_f32, rgba(rgb, fa))));
                }
            }
            continue;
        }

        // 内置基础几何形状（dot / streak / ring / star / heart / snowflake / petal / butterfly）
        match shape {
            "streak" => {
                let len = p_size * 1.45;
                let slant = wind * len * 0.55;
                let p1 = Pos2::new(px, py - len * 0.5);
                let p2 = Pos2::new(px + slant, py + len * 0.5);
                if glow {
                    painter.line_segment([p1, p2], Stroke::new(3.0_f32, rgba(rgb, fa * 0.20)));
                }
                painter.line_segment([p1, p2], Stroke::new(1.35_f32, rgba(rgb, fa)));
            }
            "ring" => {
                let exp_scale = if motion == "ripple" { 0.25 + rot * 1.85 } else { 1.0 };
                let rx = p_size * exp_scale;
                let ry = if motion == "ripple" { rx * 0.34 } else { rx };
                let pts: Vec<Pos2> = (0..28)
                    .map(|k| {
                        let th = (k as f32 / 28.0) * TAU;
                        Pos2::new(px + th.cos() * rx, py + th.sin() * ry)
                    })
                    .collect();
                if glow {
                    painter.add(Shape::closed_line(pts.clone(), Stroke::new(4.2_f32, rgba(rgb, fa * 0.22))));
                }
                painter.add(Shape::closed_line(pts, Stroke::new(1.6_f32, rgba(rgb, fa))));
            }
            "heart" => {
                // 精致散景玻璃桃心（18 点参数方程心形 + 柔和透亮边缘）
                let (rs, rc) = (rot * 0.35).sin_cos();
                let sc = p_size * 0.042;
                let pts: Vec<Pos2> = (0..22)
                    .map(|k| {
                        let t = (k as f32 / 22.0) * TAU;
                        let hx = 16.0 * t.sin().powi(3) * sc;
                        let hy = -(13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos()) * sc;
                        Pos2::new(px + hx * rc - hy * rs, py + hx * rs + hy * rc)
                    })
                    .collect();
                if glow {
                    painter.add(Shape::closed_line(pts.clone(), Stroke::new(4.5_f32, rgba(rgb, fa * 0.20))));
                }
                fill_concave_polygon(painter, &pts, rgba(rgb, fa * 0.34));
                painter.add(Shape::closed_line(pts, Stroke::new(1.5_f32, rgba(rgb, fa * 0.85))));
            }
            "snowflake" => {
                let r = p_size * 0.52;
                for arm in 0..3 {
                    let a = rot + arm as f32 * (PI / 3.0);
                    let d = Vec2::new(a.cos() * r, a.sin() * r);
                    painter.line_segment([pos - d, pos + d], Stroke::new(1.3_f32, rgba(rgb, fa)));
                }
                if glow {
                    painter.circle_filled(pos, r * 0.55, rgba(rgb, fa * 0.25));
                }
            }
            "petal" => {
                let tumble = 0.45 + 0.55 * (time * 2.2 + h1 * 11.0).cos().abs();
                let (rs, rc) = rot.sin_cos();
                let rx = p_size * 0.34 * tumble;
                let ry = p_size * 0.56;
                let pts: Vec<Pos2> = (0..12)
                    .map(|k| {
                        let t = (k as f32 / 12.0) * TAU;
                        let lx = t.cos() * rx * (1.0 - 0.25 * t.sin());
                        let ly = t.sin() * ry;
                        Pos2::new(px + lx * rc - ly * rs, py + lx * rs + ly * rc)
                    })
                    .collect();
                painter.add(Shape::convex_polygon(pts, rgba(rgb, fa * 0.72), Stroke::NONE));
            }
            "star" => {
                let r = p_size * 0.58;
                let h_v = Vec2::new(r, 0.0);
                let v_v = Vec2::new(0.0, r);
                painter.line_segment([pos - h_v, pos + h_v], Stroke::new(1.2_f32, rgba(rgb, fa)));
                painter.line_segment([pos - v_v, pos + v_v], Stroke::new(1.2_f32, rgba(rgb, fa)));
                painter.circle_filled(pos, r * 0.24, rgba([255, 255, 255], fa));
            }
            "butterfly" => {
                let flap = 0.35 + 0.65 * (time * 7.5 + h1 * 14.0).sin().abs();
                let w_r = p_size * 0.42 * flap;
                let h_r = p_size * 0.36;
                let lc = Pos2::new(px - w_r * 0.75, py - h_r * 0.25);
                let rc = Pos2::new(px + w_r * 0.75, py - h_r * 0.25);
                let lb = Pos2::new(px - w_r * 0.55, py + h_r * 0.45);
                let rb = Pos2::new(px + w_r * 0.55, py + h_r * 0.45);
                painter.circle_filled(lc, w_r * 0.72, rgba(rgb, fa * 0.68));
                painter.circle_filled(rc, w_r * 0.72, rgba(rgb, fa * 0.68));
                painter.circle_filled(lb, w_r * 0.52, rgba(rgb, fa * 0.55));
                painter.circle_filled(rb, w_r * 0.52, rgba(rgb, fa * 0.55));
            }
            _ => {
                let r = (p_size * 0.30).max(1.5);
                if glow {
                    painter.circle_filled(pos, r * 2.2, rgba(rgb, fa * 0.22));
                }
                painter.circle_filled(pos, r, rgba(rgb, fa));
            }
        }
    }
}

/// 硬件顶点插值平滑径向光晕（零同心圆条带，高斯柔羽化衰减至 0）。
fn paint_smooth_radial_glow(painter: &Painter, center: Pos2, radius: f32, rgb: [u8; 3], peak_alpha: f32) {
    if radius <= 1.0 || peak_alpha <= 0.005 {
        return;
    }
    const SEG: usize = 36;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, rgba(rgb, peak_alpha));
    // 中圈（半径 42%，衰减至 38% 亮度，近似高斯曲线）
    let mid_r = radius * 0.42;
    let mid_col = rgba(rgb, peak_alpha * 0.36);
    for i in 0..SEG {
        let th = (i as f32 / SEG as f32) * TAU;
        mesh.colored_vertex(Pos2::new(center.x + th.cos() * mid_r, center.y + th.sin() * mid_r), mid_col);
    }
    // 外圈（半径 100%，平滑归零）
    let edge_col = rgba(rgb, 0.0);
    for i in 0..SEG {
        let th = (i as f32 / SEG as f32) * TAU;
        mesh.colored_vertex(Pos2::new(center.x + th.cos() * radius, center.y + th.sin() * radius), edge_col);
    }
    for i in 0..SEG {
        let next = (i + 1) % SEG;
        let m0 = (1 + i) as u32;
        let m1 = (1 + next) as u32;
        let o0 = (1 + SEG + i) as u32;
        let o1 = (1 + SEG + next) as u32;
        mesh.add_triangle(0, m0, m1);
        mesh.add_triangle(m0, o0, o1);
        mesh.add_triangle(m0, o1, m1);
    }
    painter.add(Shape::mesh(mesh));
}

/// 使用预计算的耳切三角索引快速填充多边形（O(V) 零重复剖分）。
fn fill_indexed_polygon(painter: &Painter, pts: &[Pos2], tri_indices: &[u32], color: Color32) {
    if pts.len() < 3 || tri_indices.len() < 3 || color.a() == 0 {
        return;
    }
    let mut mesh = Mesh::default();
    for &p in pts {
        mesh.colored_vertex(p, color);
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

/// 耳切三角剖分填充任意凹多边形（让 LLM 自由画出的纸船/鲸鱼/爱心/弯月/山峰 100% 完美填充，零凸包错位）。
fn fill_concave_polygon(painter: &Painter, pts: &[Pos2], color: Color32) {
    let tris = ear_clip_indices(pts);
    fill_indexed_polygon(painter, pts, &tris, color);
}

#[inline]
fn point_in_tri(p: Pos2, a: Pos2, b: Pos2, c: Pos2) -> bool {
    let c1 = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
    let c2 = (c.x - b.x) * (p.y - b.y) - (c.y - b.y) * (p.x - b.x);
    let c3 = (a.x - c.x) * (p.y - c.y) - (a.y - c.y) * (p.x - c.x);
    c1 >= -1e-4 && c2 >= -1e-4 && c3 >= -1e-4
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
        "white" => if is_light { [42, 46, 56] } else { [248, 250, 255] },
        "rose" => [246, 114, 152],
        "sakura" => [252, 178, 204],
        "ice" => if is_light { [88, 128, 168] } else { [196, 228, 255] },
        "gold" => [248, 210, 128],
        "cyan" => if is_light { [46, 134, 168] } else { [112, 222, 245] },
        "amber" => [248, 162, 76],
        "violet" => [186, 148, 245],
        "emerald" => [116, 222, 176],
        _ => to_u8(pal.accent),
    }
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
