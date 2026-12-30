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
    /// 电影级程序化光影氛围原语（新海诚/Apple Music/TeamLab 美学级别，彻底告别廉价简笔画！支持自由多层叠加组合）：
    /// `effect`: "rain_parallax" | "city_bokeh" | "mist_mountains" | "silk_waves" | "light_shafts" |
    ///           "ember_fire" | "bokeh_hearts" | "petals_3d" | "snow_bokeh" | "leaves_drift" |
    ///           "meteor_shower" | "water_shimmer" | "celestial_orb" | "lantern_glow"
    Atmosphere {
        #[serde(default = "default_effect")]
        effect: String,
        #[serde(default = "default_accent")]
        color: String,
        #[serde(default)]
        secondary_color: Option<String>,
        #[serde(default = "default_one_f32")]
        density: f32,
        #[serde(default = "default_speed")]
        speed: f32,
        #[serde(default)]
        wind: f32,
        #[serde(default = "default_atmo_opacity")]
        opacity: f32,
        #[serde(default = "default_area")]
        area: String,
    },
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
    /// 开放式自定义 HTML/CSS/SVG + Canvas2D 动态微场景（运行于严格 `sandbox="allow-scripts"` 孤立 iframe）：
    /// 无需改 Rust 代码即可无限适配任意新题材（赛博电车、深海水母、水墨游鱼、复古黑胶唱机、极光冰川等）！
    HtmlScene {
        /// 可选的声明式 HTML/SVG/CSS 片段（支持 CSS 动画、SVG 滤镜与主题 CSS 变量）
        #[serde(default)]
        html: String,
        /// 可选的 Canvas2D 每帧绘制函数体，签名 `(ctx, w, h, audio, t, theme, fx)`
        #[serde(default)]
        render_js: String,
        #[serde(default = "default_one_f32")]
        opacity: f32,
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
fn default_atmo_opacity() -> f32 { 0.78 }
fn default_effect() -> String { "city_bokeh".into() }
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

/// 绑定到一段歌词（`from_line..=to_line`）或整曲的电影级多图层艺术场景。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricVisualScene {
    pub from_line: usize,
    pub to_line: usize,
    #[serde(default)]
    pub title: String,
    /// 可选的 GPU WebGL2 氛围着色器世界（如 `"shinkai_sky"` / `"rainy_noir"` / `"xuan_ink"` / `"cosmos_nebula"` / `"neon_rain_city"` / `"ocean_caustics"` / `"aurora_borealis"` / `"ember_velvet"`）
    #[serde(default)]
    pub shader: Option<String>,
    /// 可选的本幕专属 OKLab 色板（唱到雨幕/晴天/月夜时丝滑动态变色，极致贴合歌词情绪起伏！）
    #[serde(default)]
    pub palette_id: Option<String>,
    #[serde(default)]
    pub elements: Vec<CanvasElement>,
    #[serde(default)]
    pub from_llm: bool,
}

