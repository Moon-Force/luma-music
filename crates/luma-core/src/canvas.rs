//! OpenAI Intelligent UI 风格的开放式可组合视觉原语引擎（Composable Visual Canvas IR）：
//! - 拒绝“写死 12 张贴纸卡片”的局限，向 LLM 提供模型在预训练中早已熟透的底层标准语法：
//!   **标准 SVG Path (`d="M...C...Q...Z"`) + 基础几何 + 柔光场 + 自定义 SVG 形状粒子发射器 + 响应式音频变换群组**；
//! - 无论歌词唱到下雨、爱情、纸船、鲸鱼游过云海、旋转木马、老式电车还是倒转时钟，
//!   LLM 都能现场自由组合绘制，客户端沙盒编译、套用强默认画廊审美护栏后，在 DX12 GPU 上 60FPS 丝滑呈现。

use crate::motif::{detect_lyric_motifs_multi, VisualMotif};
use crate::vm::CompiledExpr;
use serde::{Deserialize, Serialize};

/// 单个可组合视觉元素（逻辑画板坐标 `0..1000 × 0..1000`，等同标准 SVG `viewBox="0 0 1000 1000"`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CanvasElement {
    /// 柔和径向氛围光晕（晨曦、月晕、心跳暖光、霓虹倒影）
    Glow {
        #[serde(default = "default_mid")]
        x: f32,
        #[serde(default = "default_mid")]
        y: f32,
        #[serde(default = "default_glow_r")]
        r: f32,
        #[serde(default = "default_accent")]
        color: String,
        #[serde(default = "default_glow_opacity")]
        opacity: f32,
        #[serde(default)]
        dx: Option<String>,
        #[serde(default)]
        dy: Option<String>,
        #[serde(default)]
        scale: Option<String>,
    },
    /// 圆形 / 椭圆（明月、水涟漪环、散景光斑、行星、时钟表盘）
    Circle {
        #[serde(default = "default_mid")]
        x: f32,
        #[serde(default = "default_mid")]
        y: f32,
        #[serde(default = "default_small_r")]
        r: f32,
        #[serde(default)]
        ry: Option<f32>,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        stroke: Option<String>,
        #[serde(default = "default_stroke_w")]
        stroke_w: f32,
        #[serde(default = "default_true")]
        glow: bool,
        #[serde(default = "default_elem_opacity")]
        opacity: f32,
        #[serde(default)]
        dx: Option<String>,
        #[serde(default)]
        dy: Option<String>,
        #[serde(default)]
        scale: Option<String>,
    },
    /// 线段 / 光束（流星尾迹、雨线、钟表指针、耶稣光柱、极简建筑线条）
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        #[serde(default = "default_accent")]
        stroke: String,
        #[serde(default = "default_stroke_w")]
        stroke_w: f32,
        #[serde(default = "default_true")]
        glow: bool,
        #[serde(default = "default_elem_opacity")]
        opacity: f32,
        #[serde(default)]
        dx: Option<String>,
        #[serde(default)]
        dy: Option<String>,
    },
    /// 开放式标准 SVG Path（模型可自由画纸船、鲸鱼、爱心、雨伞、山峦、音符、摩天轮、电车等任何意象！）
    Path {
        /// 标准 SVG path `d` 属性（支持 M/m, L/l, H/h, V/v, C/c, S/s, Q/q, T/t, Z/z）
        d: String,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        stroke: Option<String>,
        #[serde(default = "default_stroke_w")]
        stroke_w: f32,
        #[serde(default = "default_true")]
        glow: bool,
        #[serde(default = "default_elem_opacity")]
        opacity: f32,
        #[serde(default)]
        dx: Option<String>,
        #[serde(default)]
        dy: Option<String>,
        #[serde(default)]
        scale: Option<String>,
        #[serde(default)]
        rotate: Option<String>,
    },
    /// 可组合自定义形状粒子发射器（支持内置几何或 LLM 现场发明的任意 `shape_path` SVG 轮廓！）
    Emitter {
        /// 内置形状："dot"|"streak"|"ring"|"star"|"heart"|"snowflake"|"petal"|"butterfly"|"svg_path"
        #[serde(default = "default_shape")]
        shape: String,
        /// 当需要发射自定义物体（纸飞机/音符/枫叶/气泡/小鱼/灯笼）时，以 -10..10 为中心的标准 SVG Path
        #[serde(default)]
        shape_path: Option<String>,
        /// 运动物理场："fall"|"rise"|"drift"|"swirl"|"orbit"|"ripple"
        #[serde(default = "default_motion")]
        motion: String,
        #[serde(default = "default_count")]
        count: u32,
        #[serde(default = "default_size")]
        size: f32,
        #[serde(default = "default_speed")]
        speed: f32,
        #[serde(default)]
        wind: f32,
        #[serde(default = "default_accent")]
        color: String,
        #[serde(default = "default_elem_opacity")]
        opacity: f32,
        #[serde(default = "default_true")]
        glow: bool,
        /// 分布区域："full"|"top"|"bottom"|"right"|"center"
        #[serde(default = "default_area")]
        area: String,
    },
    /// 可嵌套动态变换群组（将多条路径与光晕合为一体随音乐呼吸/摇摆/旋转）
    Group {
        #[serde(default = "default_mid")]
        cx: f32,
        #[serde(default = "default_mid")]
        cy: f32,
        #[serde(default)]
        dx: Option<String>,
        #[serde(default)]
        dy: Option<String>,
        #[serde(default)]
        scale: Option<String>,
        #[serde(default)]
        rotate: Option<String>,
        #[serde(default = "default_one_f32")]
        opacity: f32,
        #[serde(default)]
        children: Vec<CanvasElement>,
    },
}

fn default_mid() -> f32 { 500.0 }
fn default_glow_r() -> f32 { 240.0 }
fn default_small_r() -> f32 { 55.0 }
fn default_glow_opacity() -> f32 { 0.34 }
fn default_elem_opacity() -> f32 { 0.72 }
fn default_stroke_w() -> f32 { 2.4 }
fn default_true() -> bool { true }
fn default_one_f32() -> f32 { 1.0 }
fn default_accent() -> String { "accent".into() }
fn default_shape() -> String { "dot".into() }
fn default_motion() -> String { "drift".into() }
fn default_count() -> u32 { 48 }
fn default_size() -> f32 { 16.0 }
fn default_speed() -> f32 { 1.0 }
fn default_area() -> String { "full".into() }

/// 绑定到一段歌词（`from_line..=to_line`）或整曲的 LLM 现场构图场景。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricVisualScene {
    pub from_line: usize,
    pub to_line: usize,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub elements: Vec<CanvasElement>,
    #[serde(default)]
    pub from_llm: bool,
}

/// 扁平化后的 SVG 子路径（已将所有贝塞尔曲线细分展开为平滑折线顶点，渲染器 0 解析直绘）。
#[derive(Debug, Clone)]
pub struct SvgSubpath {
    pub points: Vec<[f32; 2]>,
    pub closed: bool,
}