/// 校验 GPU 氛围着色器白名单（8 套电影级 GLSL 着色器世界）。
pub fn sanitize_shader_name(raw: &str) -> Option<String> {
    let t = raw.trim().to_ascii_lowercase();
    match t.as_str() {
        "shinkai_sky" | "rainy_noir" | "xuan_ink" | "cosmos_nebula" | "neon_rain_city"
        | "ocean_caustics" | "aurora_borealis" | "ember_velvet" => Some(t),
        _ => None,
    }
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
                let clean_eff = match effect.trim().to_ascii_lowercase().as_str() {
                    // 14 套基础电影氛围原语
                    "rain_parallax" | "city_bokeh" | "mist_mountains" | "silk_waves"
                    | "light_shafts" | "ember_fire" | "bokeh_hearts" | "petals_3d"
                    | "snow_bokeh" | "leaves_drift" | "meteor_shower" | "water_shimmer"
                    | "celestial_orb" | "lantern_glow"
                    // 24 套 AAA 级精绘程序化主角与电影景观模块
                    | "wildflowers_meadow" | "tree_swing" | "rain_window" | "oil_umbrella"
                    | "rainbow_swallows" | "porcelain_vase" | "jiangnan_mist" | "swimming_koi"
                    | "sakura_bough" | "city_skyline" | "ocean_moonlight" | "sky_whale"
                    | "deep_jellyfish" | "butterfly_flock" | "heart_ribbon" | "clock_cosmos"
                    | "sky_lanterns" | "autumn_maple" | "snow_frost" | "lightning_storm"
                    | "firefly_forest" | "paper_boat" | "ferris_wheel" | "shinkai_clouds" => {
                        effect.trim().to_ascii_lowercase()
                    }
                    _ => "city_bokeh".into(),
                };
                let clean_area = match area.trim().to_ascii_lowercase().as_str() {
                    "full" | "top" | "bottom" | "right" | "center" => {
                        area.trim().to_ascii_lowercase()
                    }
                    _ => "full".into(),
                };
                out.push(CanvasElement::Atmosphere {
                    effect: clean_eff,
                    color: sanitize_color_token(&color),
                    secondary_color: secondary_color.map(|c| sanitize_color_token(&c)),
                    density: density.clamp(0.2, 1.5),
                    speed: speed.clamp(0.15, 2.5),
                    wind: wind.clamp(-1.5, 1.5),
                    opacity: opacity.clamp(0.10, 0.95),
                    area: clean_area,
                });
            }
            CanvasElement::HtmlScene {
                html,
                render_js,
                opacity,
            } => {
                let clean_html = sanitize_scene_html(&html);
                let clean_js = sanitize_scene_js(&render_js);
                if !clean_html.is_empty() || !clean_js.is_empty() {
                    out.push(CanvasElement::HtmlScene {
                        html: clean_html,
                        render_js: clean_js,
                        opacity: opacity.clamp(0.12, 1.0),
                    });
                }
            }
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