/// 零崩溃标准 SVG Path `d="..."` 解析器（支持 M/m, L/l, H/h, V/v, C/c, S/s, Q/q, T/t, Z/z），
/// 内置硬性安全上限（最多 256 指令、2048 顶点），防止恶意或异常 LLM 输出导致卡死。
pub fn parse_svg_path(d: &str) -> Vec<SvgSubpath> {
    let tokens = tokenize_svg_path(d);
    let mut subpaths: Vec<SvgSubpath> = Vec::new();
    let mut cur_pts: Vec<[f32; 2]> = Vec::new();
    let mut cur = [0.0f32, 0.0f32];
    let mut start = [0.0f32, 0.0f32];
    let mut last_ctrl: Option<[f32; 2]> = None;
    let mut last_cmd = '\0';
    let mut i = 0usize;
    let mut total_pts = 0usize;
    let mut cmd_count = 0usize;

    let flush = |pts: &mut Vec<[f32; 2]>, closed: bool, out: &mut Vec<SvgSubpath>| {
        if pts.len() >= 2 {
            out.push(SvgSubpath {
                points: std::mem::take(pts),
                closed,
            });
        } else {
            pts.clear();
        }
    };

    let mut active_cmd = '\0';
    while i < tokens.len() && cmd_count < 256 && total_pts < 2048 {
        match tokens[i] {
            SvgTok::Cmd(c) => {
                active_cmd = c;
                i += 1;
                if matches!(c, 'Z' | 'z') {
                    cur = start;
                    flush(&mut cur_pts, true, &mut subpaths);
                    last_ctrl = None;
                    last_cmd = c;
                    cmd_count += 1;
                    active_cmd = '\0';
                }
            }
            SvgTok::Num(_) => {
                if active_cmd == '\0' {
                    i += 1;
                    continue;
                }
                cmd_count += 1;
                let rel = active_cmd.is_ascii_lowercase();
                let cmd_u = active_cmd.to_ascii_uppercase();
                match cmd_u {
                    'M' => {
                        let Some((x, y)) = take_pair(&tokens, &mut i) else { break };
                        let p = if rel { [cur[0] + x, cur[1] + y] } else { [x, y] };
                        flush(&mut cur_pts, false, &mut subpaths);
                        cur = p;
                        start = p;
                        cur_pts.push(p);
                        total_pts += 1;
                        last_ctrl = None;
                        last_cmd = active_cmd;
                        // SVG 规范：M 后紧跟的多余坐标对按隐式 L/l 处理
                        active_cmd = if rel { 'l' } else { 'L' };
                    }
                    'L' => {
                        let Some((x, y)) = take_pair(&tokens, &mut i) else { break };
                        let p = if rel { [cur[0] + x, cur[1] + y] } else { [x, y] };
                        if cur_pts.is_empty() {
                            cur_pts.push(cur);
                        }
                        cur = p;
                        cur_pts.push(p);
                        total_pts += 1;
                        last_ctrl = None;
                        last_cmd = active_cmd;
                    }
                    'H' => {
                        let Some(x) = take_num(&tokens, &mut i) else { break };
                        let p = [if rel { cur[0] + x } else { x }, cur[1]];
                        if cur_pts.is_empty() {
                            cur_pts.push(cur);
                        }
                        cur = p;
                        cur_pts.push(p);
                        total_pts += 1;
                        last_ctrl = None;
                        last_cmd = active_cmd;
                    }
                    'V' => {
                        let Some(y) = take_num(&tokens, &mut i) else { break };
                        let p = [cur[0], if rel { cur[1] + y } else { y }];
                        if cur_pts.is_empty() {
                            cur_pts.push(cur);
                        }
                        cur = p;
                        cur_pts.push(p);
                        total_pts += 1;
                        last_ctrl = None;
                        last_cmd = active_cmd;
                    }
                    'C' => {
                        let Some((x1, y1)) = take_pair(&tokens, &mut i) else { break };
                        let Some((x2, y2)) = take_pair(&tokens, &mut i) else { break };
                        let Some((x3, y3)) = take_pair(&tokens, &mut i) else { break };
                        let p0 = cur;
                        let p1 = if rel { [p0[0] + x1, p0[1] + y1] } else { [x1, y1] };
                        let p2 = if rel { [p0[0] + x2, p0[1] + y2] } else { [x2, y2] };
                        let p3 = if rel { [p0[0] + x3, p0[1] + y3] } else { [x3, y3] };
                        if cur_pts.is_empty() {
                            cur_pts.push(p0);
                        }
                        sample_cubic(p0, p1, p2, p3, 12, &mut cur_pts);
                        total_pts += 12;
                        cur = p3;
                        last_ctrl = Some(p2);
                        last_cmd = active_cmd;
                    }
                    'S' => {
                        let Some((x2, y2)) = take_pair(&tokens, &mut i) else { break };
                        let Some((x3, y3)) = take_pair(&tokens, &mut i) else { break };
                        let p0 = cur;
                        let p1 = if matches!(last_cmd.to_ascii_uppercase(), 'C' | 'S') {
                            if let Some(lc) = last_ctrl {
                                [2.0 * p0[0] - lc[0], 2.0 * p0[1] - lc[1]]
                            } else {
                                p0
                            }
                        } else {
                            p0
                        };
                        let p2 = if rel { [p0[0] + x2, p0[1] + y2] } else { [x2, y2] };
                        let p3 = if rel { [p0[0] + x3, p0[1] + y3] } else { [x3, y3] };
                        if cur_pts.is_empty() {
                            cur_pts.push(p0);
                        }
                        sample_cubic(p0, p1, p2, p3, 12, &mut cur_pts);
                        total_pts += 12;
                        cur = p3;
                        last_ctrl = Some(p2);
                        last_cmd = active_cmd;
                    }
                    'Q' => {
                        let Some((x1, y1)) = take_pair(&tokens, &mut i) else { break };
                        let Some((x2, y2)) = take_pair(&tokens, &mut i) else { break };
                        let p0 = cur;
                        let p1 = if rel { [p0[0] + x1, p0[1] + y1] } else { [x1, y1] };
                        let p2 = if rel { [p0[0] + x2, p0[1] + y2] } else { [x2, y2] };
                        if cur_pts.is_empty() {
                            cur_pts.push(p0);
                        }
                        sample_quad(p0, p1, p2, 10, &mut cur_pts);
                        total_pts += 10;
                        cur = p2;
                        last_ctrl = Some(p1);
                        last_cmd = active_cmd;
                    }
                    'T' => {
                        let Some((x2, y2)) = take_pair(&tokens, &mut i) else { break };
                        let p0 = cur;
                        let p1 = if matches!(last_cmd.to_ascii_uppercase(), 'Q' | 'T') {
                            if let Some(lc) = last_ctrl {
                                [2.0 * p0[0] - lc[0], 2.0 * p0[1] - lc[1]]
                            } else {
                                p0
                            }
                        } else {
                            p0
                        };
                        let p2 = if rel { [p0[0] + x2, p0[1] + y2] } else { [x2, y2] };
                        if cur_pts.is_empty() {
                            cur_pts.push(p0);
                        }
                        sample_quad(p0, p1, p2, 10, &mut cur_pts);
                        total_pts += 10;
                        cur = p2;
                        last_ctrl = Some(p1);
                        last_cmd = active_cmd;
                    }
                    'A' => {
                        // SVG 弧线指令 A rx ry rot large sweep x y -> 平滑二次弧近似
                        let Some((rx, ry)) = take_pair(&tokens, &mut i) else { break };
                        let Some(_rot) = take_num(&tokens, &mut i) else { break };
                        let Some(_large) = take_num(&tokens, &mut i) else { break };
                        let Some(sweep) = take_num(&tokens, &mut i) else { break };
                        let Some((x, y)) = take_pair(&tokens, &mut i) else { break };
                        let p0 = cur;
                        let p2 = if rel { [p0[0] + x, p0[1] + y] } else { [x, y] };
                        let mid = [(p0[0] + p2[0]) * 0.5, (p0[1] + p2[1]) * 0.5];
                        let dx = p2[0] - p0[0];
                        let dy = p2[1] - p0[1];
                        let len = dx.hypot(dy).max(1e-3);
                        let bulge = (rx.abs().min(ry.abs())).min(len * 0.65) * if sweep > 0.5 { 1.0 } else { -1.0 };
                        let p1 = [mid[0] - (dy / len) * bulge, mid[1] + (dx / len) * bulge];
                        if cur_pts.is_empty() {
                            cur_pts.push(p0);
                        }
                        sample_quad(p0, p1, p2, 10, &mut cur_pts);
                        total_pts += 10;
                        cur = p2;
                        last_ctrl = None;
                        last_cmd = active_cmd;
                    }
                    _ => {
                        i += 1;
                    }
                }
            }
        }
    }
    flush(&mut cur_pts, false, &mut subpaths);
    subpaths
}

#[derive(Debug, Clone, Copy)]
enum SvgTok {
    Cmd(char),
    Num(f32),
}

fn tokenize_svg_path(d: &str) -> Vec<SvgTok> {
    let mut out = Vec::new();
    let bytes = d.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && out.len() < 1600 {
        let b = bytes[i];
        if b.is_ascii_whitespace() || b == b',' {
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() {
            out.push(SvgTok::Cmd(b as char));
            i += 1;
            continue;
        }
        // 解析浮点数（兼容紧凑写法如 "-12.5-3.4" 或 ".5"）
        let start = i;
        if b == b'+' || b == b'-' {
            i += 1;
        }
        let mut seen_dot = false;
        let mut seen_exp = false;
        while i < bytes.len() {
            let c = bytes[i];
            if c.is_ascii_digit() {
                i += 1;
            } else if c == b'.' && !seen_dot && !seen_exp {
                seen_dot = true;
                i += 1;
            } else if (c == b'e' || c == b'E') && !seen_exp {
                seen_exp = true;
                i += 1;
                if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                    i += 1;
                }
            } else {
                break;
            }
        }
        if i > start {
            if let Ok(v) = d[start..i].parse::<f32>() {
                if v.is_finite() {
                    out.push(SvgTok::Num(v.clamp(-4000.0, 4000.0)));
                }
            }
        } else {
            i += 1;
        }
    }
    out
}

fn take_num(toks: &[SvgTok], i: &mut usize) -> Option<f32> {
    if let Some(SvgTok::Num(v)) = toks.get(*i) {
        *i += 1;
        Some(*v)
    } else {
        None
    }
}

fn take_pair(toks: &[SvgTok], i: &mut usize) -> Option<(f32, f32)> {
    let a = take_num(toks, i)?;
    let b = take_num(toks, i)?;
    Some((a, b))
}

fn sample_cubic(p0: [f32; 2], p1: [f32; 2], p2: [f32; 2], p3: [f32; 2], steps: usize, out: &mut Vec<[f32; 2]>) {
    for s in 1..=steps {
        let t = s as f32 / steps as f32;
        let u = 1.0 - t;
        let x = u * u * u * p0[0] + 3.0 * u * u * t * p1[0] + 3.0 * u * t * t * p2[0] + t * t * t * p3[0];
        let y = u * u * u * p0[1] + 3.0 * u * u * t * p1[1] + 3.0 * u * t * t * p2[1] + t * t * t * p3[1];
        out.push([x, y]);
    }
}

fn sample_quad(p0: [f32; 2], p1: [f32; 2], p2: [f32; 2], steps: usize, out: &mut Vec<[f32; 2]>) {
    for s in 1..=steps {
        let t = s as f32 / steps as f32;
        let u = 1.0 - t;
        let x = u * u * p0[0] + 2.0 * u * t * p1[0] + t * t * p2[0];
        let y = u * u * p0[1] + 2.0 * u * t * p1[1] + t * t * p2[1];
        out.push([x, y]);
    }
}