/// 纵深防御清洗开放式 `HtmlScene.html`（与浏览器 `iframe sandbox` + CSP 双重隔离）：
/// 仅允许纯声明式 HTML/SVG/CSS，拒绝脚本标签、事件处理器、外网 URL 与危险嵌套标签。
pub fn sanitize_scene_html(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 8192 {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    const BLOCKED: [&str; 16] = [
        "<script",
        "</script",
        "<iframe",
        "<object",
        "<embed",
        "<meta",
        "<base",
        "<link",
        "<form",
        "javascript:",
        "vbscript:",
        "onload=",
        "onerror=",
        "onclick=",
        "onmouseover=",
        "src=\"http",
    ];
    if BLOCKED.iter().any(|tok| lower.contains(tok)) {
        return String::new();
    }
    // 允许标准 SVG 命名空间，但拦截任意其他外网请求 URL
    let stripped_ns = lower
        .replace("http://www.w3.org/2000/svg", "")
        .replace("http://www.w3.org/1999/xlink", "");
    if stripped_ns.contains("http://")
        || stripped_ns.contains("https://")
        || stripped_ns.contains("ws://")
        || stripped_ns.contains("wss://")
        || stripped_ns.contains("file://")
    {
        return String::new();
    }
    trimmed.to_string()
}

/// 纵深防御清洗开放式 `HtmlScene.render_js`（在无同源权限、禁外网的沙盒 iframe 内执行）：
/// 拒绝任何试图访问网络、存储、父窗口、IPC 或动态求值的代码。
pub fn sanitize_scene_js(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 8192 {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    const BLOCKED: [&str; 22] = [
        "fetch(",
        "xmlhttprequest",
        "websocket",
        "eventsource",
        "navigator.sendbeacon",
        "import(",
        "importscripts",
        "window.parent",
        "window.top",
        "window.opener",
        "parent.postmessage",
        "top.postmessage",
        "ipc.postmessage",
        "document.cookie",
        "localstorage",
        "sessionstorage",
        "indexeddb",
        "eval(",
        "new function",
        "constructor.constructor",
        "http://",
        "https://",
    ];
    if BLOCKED.iter().any(|tok| lower.contains(tok)) {
        return String::new();
    }
    trimmed.to_string()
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

/// 0ms 本地可组合视觉引擎（覆盖全套 24 个 AAA 主角模块 + 8 套 GPU 着色器 + 动态色板）：
/// 在云端 DeepSeek 到达前、离线状态或余额不足时，仍能按歌词具体意象秒出“唱什么就画什么”的电影画面！
pub fn compose_offline_lyric_visual(
    line_idx: usize,
    line_text: &str,
    translation: Option<&str>,
) -> Option<LyricVisualScene> {
    let mut combined = line_text.to_lowercase();
    if let Some(tr) = translation {
        combined.push(' ');
        combined.push_str(&tr.to_lowercase());
    }

    // 1. 优先精确命中 15 类高辨识度电影级专属意象（唱到青花瓷/江南/锦鲤/小黄花/秋千/油纸伞/彩虹/大鱼/水母/摩天轮/时间/萤火虫/纸船秒出对应画卷！）
    if let Some(scene) = compose_hero_lyric_visual(line_idx, &combined) {
        return Some(scene);
    }

    // 2. 通用多意象语义组合保底（支持雨+爱、雪+灯笼等双意象叠加）
    let motifs = detect_lyric_motifs_multi(line_text, translation);
    if motifs.is_empty() {
        return None;
    }
    let mut titles: Vec<&str> = Vec::new();
    let mut elements: Vec<CanvasElement> = Vec::new();
    let mut shader: Option<String> = None;
    let mut palette_id: Option<String> = None;
    for (motif, _) in motifs {
        if let Some((t, sh, pal, mut els)) = offline_elements_for_motif(motif) {
            titles.push(t);
            if shader.is_none() {
                shader = Some(sh.to_string());
            }
            if palette_id.is_none() {
                palette_id = Some(pal.to_string());
            }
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
        shader,
        palette_id,
        elements,
        from_llm: false,
    })
}

fn has_any(text: &str, kws: &[&str]) -> bool {
    kws.iter().any(|k| text.contains(k))
}

fn compose_hero_lyric_visual(line_idx: usize, s: &str) -> Option<LyricVisualScene> {
    let mk = |title: &str, shader: &str, pal: &str, els: Vec<CanvasElement>| LyricVisualScene {
        from_line: line_idx,
        to_line: line_idx + 1,
        title: title.into(),
        shader: Some(shader.into()),
        palette_id: Some(pal.into()),
        elements: els,
        from_llm: false,
    };

    if has_any(s, &["青花", "素胚", "瓶身", "牡丹", "檀香", "瓷", "釉色", "porcelain"]) {
        return Some(mk(
            "素胚青花牡丹",
            "xuan_ink",
            "celadon_porcelain_light",
            vec![
                atmo("porcelain_vase", "primary", Some("secondary"), 1.0, 0.7, 0.0, 0.94, "right"),
                atmo("silk_waves", "secondary", Some("primary"), 0.75, 0.45, 0.0, 0.56, "full"),
            ],
        ));
    }
    if has_any(s, &["烟雨", "江南", "炊烟", "隔江", "古镇", "小桥", "乌篷船"]) {
        return Some(mk(
            "天青烟雨江南",
            "xuan_ink",
            "paper_sumi_light",
            vec![
                atmo("jiangnan_mist", "primary", Some("secondary"), 1.0, 0.65, 0.0, 0.92, "full"),
                atmo("rain_parallax", "ice", Some("secondary"), 0.85, 0.95, -0.18, 0.72, "full"),
            ],
        ));
    }
    if has_any(s, &["锦鲤", "游鱼", "荷塘", "碗底", "koi"]) {
        return Some(mk(
            "碗底青花锦鲤",
            "xuan_ink",
            "celadon_porcelain_light",
            vec![
                atmo("swimming_koi", "primary", Some("accent"), 1.0, 0.85, 0.0, 0.92, "right"),
                atmo("water_shimmer", "secondary", Some("ice"), 0.80, 0.65, 0.0, 0.52, "bottom"),
            ],
        ));
    }
    if has_any(s, &["小黄花", "野花", "花海", "草原", "向日葵", "wildflower", "meadow"]) {
        return Some(mk(
            "暖风小黄花海",
            "shinkai_sky",
            "amber_vinyl",
            vec![
                atmo("shinkai_clouds", "gold", Some("amber"), 0.90, 0.55, 0.08, 0.82, "top"),
                atmo("wildflowers_meadow", "gold", Some("amber"), 1.05, 0.90, 0.14, 0.94, "bottom"),
                atmo("light_shafts", "gold", Some("amber"), 0.80, 0.50, 0.0, 0.68, "top"),
            ],
        ));
    }
    if has_any(s, &["秋千", "童年", "树下", "swing"]) {
        return Some(mk(
            "童年微风秋千",
            "shinkai_sky",
            "amber_vinyl",
            vec![
                atmo("shinkai_clouds", "gold", Some("amber"), 0.85, 0.50, 0.08, 0.80, "top"),
                atmo("tree_swing", "gold", Some("amber"), 1.0, 0.90, 0.10, 0.92, "right"),
                atmo("wildflowers_meadow", "gold", Some("amber"), 0.85, 0.85, 0.12, 0.88, "bottom"),
            ],
        ));
    }
    if has_any(s, &["油纸伞", "雨伞", "撑伞", "暴雨", "雨渐渐", "雨大", "umbrella"]) {
        return Some(mk(
            "暴雨油纸伞",
            "rainy_noir",
            "midnight_indigo",
            vec![
                atmo("oil_umbrella", "amber", Some("gold"), 1.0, 1.0, -0.28, 0.95, "right"),
                atmo("rain_parallax", "ice", Some("cyan"), 1.15, 1.25, -0.32, 0.88, "full"),
                atmo("city_bokeh", "amber", Some("cyan"), 0.65, 0.38, 0.0, 0.58, "right"),
            ],
        ));
    }
    if has_any(s, &["放晴", "彩虹", "雨燕", "晴天", "rainbow"]) {
        return Some(mk(
            "放晴彩虹雨燕",
            "shinkai_sky",
            "copper_horizon",
            vec![
                atmo("shinkai_clouds", "gold", Some("rose"), 0.90, 0.55, 0.10, 0.84, "top"),
                atmo("rainbow_swallows", "gold", Some("ice"), 1.0, 0.90, 0.0, 0.92, "full"),
                atmo("light_shafts", "gold", Some("amber"), 0.85, 0.50, 0.0, 0.74, "top"),
            ],
        ));
    }
    if has_any(s, &["大鱼", "鲸", "鲲", "whale"]) {
        return Some(mk(
            "云海发光巨鲸",
            "ocean_caustics",
            "ocean_abyss",
            vec![
                atmo("sky_whale", "cyan", Some("ice"), 1.0, 0.85, 0.0, 0.94, "right"),
                atmo("ocean_moonlight", "ice", Some("cyan"), 0.90, 0.60, 0.0, 0.82, "full"),
            ],
        ));
    }
    if has_any(s, &["水母", "深海", "海底", "jellyfish"]) {
        return Some(mk(
            "深海发光水母",
            "ocean_caustics",
            "ocean_abyss",
            vec![
                atmo("deep_jellyfish", "cyan", Some("violet"), 1.0, 0.80, 0.0, 0.94, "right"),
                atmo("city_bokeh", "cyan", Some("ice"), 0.60, 0.35, 0.0, 0.45, "full"),
            ],
        ));
    }
    if has_any(s, &["摩天轮", "游乐园", "ferris"]) {
        return Some(mk(
            "夜色摩天轮",
            "ember_velvet",
            "velvet_dusk",
            vec![
                atmo("ferris_wheel", "amber", Some("rose"), 1.0, 0.75, 0.0, 0.94, "right"),
                atmo("city_bokeh", "gold", Some("rose"), 0.70, 0.35, 0.0, 0.56, "full"),
            ],
        ));
    }
    if has_any(s, &["纸船", "小船", "漂流", "paper boat"]) {
        return Some(mk(
            "月色折纸小船",
            "ocean_caustics",
            "jade_moonlight",
            vec![
                atmo("paper_boat", "ice", Some("gold"), 1.0, 0.75, 0.0, 0.92, "bottom"),
                atmo("ocean_moonlight", "gold", Some("ice"), 0.85, 0.55, 0.0, 0.80, "full"),
            ],
        ));
    }
    if has_any(s, &["萤火虫", "竹林", "夏夜", "森林", "firefl"]) {
        return Some(mk(
            "夏夜萤火竹林",
            "cosmos_nebula",
            "moss_shadow",
            vec![
                atmo("firefly_forest", "gold", Some("emerald"), 1.05, 0.85, 0.0, 0.94, "full"),
                atmo("city_bokeh", "gold", Some("emerald"), 0.55, 0.35, 0.0, 0.45, "right"),
            ],
        ));
    }
    if has_any(s, &["时间", "时钟", "齿轮", "沙漏", "倒转", "岁月", "clock", "hourglass"]) {
        return Some(mk(
            "星象时光齿轮",
            "cosmos_nebula",
            "film_teal_amber",
            vec![
                atmo("clock_cosmos", "gold", Some("cyan"), 1.0, 0.80, 0.0, 0.90, "right"),
                atmo("meteor_shower", "gold", Some("ice"), 0.75, 0.70, 0.0, 0.65, "full"),
            ],
        ));
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn atmo(
    effect: &str,
    color: &str,
    secondary: Option<&str>,
    density: f32,
    speed: f32,
    wind: f32,
    opacity: f32,
    area: &str,
) -> CanvasElement {
    CanvasElement::Atmosphere {
        effect: effect.into(),
        color: color.into(),
        secondary_color: secondary.map(String::from),
        density,
        speed,
        wind,
        opacity,
        area: area.into(),
    }
}

fn offline_elements_for_motif(
    motif: VisualMotif,
) -> Option<(&'static str, &'static str, &'static str, Vec<CanvasElement>)> {
    let (title, shader, pal, elements) = match motif {
        VisualMotif::Rain => (
            "烟雨微窗",
            "rainy_noir",
            "rain_slate_silver",
            vec![
                atmo("rain_parallax", "ice", Some("cyan"), 1.05, 1.15, -0.22, 0.88, "full"),
                atmo("rain_window", "ice", Some("amber"), 0.95, 0.95, -0.15, 0.85, "right"),
                atmo("city_bokeh", "amber", Some("cyan"), 0.60, 0.35, 0.0, 0.55, "right"),
            ],
        ),
        VisualMotif::Hearts => (
            "柔光心动",
            "ember_velvet",
            "rose_ash",
            vec![
                atmo("heart_ribbon", "rose", Some("gold"), 0.95, 0.75, 0.0, 0.90, "right"),
                atmo("bokeh_hearts", "rose", Some("gold"), 0.90, 0.65, 0.06, 0.84, "full"),
            ],
        ),
        VisualMotif::Snow => (
            "冬夜初雪",
            "aurora_borealis",
            "nordic_aurora",
            vec![
                atmo("snow_frost", "ice", Some("white"), 1.0, 0.78, -0.18, 0.88, "full"),
                atmo("city_bokeh", "gold", Some("ice"), 0.45, 0.30, 0.0, 0.45, "bottom"),
            ],
        ),
        VisualMotif::Petals => (
            "花瓣轻风",
            "shinkai_sky",
            "velvet_dusk",
            vec![
                atmo("sakura_bough", "sakura", Some("gold"), 0.95, 0.75, -0.25, 0.90, "right"),
                atmo("petals_3d", "sakura", Some("gold"), 0.95, 0.75, -0.32, 0.85, "full"),
            ],
        ),
        VisualMotif::Stars => (
            "星河流星",
            "cosmos_nebula",
            "midnight_indigo",
            vec![
                atmo("meteor_shower", "gold", Some("ice"), 1.05, 0.88, 0.0, 0.90, "full"),
                atmo("silk_waves", "cyan", Some("violet"), 0.80, 0.55, 0.0, 0.62, "top"),
            ],
        ),
        VisualMotif::Moon => (
            "清辉明月",
            "ocean_caustics",
            "jade_moonlight",
            vec![
                atmo("ocean_moonlight", "gold", Some("ice"), 1.0, 0.65, 0.0, 0.90, "full"),
                atmo("water_shimmer", "gold", Some("ice"), 0.85, 0.6, 0.0, 0.58, "bottom"),
            ],
        ),
        VisualMotif::Ocean => (
            "山海雾澜",
            "ocean_caustics",
            "ocean_abyss",
            vec![
                atmo("ocean_moonlight", "cyan", Some("ice"), 0.95, 0.6, 0.0, 0.86, "full"),
                atmo("mist_mountains", "primary", Some("cyan"), 0.90, 0.45, 0.0, 0.75, "bottom"),
            ],
        ),
        VisualMotif::Butterfly => (
            "流光蝶影",
            "cosmos_nebula",
            "plum_velour",
            vec![
                atmo("butterfly_flock", "cyan", Some("violet"), 0.95, 0.80, 0.0, 0.90, "full"),
                atmo("city_bokeh", "cyan", Some("violet"), 0.60, 0.42, 0.0, 0.50, "full"),
            ],
        ),
        VisualMotif::Fire => (
            "熔金余烬",
            "ember_velvet",
            "crimson_ember",
            vec![
                atmo("ember_fire", "amber", Some("rose"), 1.05, 1.08, 0.12, 0.90, "full"),
                atmo("city_bokeh", "amber", Some("gold"), 0.55, 0.45, 0.0, 0.50, "bottom"),
            ],
        ),
        VisualMotif::Sunbeams => (
            "晴空晨曦",
            "shinkai_sky",
            "amber_vinyl",
            vec![
                atmo("shinkai_clouds", "gold", Some("amber"), 0.95, 0.55, 0.12, 0.88, "full"),
                atmo("light_shafts", "gold", Some("amber"), 0.95, 0.55, 0.0, 0.82, "full"),
            ],
        ),
        VisualMotif::Lightning => (
            "骤雨雷鸣",
            "rainy_noir",
            "midnight_indigo",
            vec![
                atmo("lightning_storm", "ice", Some("violet"), 1.0, 1.2, -0.3, 0.90, "full"),
                atmo("rain_parallax", "ice", Some("violet"), 1.25, 1.45, -0.36, 0.88, "full"),
            ],
        ),
        VisualMotif::Neon => (
            "霓虹午夜",
            "neon_rain_city",
            "cyber_cobalt",
            vec![
                atmo("city_skyline", "rose", Some("cyan"), 1.0, 0.70, 0.0, 0.90, "bottom"),
                atmo("city_bokeh", "rose", Some("cyan"), 0.85, 0.45, 0.0, 0.72, "full"),
            ],
        ),
        VisualMotif::Leaves => (
            "秋风枫叶",
            "shinkai_sky",
            "copper_horizon",
            vec![
                atmo("autumn_maple", "amber", Some("rose"), 1.0, 0.80, -0.45, 0.90, "full"),
                atmo("light_shafts", "gold", Some("amber"), 0.65, 0.45, 0.0, 0.52, "top"),
            ],
        ),
        VisualMotif::Lantern => (
            "天灯暖夜",
            "ember_velvet",
            "obsidian_gold",
            vec![
                atmo("sky_lanterns", "amber", Some("gold"), 1.0, 0.62, 0.08, 0.90, "full"),
                atmo("city_bokeh", "gold", Some("amber"), 0.65, 0.35, 0.0, 0.52, "full"),
            ],
        ),
        VisualMotif::Ambient => return None,
    };

    Some((title, shader, pal, elements))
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

    #[test]
    fn html_scene_sanitizer_allows_svg_and_canvas_js_but_blocks_xss_and_network() {
        let valid_svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><circle cx="50" cy="50" r="40" fill="var(--accent)"/></svg>"#;
        assert!(!sanitize_scene_html(valid_svg).is_empty());
        assert!(sanitize_scene_html("<script>alert(1)</script>").is_empty());
        assert!(sanitize_scene_html("<img src=\"https://evil.example/a.png\">").is_empty());
        assert!(sanitize_scene_html("<div onclick=\"alert(1)\">x</div>").is_empty());

        let valid_js = "fx.glow(w * 0.6, h * 0.4, 180, theme.accent, 0.35 + audio.beat_env * 0.2);";
        assert!(!sanitize_scene_js(valid_js).is_empty());
        assert!(sanitize_scene_js("fetch('https://evil.example')").is_empty());
        assert!(sanitize_scene_js("window.parent.ipc.postMessage('x')").is_empty());
        assert!(sanitize_scene_js("document.cookie").is_empty());
    }

    #[test]
    fn aaa_hero_modules_and_gpu_shaders_pass_sanitizer() {
        for sh in [
            "shinkai_sky",
            "rainy_noir",
            "xuan_ink",
            "cosmos_nebula",
            "neon_rain_city",
            "ocean_caustics",
            "aurora_borealis",
            "ember_velvet",
        ] {
            assert_eq!(sanitize_shader_name(sh).as_deref(), Some(sh));
        }
        assert!(sanitize_shader_name("evil_shader").is_none());

        let heroes = [
            "wildflowers_meadow", "tree_swing", "rain_window", "oil_umbrella",
            "rainbow_swallows", "porcelain_vase", "jiangnan_mist", "swimming_koi",
            "sakura_bough", "city_skyline", "ocean_moonlight", "sky_whale",
            "deep_jellyfish", "butterfly_flock", "heart_ribbon", "clock_cosmos",
            "sky_lanterns", "autumn_maple", "snow_frost", "lightning_storm",
            "firefly_forest", "paper_boat", "ferris_wheel", "shinkai_clouds",
        ];
        for eff in heroes {
            let res = sanitize_canvas_elements(
                vec![atmo(eff, "gold", Some("ice"), 1.0, 1.0, 0.0, 0.9, "full")],
                0,
            );
            assert_eq!(res.len(), 1);
            match &res[0] {
                CanvasElement::Atmosphere { effect, .. } => assert_eq!(effect, eff),
                _ => panic!("expected Atmosphere"),
            }
        }

        // 验证 0ms 离线直出也能精准命中核心电影主角与对应着色器
        let v_vase = compose_offline_lyric_visual(0, "素胚勾勒出青花笔锋浓转淡", None).expect("vase");
        assert_eq!(v_vase.shader.as_deref(), Some("xuan_ink"));
        let v_whale = compose_offline_lyric_visual(2, "大鱼在梦境的缝隙里游过", None).expect("whale");
        assert_eq!(v_whale.shader.as_deref(), Some("ocean_caustics"));
        let v_umbrella = compose_offline_lyric_visual(7, "但偏偏 雨渐渐 大到我看你不见", None).expect("umbrella");
        assert_eq!(v_umbrella.shader.as_deref(), Some("rainy_noir"));
    }
}