/// 沙盒校验与钳制 LLM 输出的 `CanvasElement`（确保表达式合法、粒子数受控、嵌套深度 <= 3、零崩溃）。
pub fn sanitize_canvas_elements(elements: Vec<CanvasElement>, depth: u32) -> Vec<CanvasElement> {
    if depth > 3 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for el in elements.into_iter().take(18) {
        match el {
            CanvasElement::Glow { x, y, r, color, opacity, dx, dy, scale } => {
                out.push(CanvasElement::Glow {
                    x: x.clamp(-200.0, 1200.0),
                    y: y.clamp(-200.0, 1200.0),
                    r: r.clamp(20.0, 620.0),
                    color: sanitize_color_token(&color),
                    opacity: opacity.clamp(0.05, 0.55),
                    dx: sanitize_expr_opt(dx),
                    dy: sanitize_expr_opt(dy),
                    scale: sanitize_expr_opt(scale),
                });
            }
            CanvasElement::Circle { x, y, r, ry, fill, stroke, stroke_w, glow, opacity, dx, dy, scale } => {
                out.push(CanvasElement::Circle {
                    x: x.clamp(-200.0, 1200.0),
                    y: y.clamp(-200.0, 1200.0),
                    r: r.clamp(2.0, 480.0),
                    ry: ry.map(|v| v.clamp(2.0, 480.0)),
                    fill: fill.map(|c| sanitize_color_token(&c)),
                    stroke: stroke.map(|c| sanitize_color_token(&c)),
                    stroke_w: stroke_w.clamp(0.5, 16.0),
                    glow,
                    opacity: opacity.clamp(0.05, 0.92),
                    dx: sanitize_expr_opt(dx),
                    dy: sanitize_expr_opt(dy),
                    scale: sanitize_expr_opt(scale),
                });
            }
            CanvasElement::Line { x1, y1, x2, y2, stroke, stroke_w, glow, opacity, dx, dy } => {
                out.push(CanvasElement::Line {
                    x1: x1.clamp(-200.0, 1200.0),
                    y1: y1.clamp(-200.0, 1200.0),
                    x2: x2.clamp(-200.0, 1200.0),
                    y2: y2.clamp(-200.0, 1200.0),
                    stroke: sanitize_color_token(&stroke),
                    stroke_w: stroke_w.clamp(0.5, 18.0),
                    glow,
                    opacity: opacity.clamp(0.05, 0.92),
                    dx: sanitize_expr_opt(dx),
                    dy: sanitize_expr_opt(dy),
                });
            }
            CanvasElement::Path { d, fill, stroke, stroke_w, glow, opacity, dx, dy, scale, rotate } => {
                if d.len() <= 2048 && !parse_svg_path(&d).is_empty() {
                    let clean_fill = fill.map(|c| sanitize_color_token(&c));
                    let clean_stroke = stroke
                        .map(|c| sanitize_color_token(&c))
                        .or_else(|| if clean_fill.is_none() { Some("accent".into()) } else { None });
                    out.push(CanvasElement::Path {
                        d,
                        fill: clean_fill,
                        stroke: clean_stroke,
                        stroke_w: stroke_w.clamp(0.6, 16.0),
                        glow,
                        opacity: opacity.clamp(0.06, 0.92),
                        dx: sanitize_expr_opt(dx),
                        dy: sanitize_expr_opt(dy),
                        scale: sanitize_expr_opt(scale),
                        rotate: sanitize_expr_opt(rotate),
                    });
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
                let clean_path = shape_path
                    .filter(|s| s.len() <= 1024 && !parse_svg_path(s).is_empty());
                let clean_shape = match shape.trim().to_ascii_lowercase().as_str() {
                    "dot" | "streak" | "ring" | "star" | "heart" | "snowflake" | "petal"
                    | "butterfly" | "svg_path" => shape.trim().to_ascii_lowercase(),
                    _ => if clean_path.is_some() { "svg_path".into() } else { "dot".into() },
                };
                let clean_motion = match motion.trim().to_ascii_lowercase().as_str() {
                    "fall" | "rise" | "drift" | "swirl" | "orbit" | "ripple" => {
                        motion.trim().to_ascii_lowercase()
                    }
                    _ => "drift".into(),
                };
                let clean_area = match area.trim().to_ascii_lowercase().as_str() {
                    "full" | "top" | "bottom" | "right" | "center" => {
                        area.trim().to_ascii_lowercase()
                    }
                    _ => "full".into(),
                };
                out.push(CanvasElement::Emitter {
                    shape: clean_shape,
                    shape_path: clean_path,
                    motion: clean_motion,
                    count: count.clamp(4, 180),
                    size: size.clamp(4.0, 56.0),
                    speed: speed.clamp(0.1, 3.5),
                    wind: wind.clamp(-1.5, 1.5),
                    color: sanitize_color_token(&color),
                    opacity: opacity.clamp(0.08, 0.90),
                    glow,
                    area: clean_area,
                });
            }
            CanvasElement::Group { cx, cy, dx, dy, scale, rotate, opacity, children } => {
                let kids = sanitize_canvas_elements(children, depth + 1);
                if !kids.is_empty() {
                    out.push(CanvasElement::Group {
                        cx: cx.clamp(-200.0, 1200.0),
                        cy: cy.clamp(-200.0, 1200.0),
                        dx: sanitize_expr_opt(dx),
                        dy: sanitize_expr_opt(dy),
                        scale: sanitize_expr_opt(scale),
                        rotate: sanitize_expr_opt(rotate),
                        opacity: opacity.clamp(0.05, 1.0),
                        children: kids,
                    });
                }
            }
        }
    }
    out
}

fn sanitize_expr_opt(expr: Option<String>) -> Option<String> {
    expr.and_then(|s| {
        let t = s.trim().to_string();
        if !t.is_empty() && CompiledExpr::compile(&t).is_ok() {
            Some(t)
        } else {
            None
        }
    })
}

fn sanitize_color_token(c: &str) -> String {
    let t = c.trim();
    if t.starts_with('#') && (t.len() == 7 || t.len() == 4) && t[1..].chars().all(|ch| ch.is_ascii_hexdigit()) {
        return t.to_string();
    }
    match t.to_ascii_lowercase().as_str() {
        "primary" | "secondary" | "accent" | "white" | "rose" | "sakura" | "ice" | "gold"
        | "cyan" | "amber" | "violet" | "emerald" => t.to_ascii_lowercase(),
        _ => "accent".into(),
    }
}

/// 0ms 本地可组合视觉保底（使用与云端 LLM 完全同一套 SVG Path + Emitter 原语，绝无双轨维护）：
/// 在云端 DeepSeek 流式构图到达前或离线状态下，立即为常见歌词意象（支持单意象及双意象叠加如“雨+爱”“雨+火”）
/// 组合生成精致的动态矢量画面。
pub fn compose_offline_lyric_visual(
    line_idx: usize,
    line_text: &str,
    translation: Option<&str>,
) -> Option<LyricVisualScene> {
    let motifs = detect_lyric_motifs_multi(line_text, translation);
    if motifs.is_empty() {
        return None;
    }
    let mut titles: Vec<&str> = Vec::new();
    let mut elements: Vec<CanvasElement> = Vec::new();
    for (motif, _) in motifs {
        if let Some((t, mut els)) = offline_elements_for_motif(motif) {
            titles.push(t);
            elements.append(&mut els);
        }
    }
    if elements.is_empty() {
        return None;
    }
    Some(LyricVisualScene {
        from_line: line_idx,
        to_line: line_idx + 1,
        title: titles.join(" · "),
        elements,
        from_llm: false,
    })
}

fn offline_elements_for_motif(motif: VisualMotif) -> Option<(&'static str, Vec<CanvasElement>)> {
    let (title, elements) = match motif {
        VisualMotif::Rain => (
            "细雨涟漪",
            vec![
                CanvasElement::Emitter {
                    shape: "streak".into(),
                    shape_path: None,
                    motion: "fall".into(),
                    count: 130,
                    size: 18.0,
                    speed: 2.3,
                    wind: -0.25,
                    color: "ice".into(),
                    opacity: 0.62,
                    glow: true,
                    area: "full".into(),
                },
                CanvasElement::Emitter {
                    shape: "ring".into(),
                    shape_path: None,
                    motion: "ripple".into(),
                    count: 14,
                    size: 46.0,
                    speed: 0.85,
                    wind: 0.0,
                    color: "cyan".into(),
                    opacity: 0.55,
                    glow: true,
                    area: "bottom".into(),
                },
            ],
        ),
        VisualMotif::Hearts => (
            "心动浮心",
            vec![
                CanvasElement::Glow {
                    x: 680.0,
                    y: 440.0,
                    r: 320.0,
                    color: "rose".into(),
                    opacity: 0.28,
                    dx: None,
                    dy: None,
                    scale: Some("1.0 + beat_env * 0.22".into()),
                },
                CanvasElement::Emitter {
                    shape: "heart".into(),
                    shape_path: None,
                    motion: "rise".into(),
                    count: 42,
                    size: 26.0,
                    speed: 0.72,
                    wind: 0.08,
                    color: "rose".into(),
                    opacity: 0.72,
                    glow: true,
                    area: "full".into(),
                },
            ],
        ),
        VisualMotif::Snow => (
            "冬夜飘雪",
            vec![CanvasElement::Emitter {
                shape: "snowflake".into(),
                shape_path: None,
                motion: "fall".into(),
                count: 64,
                size: 20.0,
                speed: 0.58,
                wind: -0.15,
                color: "ice".into(),
                opacity: 0.78,
                glow: true,
                area: "full".into(),
            }],
        ),
        VisualMotif::Petals => (
            "春风樱落",
            vec![CanvasElement::Emitter {
                shape: "petal".into(),
                shape_path: None,
                motion: "fall".into(),
                count: 58,
                size: 20.0,
                speed: 0.68,
                wind: -0.45,
                color: "sakura".into(),
                opacity: 0.78,
                glow: true,
                area: "full".into(),
            }],
        ),
        VisualMotif::Stars => (
            "星河流星",
            vec![
                CanvasElement::Emitter {
                    shape: "star".into(),
                    shape_path: None,
                    motion: "drift".into(),
                    count: 65,
                    size: 16.0,
                    speed: 0.35,
                    wind: 0.0,
                    color: "gold".into(),
                    opacity: 0.80,
                    glow: true,
                    area: "top".into(),
                },
                CanvasElement::Line {
                    x1: 880.0,
                    y1: 110.0,
                    x2: 640.0,
                    y2: 240.0,
                    stroke: "white".into(),
                    stroke_w: 2.5,
                    glow: true,
                    opacity: 0.85,
                    dx: Some("-(time * 220 % 900) + 250".into()),
                    dy: Some("(time * 115 % 480) - 120".into()),
                },
            ],
        ),
        VisualMotif::Moon => (
            "静夜明月",
            vec![
                CanvasElement::Glow {
                    x: 740.0,
                    y: 230.0,
                    r: 220.0,
                    color: "gold".into(),
                    opacity: 0.30,
                    dx: None,
                    dy: None,
                    scale: Some("1.0 + beat_env * 0.08".into()),
                },
                CanvasElement::Circle {
                    x: 740.0,
                    y: 230.0,
                    r: 76.0,
                    ry: None,
                    fill: Some("#F5EFE0".into()),
                    stroke: Some("gold".into()),
                    stroke_w: 1.5,
                    glow: true,
                    opacity: 0.88,
                    dx: None,
                    dy: Some("sin(time * 0.5) * 6".into()),
                    scale: None,
                },
            ],
        ),
        VisualMotif::Ocean => (
            "月光海浪",
            vec![
                CanvasElement::Path {
                    d: "M 0 740 Q 250 690 500 740 T 1000 740 L 1000 1000 L 0 1000 Z".into(),
                    fill: Some("primary".into()),
                    stroke: Some("cyan".into()),
                    stroke_w: 2.2,
                    glow: true,
                    opacity: 0.42,
                    dx: None,
                    dy: Some("sin(time * 1.1) * 14".into()),
                    scale: None,
                    rotate: None,
                },
                CanvasElement::Path {
                    d: "M 0 820 Q 260 770 520 820 T 1000 820 L 1000 1000 L 0 1000 Z".into(),
                    fill: Some("secondary".into()),
                    stroke: Some("ice".into()),
                    stroke_w: 1.8,
                    glow: true,
                    opacity: 0.36,
                    dx: None,
                    dy: Some("cos(time * 0.9) * 12".into()),
                    scale: None,
                    rotate: None,
                },
            ],
        ),
        VisualMotif::Butterfly => (
            "流光蝶翼",
            vec![CanvasElement::Emitter {
                shape: "butterfly".into(),
                shape_path: None,
                motion: "swirl".into(),
                count: 28,
                size: 28.0,
                speed: 0.85,
                wind: 0.1,
                color: "cyan".into(),
                opacity: 0.80,
                glow: true,
                area: "full".into(),
            }],
        ),
        VisualMotif::Fire => (
            "炽焰余烬",
            vec![
                CanvasElement::Glow {
                    x: 550.0,
                    y: 920.0,
                    r: 360.0,
                    color: "amber".into(),
                    opacity: 0.38,
                    dx: None,
                    dy: None,
                    scale: Some("1.0 + bass * 0.25".into()),
                },
                CanvasElement::Emitter {
                    shape: "dot".into(),
                    shape_path: None,
                    motion: "rise".into(),
                    count: 95,
                    size: 11.0,
                    speed: 1.6,
                    wind: 0.12,
                    color: "amber".into(),
                    opacity: 0.82,
                    glow: true,
                    area: "bottom".into(),
                },
            ],
        ),
        VisualMotif::Sunbeams => (
            "晨曦光束",
            vec![
                CanvasElement::Glow {
                    x: 840.0,
                    y: 120.0,
                    r: 380.0,
                    color: "gold".into(),
                    opacity: 0.36,
                    dx: None,
                    dy: None,
                    scale: Some("1.0 + energy * 0.15".into()),
                },
                CanvasElement::Line {
                    x1: 880.0,
                    y1: 0.0,
                    x2: 460.0,
                    y2: 960.0,
                    stroke: "gold".into(),
                    stroke_w: 14.0,
                    glow: true,
                    opacity: 0.16,
                    dx: Some("sin(time * 0.4) * 20".into()),
                    dy: None,
                },
                CanvasElement::Line {
                    x1: 960.0,
                    y1: 60.0,
                    x2: 680.0,
                    y2: 980.0,
                    stroke: "amber".into(),
                    stroke_w: 12.0,
                    glow: true,
                    opacity: 0.14,
                    dx: Some("cos(time * 0.35) * 18".into()),
                    dy: None,
                },
            ],
        ),
        VisualMotif::Lightning => (
            "雷电骤雨",
            vec![
                CanvasElement::Emitter {
                    shape: "streak".into(),
                    shape_path: None,
                    motion: "fall".into(),
                    count: 140,
                    size: 20.0,
                    speed: 2.8,
                    wind: -0.4,
                    color: "ice".into(),
                    opacity: 0.65,
                    glow: true,
                    area: "full".into(),
                },
                CanvasElement::Path {
                    d: "M 720 40 L 660 220 L 710 230 L 620 470".into(),
                    fill: None,
                    stroke: Some("white".into()),
                    stroke_w: 3.5,
                    glow: true,
                    opacity: 0.72,
                    dx: None,
                    dy: None,
                    scale: None,
                    rotate: None,
                },
            ],
        ),
        VisualMotif::Neon => (
            "霓虹光斑",
            vec![CanvasElement::Emitter {
                shape: "ring".into(),
                shape_path: None,
                motion: "drift".into(),
                count: 26,
                size: 42.0,
                speed: 0.45,
                wind: 0.05,
                color: "rose".into(),
                opacity: 0.48,
                glow: true,
                area: "bottom".into(),
            }],
        ),
        VisualMotif::Leaves => (
            "秋风落叶",
            vec![
                CanvasElement::Glow {
                    x: 720.0,
                    y: 420.0,
                    r: 300.0,
                    color: "amber".into(),
                    opacity: 0.24,
                    dx: None,
                    dy: None,
                    scale: Some("1.0 + energy * 0.14".into()),
                },
                CanvasElement::Emitter {
                    shape: "svg_path".into(),
                    shape_path: Some("M 0 -10 C 6 -4 8 4 0 11 C -8 4 -6 -4 0 -10 Z".into()),
                    motion: "fall".into(),
                    count: 42,
                    size: 24.0,
                    speed: 0.72,
                    wind: -0.55,
                    color: "amber".into(),
                    opacity: 0.78,
                    glow: true,
                    area: "full".into(),
                },
            ],
        ),
        VisualMotif::Lantern => (
            "暖灯街角",
            vec![
                CanvasElement::Glow {
                    x: 760.0,
                    y: 380.0,
                    r: 320.0,
                    color: "gold".into(),
                    opacity: 0.30,
                    dx: None,
                    dy: None,
                    scale: Some("1.0 + beat_env * 0.12".into()),
                },
                CanvasElement::Emitter {
                    shape: "svg_path".into(),
                    shape_path: Some("M -6 -9 L 6 -9 L 8 7 L -8 7 Z".into()),
                    motion: "rise".into(),
                    count: 24,
                    size: 22.0,
                    speed: 0.42,
                    wind: 0.06,
                    color: "gold".into(),
                    opacity: 0.74,
                    glow: true,
                    area: "full".into(),
                },
            ],
        ),
        VisualMotif::Ambient => return None,
    };

    Some((title, elements))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_svg_paper_boat_and_heart_bezier_paths() {
        // 标准 SVG 纸船折线 + 闭合路径
        let boat = parse_svg_path("M 350 650 L 500 540 L 650 650 L 590 710 L 410 710 Z");
        assert_eq!(boat.len(), 1);
        assert!(boat[0].closed);
        assert_eq!(boat[0].points.len(), 5);

        // 标准 SVG 贝塞尔爱心路径（带相对指令与三次贝塞尔）
        let heart = parse_svg_path("M 0 -4 C -5 -12 -14 -4 0 10 C 14 -4 5 -12 0 -4 Z");
        assert_eq!(heart.len(), 1);
        assert!(heart[0].closed);
        assert!(heart[0].points.len() >= 20);
    }

    #[test]
    fn sanitizer_blocks_malicious_expressions_and_caps_particles() {
        let dirty = vec![
            CanvasElement::Emitter {
                shape: "svg_path".into(),
                shape_path: Some("M -8 0 L 8 -4 L 2 4 Z".into()),
                motion: "drift".into(),
                count: 99999,
                size: 999.0,
                speed: 99.0,
                wind: 50.0,
                color: "javascript:alert(1)".into(),
                opacity: 5.0,
                glow: true,
                area: "full".into(),
            },
            CanvasElement::Glow {
                x: 500.0,
                y: 500.0,
                r: 200.0,
                color: "#FF6699".into(),
                opacity: 0.4,
                dx: Some("process.exit(1)".into()),
                dy: Some("sin(time) * 15".into()),
                scale: None,
            },
        ];
        let clean = sanitize_canvas_elements(dirty, 0);
        assert_eq!(clean.len(), 2);
        if let CanvasElement::Emitter { count, size, color, .. } = &clean[0] {
            assert_eq!(*count, 180);
            assert_eq!(*size, 56.0);
            assert_eq!(color, "accent");
        }
        if let CanvasElement::Glow { dx, dy, color, .. } = &clean[1] {
            assert!(dx.is_none());
            assert!(dy.is_some());
            assert_eq!(color, "#FF6699");
        }
    }
}
