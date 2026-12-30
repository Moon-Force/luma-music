//! SceneScript v2.2 场景协议、三类参数注册表、Runtime Sanitizer、版本迁移、
//! 流式 NDJSON 协调器（State-Preserving Reconciler）与 Seek 无状态时间轴求值。

use crate::analyzer::TrackAnalysis;
use crate::canvas::{sanitize_canvas_elements, sanitize_shader_name, CanvasElement, LyricVisualScene};
use crate::dsp::SignalSnapshot;
use crate::lyrics::LyricsDoc;
use crate::motif::VisualMotif;
use crate::palettes::{find_palette, palette_by_mood, SurfaceMode};
use crate::vm::CompiledExpr;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const SCENE_SCRIPT_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageLayout {
    #[default]
    GalleryCenter,
    EditorialLeft,
    MinimalBottom,
    PoeticVertical,
}

impl StageLayout {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GalleryCenter => "gallery_center",
            Self::EditorialLeft => "editorial_left",
            Self::MinimalBottom => "minimal_bottom",
            Self::PoeticVertical => "poetic_vertical",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlendMode {
    Normal,
    Alpha,
    Screen,
    Add,
    Multiply,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CueAction {
    Burst,
    Ripple,
    EchoWord,
    PalettePulse,
    CameraDrift,
    LyricAccent,
    /// 歌词语义具象意象画面（下雨/爱心/飘雪/花瓣/流星/焰火/海浪/明月/雷电/晨光/蝶翼/霓虹）
    Motif,
}

impl CueAction {
    pub fn cooldown_beats(self) -> u32 {
        match self {
            Self::Burst | Self::Ripple => 2,
            Self::EchoWord | Self::PalettePulse | Self::Motif => 4,
            Self::CameraDrift => 8,
            Self::LyricAccent => 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParamValue {
    Number(f32),
    Expr(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaletteSpec {
    pub id: String,
    #[serde(default)]
    pub lightness_shift: f32,
    #[serde(default)]
    pub temperature_shift: f32,
    #[serde(default = "default_one")]
    pub accent_chroma_scale: f32,
}

fn default_one() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneTheme {
    pub surface_mode: SurfaceMode,
    #[serde(default)]
    pub stage_layout: StageLayout,
    #[serde(default)]
    pub mood: Vec<String>,
    pub palette: PaletteSpec,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BaseLayer {
    pub id: String,
    #[serde(rename = "type")]
    pub layer_type: String,
    pub blend: BlendMode,
    pub opacity: f32,
    #[serde(default)]
    pub init: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub params: BTreeMap<String, ParamValue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransitionSpec {
    pub kind: String, // "crossfade" | "beat_cut"
    pub beats: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineSegment {
    pub segment: String,
    #[serde(default)]
    pub overrides: BTreeMap<String, ParamValue>,
    pub transition: TransitionSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CueAnchor {
    pub line: Option<usize>,
    #[serde(default)]
    pub word: String,
    #[serde(default)]
    pub beat_offset: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneCue {
    pub anchor: CueAnchor,
    pub action: CueAction,
    pub layer: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub motif: String,
    pub strength: f32,
    pub duration_beats: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneScript {
    pub version: u32,
    pub source: String,
    pub theme: SceneTheme,
    pub base_layers: Vec<BaseLayer>,
    #[serde(default)]
    pub timeline: Vec<TimelineSegment>,
    #[serde(default)]
    pub cues: Vec<SceneCue>,
    /// OpenAI Intelligent UI 开放式逐句/整曲可组合矢量艺术场景（SVG Path + 自定义发射器 + 响应式群组）
    #[serde(default)]
    pub lyric_visuals: Vec<LyricVisualScene>,
}

/// 专辑级视觉统一主题（缓存于 albums/<album_key>.json）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlbumTheme {
    pub album_key: String,
    pub surface_mode: SurfaceMode,
    pub palette_id: String,
    pub stage_layout: StageLayout,
    pub preferred_bg: String,
    pub preferred_fg: String,
    pub mood: Vec<String>,
}

impl AlbumTheme {
    /// 从首曲已通过校验的 `SceneScript` 零额外 LLM 调用派生专辑主题，避免阻塞性额外请求。
    pub fn from_scene(album_key: String, scene: &SceneScript) -> Self {
        let preferred_bg = scene
            .base_layers
            .iter()
            .find(|l| l.id == "bg")
            .or_else(|| scene.base_layers.first())
            .map(|l| l.layer_type.clone())
            .unwrap_or_else(|| "aurora_field".to_string());
        let preferred_fg = scene
            .base_layers
            .iter()
            .find(|l| l.id == "main")
            .or_else(|| scene.base_layers.get(1))
            .map(|l| l.layer_type.clone())
            .unwrap_or_else(|| "halo_ring".to_string());
        let mut mood: Vec<String> = scene
            .theme
            .mood
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .take(3)
            .collect();
        mood.sort();
        mood.dedup();
        Self {
            album_key,
            surface_mode: scene.theme.surface_mode,
            palette_id: scene.theme.palette.id.clone(),
            stage_layout: scene.theme.stage_layout,
            preferred_bg,
            preferred_fg,
            mood,
        }
    }
}

/// 流式 NDJSON 单行指令（与 DeepSeek Flash 输出一一对应）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum StreamOp {
    Theme {
        #[serde(default = "default_ver")]
        version: u32,
        #[serde(default)]
        surface_mode: Option<SurfaceMode>,
        #[serde(default)]
        stage_layout: Option<StageLayout>,
        #[serde(default)]
        mood: Vec<String>,
        palette: PaletteSpec,
        #[serde(default)]
        rationale: String,
        #[serde(default)]
        style_anchor: String,
    },
    Layers {
        base_layers: Vec<serde_json::Value>,
    },
    Segment {
        segment: String,
        #[serde(default)]
        overrides: BTreeMap<String, serde_json::Value>,
        #[serde(default)]
        transition: Option<serde_json::Value>,
    },
    Cue {
        anchor: CueAnchor,
        action: String,
        #[serde(default)]
        layer: String,
        #[serde(default)]
        text: String,
        #[serde(default)]
        motif: String,
        #[serde(default = "default_strength")]
        strength: f32,
        #[serde(default = "default_dur_beats")]
        duration_beats: u32,
    },
    /// 开放式可组合视觉构图指令：LLM 用 GPU 电影着色器 + 38 套精绘主角原语 + 本幕专属色板为当前歌词分镜现场作画。
    LyricVisual {
        #[serde(default)]
        from_line: usize,
        #[serde(default)]
        to_line: Option<usize>,
        #[serde(default)]
        title: String,
        #[serde(default)]
        brief: String,
        #[serde(default)]
        shader: Option<String>,
        #[serde(default)]
        palette_id: Option<String>,
        #[serde(default)]
        elements: Vec<CanvasElement>,
    },
    /// 渐进式流式增量补丁：把重型 `html_scene`（Canvas2D/SVG）作为独立后续行叠加到已呈现的氛围分镜上，
    /// 让首层氛围在 ~0.6s 立即动起来，~1.3s 定制主体平滑淡入，彻底消除首帧阻塞！
    VisualPatch {
        #[serde(default)]
        from_line: usize,
        #[serde(default)]
        to_line: Option<usize>,
        #[serde(default)]
        elements: Vec<CanvasElement>,
    },
}

fn default_ver() -> u32 {
    SCENE_SCRIPT_VERSION
}
fn default_strength() -> f32 {
    0.7
}
fn default_dur_beats() -> u32 {
    4
}

pub const BG_PRIMITIVES: [&str; 3] = ["aurora_field", "ink_bleed", "prism_gradient"];
pub const FG_PRIMITIVES: [&str; 5] = [
    "halo_ring",
    "orbital_lines",
    "particle_drift",
    "starfield_depth",
    "silk_ribbon",
];

pub fn is_bg_primitive(t: &str) -> bool {
    BG_PRIMITIVES.contains(&t)
}
pub fn is_fg_primitive(t: &str) -> bool {
    FG_PRIMITIVES.contains(&t)
}
pub fn supports_light_surface(t: &str) -> bool {
    matches!(
        t,
        "ink_bleed" | "prism_gradient" | "halo_ring" | "orbital_lines" | "particle_drift" | "silk_ribbon"
    )
}

/// 帧型参数安全范围表（同时提供 Zero-Prop Aesthetic Defaults，零参数即高级）。
pub fn param_bounds_and_default(layer_type: &str, param: &str) -> Option<(f32, f32, &'static str)> {
    match (layer_type, param) {
        ("aurora_field", "speed") => Some((0.02, 2.0, "0.14 + energy * 0.20")),
        ("aurora_field", "turbulence") => Some((0.05, 2.0, "0.30 + mid * 0.50")),
        ("aurora_field", "brightness") => Some((0.15, 1.5, "0.48 + rms * 0.48")),
        ("ink_bleed", "speed") => Some((0.01, 1.5, "0.08 + energy * 0.14")),
        ("ink_bleed", "turbulence") => Some((0.05, 2.0, "0.35 + mid * 0.45")),
        ("ink_bleed", "brightness") => Some((0.15, 1.5, "0.52 + rms * 0.35")),
        ("prism_gradient", "speed") => Some((0.01, 1.8, "0.12 + energy * 0.22")),
        ("prism_gradient", "angle") => Some((-std::f32::consts::PI, std::f32::consts::PI, "0.55 + centroid * 0.60")),
        ("prism_gradient", "brightness") => Some((0.15, 1.5, "0.55 + rms * 0.45")),
        ("halo_ring", "radius") => Some((0.10, 0.55, "0.25 + beat_env * 0.035 + bass * 0.025")),
        ("halo_ring", "thickness") => Some((0.2, 3.0, "1.0 + beat_env * 0.4")),
        ("halo_ring", "glow") => Some((0.1, 2.0, "0.45 + beat_env * 0.65")),
        ("orbital_lines", "speed") => Some((0.05, 2.5, "0.22 + energy * 0.45")),
        ("orbital_lines", "spread") => Some((0.2, 2.0, "0.65 + mid * 0.45")),
        ("orbital_lines", "glow") => Some((0.1, 2.0, "0.55 + energy * 0.55")),
        ("particle_drift", "active_ratio") => Some((0.05, 1.0, "0.35 + energy * 0.60")),
        ("particle_drift", "size") => Some((0.5, 4.0, "1.4 + beat_env * 1.4")),
        ("particle_drift", "swirl") => Some((0.05, 3.0, "0.45 + mid * 0.85")),
        ("particle_drift", "hue_shift") => Some((-0.5, 0.5, "key_major * 0.15")),
        ("starfield_depth", "speed") => Some((0.05, 2.5, "0.18 + energy * 0.45")),
        ("starfield_depth", "density") => Some((0.1, 1.0, "0.45 + energy * 0.45")),
        ("starfield_depth", "glow") => Some((0.1, 2.0, "0.50 + high * 0.55")),
        ("silk_ribbon", "amplitude") => Some((0.1, 2.0, "0.55 + bass * 0.75")),
        ("silk_ribbon", "frequency") => Some((0.5, 4.0, "1.6 + mid * 0.8")),
        ("silk_ribbon", "glow") => Some((0.1, 2.0, "0.50 + rms * 0.55")),
        _ => None,
    }
}

/// 校验上下文（供 Sanitizer 验证锚点、歌词原文与节拍置信度）。
pub struct SanitizeContext<'a> {
    pub valid_segments: HashSet<String>,
    pub clean_lyrics: HashMap<usize, &'a str>,
    pub beat_confidence: f32,
    pub max_particle_capacity: u32,
    pub prefer_surface: Option<SurfaceMode>,
}

impl<'a> SanitizeContext<'a> {
    pub fn from_track(analysis: &TrackAnalysis, lyrics: &'a LyricsDoc, max_cap: u32) -> Self {
        let valid_segments = analysis.segments.iter().map(|s| s.id.clone()).collect();
        let clean_lyrics = lyrics
            .clean_lines_for_llm()
            .into_iter()
            .map(|(i, _, txt)| (i, txt))
            .collect();
        Self {
            valid_segments,
            clean_lyrics,
            beat_confidence: analysis.beat_confidence,
            max_particle_capacity: max_cap,
            prefer_surface: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct SanitizeReport {
    pub accepted_ops: usize,
    pub dropped_ops: usize,
    pub notes: Vec<String>,
}

/// 状态保持协调器（参考 OpenAI Intelligent UI Reconciler）：
/// 流式 NDJSON 逐行到达时做 Diff & Patch，保留图层身份、物理状态与用户覆盖，同时执行严格白名单校验。
pub struct SceneReconciler {
    pub scene: SceneScript,
    pub report: SanitizeReport,
    compiled_cache: HashMap<String, CompiledExpr>,
}

impl SceneReconciler {
    pub fn new(baseline: SceneScript) -> Self {
        let mut r = Self {
            scene: baseline,
            report: SanitizeReport::default(),
            compiled_cache: HashMap::new(),
        };
        r.recompile_all();
        r
    }

    /// 解析并应用单行 NDJSON 流式指令；畸形行安全忽略不中断流。
    pub fn apply_ndjson_line(&mut self, line: &str, ctx: &SanitizeContext<'_>) -> bool {
        let s = line.trim();
        if s.is_empty() || s.starts_with("```") {
            return false;
        }
        let parsed: StreamOp = match serde_json::from_str(s) {
            Ok(v) => v,
            Err(e) => {
                self.report.dropped_ops += 1;
                self.report.notes.push(format!("JSON 解析失败: {e}"));
                return false;
            }
        };
        self.apply_op(parsed, ctx)
    }

    pub fn apply_op(&mut self, op: StreamOp, ctx: &SanitizeContext<'_>) -> bool {
        match op {
            StreamOp::Theme {
                surface_mode,
                stage_layout,
                mood,
                palette,
                rationale,
                ..
            } => {
                let pal = find_palette(&palette.id).unwrap_or_else(|| {
                    let want_light = ctx.prefer_surface == Some(SurfaceMode::Light)
                        || surface_mode == Some(SurfaceMode::Light);
                    self.report.notes.push(format!("未知色板 {}，按 mood 回退", palette.id));
                    palette_by_mood(&mood, want_light)
                });
                let surface = pal.surface;
                self.scene.source = "LLM Director (Streaming NDJSON)".to_string();
                self.scene.theme = SceneTheme {
                    surface_mode: surface,
                    stage_layout: stage_layout.unwrap_or(StageLayout::GalleryCenter),
                    mood: mood.into_iter().take(4).collect(),
                    rationale: rationale.chars().take(48).collect(),
                    palette: PaletteSpec {
                        id: pal.id.to_string(),
                        lightness_shift: palette.lightness_shift.clamp(-0.15, 0.15),
                        temperature_shift: palette.temperature_shift.clamp(-0.15, 0.15),
                        accent_chroma_scale: palette.accent_chroma_scale.clamp(0.5, 1.25),
                    },
                };
                // 若切到浅色纸感模式，自动过滤不兼容的暗底发光原语
                if surface == SurfaceMode::Light {
                    self.enforce_light_polarity();
                }
                self.report.accepted_ops += 1;
                true
            }
            StreamOp::Layers { base_layers } => {
                let mut bg: Option<BaseLayer> = None;
                let mut fgs: Vec<BaseLayer> = Vec::new();
                let is_light = self.scene.theme.surface_mode == SurfaceMode::Light;

                for val in base_layers {
                    let Some(obj) = val.as_object() else { continue };
                    let ltype = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    if !is_bg_primitive(ltype) && !is_fg_primitive(ltype) {
                        self.report.notes.push(format!("拒绝未知原语 {ltype}"));
                        continue;
                    }
                    if is_light && !supports_light_surface(ltype) {
                        self.report.notes.push(format!("浅色模式禁用暗底发光原语 {ltype}"));
                        continue;
                    }
                    let id_raw = obj.get("id").and_then(|v| v.as_str()).unwrap_or(ltype);
                    let id: String = id_raw
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .take(24)
                        .collect();
                    let id = if id.is_empty() { ltype.to_string() } else { id };

                    let blend = match obj.get("blend").and_then(|v| v.as_str()) {
                        Some("normal") => BlendMode::Normal,
                        Some("alpha") => BlendMode::Alpha,
                        Some("screen") => BlendMode::Screen,
                        Some("add") => BlendMode::Add,
                        Some("multiply") => BlendMode::Multiply,
                        _ => {
                            if is_bg_primitive(ltype) {
                                BlendMode::Normal
                            } else if is_light {
                                BlendMode::Multiply
                            } else {
                                BlendMode::Screen
                            }
                        }
                    };
                    let opacity = obj
                        .get("opacity")
                        .and_then(|v| v.as_f64())
                        .map(|v| (v as f32).clamp(0.1, 1.0))
                        .unwrap_or(if is_bg_primitive(ltype) { 1.0 } else { 0.85 });

                    // 结构型 init（不可使用表达式，硬上限保护）
                    let mut init_clean = BTreeMap::new();
                    if let Some(init_obj) = obj.get("init").and_then(|v| v.as_object()) {
                        if ltype == "particle_drift" {
                            let fm = init_obj
                                .get("force_mode")
                                .and_then(|v| v.as_str())
                                .filter(|s| matches!(*s, "curl" | "embers" | "rain"))
                                .unwrap_or("curl");
                            init_clean.insert("force_mode".into(), serde_json::json!(fm));
                            let cap = init_obj
                                .get("capacity")
                                .and_then(|v| v.as_u64())
                                .map(|c| (c as u32).clamp(128, ctx.max_particle_capacity))
                                .unwrap_or(ctx.max_particle_capacity.min(4000));
                            init_clean.insert("capacity".into(), serde_json::json!(cap));
                        }
                    }

                    // 帧型 params（逐条走 Binding VM 编译检验）
                    let mut params_clean = BTreeMap::new();
                    if let Some(p_obj) = obj.get("params").and_then(|v| v.as_object()) {
                        for (k, v) in p_obj {
                            if let Some((lo, hi, _)) = param_bounds_and_default(ltype, k) {
                                if let Some(pv) = self.sanitize_param_val(v, lo, hi) {
                                    params_clean.insert(k.clone(), pv);
                                }
                            } else {
                                self.report.notes.push(format!("忽略非法参数 {ltype}.{k}"));
                            }
                        }
                    }

                    let layer = BaseLayer {
                        id,
                        layer_type: ltype.to_string(),
                        blend,
                        opacity,
                        init: init_clean,
                        params: params_clean,
                    };
                    if is_bg_primitive(ltype) {
                        if bg.is_none() {
                            bg = Some(layer);
                        } else {
                            self.report.notes.push(format!("去重多余背景原语 {ltype}"));
                        }
                    } else if fgs.len() < 2 {
                        fgs.push(layer);
                    }
                }

                let bg_final = bg.unwrap_or_else(|| BaseLayer {
                    id: "bg".to_string(),
                    layer_type: if is_light { "ink_bleed" } else { "aurora_field" }.to_string(),
                    blend: BlendMode::Normal,
                    opacity: 1.0,
                    init: BTreeMap::new(),
                    params: BTreeMap::new(),
                });
                let mut next_layers = vec![bg_final];
                next_layers.extend(fgs);
                self.scene.base_layers = next_layers;
                self.recompile_all();
                self.report.accepted_ops += 1;
                true
            }
            StreamOp::Segment {
                segment,
                overrides,
                transition,
            } => {
                if !ctx.valid_segments.is_empty() && !ctx.valid_segments.contains(&segment) {
                    self.report.dropped_ops += 1;
                    self.report.notes.push(format!("丢弃不存在的段落锚点 {segment}"));
                    return false;
                }
                let mut ov_clean = BTreeMap::new();
                for (key, val) in overrides {
                    if let Some((lid, pname)) = key.split_once('.') {
                        if let Some(layer_type) = self
                            .scene
                            .base_layers
                            .iter()
                            .find(|l| l.id == lid)
                            .map(|l| l.layer_type.clone())
                        {
                            if let Some((lo, hi, _)) = param_bounds_and_default(&layer_type, pname) {
                                if let Some(pv) = self.sanitize_param_val(&val, lo, hi) {
                                    ov_clean.insert(key, pv);
                                }
                            }
                        }
                    }
                }
                let mut kind = transition
                    .as_ref()
                    .and_then(|t| t.get("kind"))
                    .and_then(|v| v.as_str())
                    .filter(|s| matches!(*s, "crossfade" | "beat_cut"))
                    .unwrap_or("crossfade")
                    .to_string();
                if ctx.beat_confidence < 0.40 && kind == "beat_cut" {
                    kind = "crossfade".to_string();
                    self.report.notes.push("低节拍置信度: beat_cut -> crossfade".into());
                }
                let beats = transition
                    .as_ref()
                    .and_then(|t| t.get("beats"))
                    .and_then(|v| v.as_u64())
                    .map(|b| (b as u32).clamp(1, 16))
                    .unwrap_or(4);

                let seg = TimelineSegment {
                    segment: segment.clone(),
                    overrides: ov_clean,
                    transition: TransitionSpec { kind, beats },
                };
                if let Some(existing) = self.scene.timeline.iter_mut().find(|s| s.segment == segment) {
                    *existing = seg;
                } else {
                    self.scene.timeline.push(seg);
                }
                self.recompile_all();
                self.report.accepted_ops += 1;
                true
            }
            StreamOp::Cue {
                anchor,
                action,
                layer,
                text,
                motif,
                strength,
                duration_beats,
            } => {
                let Some(act) = parse_cue_action(&action) else {
                    self.report.dropped_ops += 1;
                    self.report.notes.push(format!("拒绝非法动作 {action}"));
                    return false;
                };
                if let Some(line_idx) = anchor.line {
                    if !ctx.clean_lyrics.is_empty() && !ctx.clean_lyrics.contains_key(&line_idx) {
                        self.report.dropped_ops += 1;
                        self.report
                            .notes
                            .push(format!("丢弃越界或制作人员歌词行锚点 L{line_idx}"));
                        return false;
                    }
                }
                let clean_text: String = text.trim().chars().take(14).collect();
                let clean_motif = if act == CueAction::Motif {
                    let candidate = if !motif.trim().is_empty() {
                        motif.as_str()
                    } else {
                        clean_text.as_str()
                    };
                    match VisualMotif::from_str_id(candidate) {
                        Some(m) => m.id().to_string(),
                        None => {
                            self.report.dropped_ops += 1;
                            self.report.notes.push(format!("拒绝未知意象 motif '{candidate}'"));
                            return false;
                        }
                    }
                } else {
                    String::new()
                };
                if act == CueAction::EchoWord {
                    if clean_text.is_empty() {
                        self.report.dropped_ops += 1;
                        return false;
                    }
                    // 红队护栏：echo_word 必须出自对应歌词原文，禁止模型捏造无关或注入文案
                    if let Some(line_idx) = anchor.line {
                        if let Some(orig_line) = ctx.clean_lyrics.get(&line_idx) {
                            if !orig_line.to_lowercase().contains(&clean_text.to_lowercase()) {
                                self.report.dropped_ops += 1;
                                self.report
                                    .notes
                                    .push(format!("拦截非原文 echo_word '{clean_text}'"));
                                return false;
                            }
                        }
                    }
                }

                let clean_layer = if self.scene.base_layers.iter().any(|l| l.id == layer) {
                    layer
                } else {
                    self.scene
                        .base_layers
                        .get(1)
                        .or_else(|| self.scene.base_layers.first())
                        .map(|l| l.id.clone())
                        .unwrap_or_else(|| "bg".to_string())
                };

                self.scene.cues.push(SceneCue {
                    anchor: CueAnchor {
                        line: anchor.line,
                        word: anchor.word.chars().take(16).collect(),
                        beat_offset: anchor.beat_offset.clamp(-4, 4),
                    },
                    action: act,
                    layer: clean_layer,
                    text: clean_text,
                    motif: clean_motif,
                    strength: if strength.is_finite() {
                        strength.clamp(0.1, 1.0)
                    } else {
                        0.7
                    },
                    duration_beats: duration_beats.clamp(1, 24),
                });
                self.report.accepted_ops += 1;
                true
            }
            StreamOp::LyricVisual {
                from_line,
                to_line,
                title,
                shader,
                palette_id,
                elements,
                ..
            } => {
                let clean_elems = sanitize_canvas_elements(elements, 0);
                if clean_elems.is_empty() {
                    self.report.dropped_ops += 1;
                    self.report.notes.push("丢弃空的 lyric_visual 构图".into());
                    return false;
                }
                let end_line = to_line.unwrap_or(from_line + 1).max(from_line);
                let clean_title: String = title.trim().chars().take(18).collect();
                let clean_shader = shader.as_deref().and_then(sanitize_shader_name);
                let clean_palette = palette_id
                    .as_deref()
                    .and_then(find_palette)
                    .filter(|p| ctx.prefer_surface.map(|pref| p.surface == pref).unwrap_or(true))
                    .map(|p| p.id.to_string());
                let vis = LyricVisualScene {
                    from_line,
                    to_line: end_line,
                    title: if clean_title.is_empty() {
                        "AI 现场绘景".into()
                    } else {
                        clean_title
                    },
                    shader: clean_shader,
                    palette_id: clean_palette,
                    elements: clean_elems,
                    from_llm: true,
                };
                if let Some(pos) = self
                    .scene
                    .lyric_visuals
                    .iter()
                    .position(|v| v.from_line == vis.from_line && v.to_line == vis.to_line)
                {
                    self.scene.lyric_visuals[pos] = vis;
                } else {
                    self.scene.lyric_visuals.push(vis);
                }
                self.report.accepted_ops += 1;
                true
            }
            StreamOp::VisualPatch {
                from_line,
                to_line,
                elements,
            } => {
                let clean_elems = sanitize_canvas_elements(elements, 0);
                if clean_elems.is_empty() {
                    self.report.dropped_ops += 1;
                    self.report.notes.push("丢弃空的 visual_patch 补丁".into());
                    return false;
                }
                let end_line = to_line.unwrap_or(from_line + 1).max(from_line);
                let target_pos = self
                    .scene
                    .lyric_visuals
                    .iter()
                    .position(|v| v.from_line == from_line && v.to_line == end_line)
                    .or_else(|| {
                        self.scene
                            .lyric_visuals
                            .iter()
                            .position(|v| v.from_line <= from_line && from_line <= v.to_line)
                    })
                    .or_else(|| self.scene.lyric_visuals.len().checked_sub(1));

                if let Some(pos) = target_pos {
                    let existing = &mut self.scene.lyric_visuals[pos];
                    for el in clean_elems {
                        if existing.elements.len() < 18 {
                            existing.elements.push(el);
                        }
                    }
                } else {
                    self.scene.lyric_visuals.push(LyricVisualScene {
                        from_line,
                        to_line: end_line,
                        title: "AI 定制画境".into(),
                        shader: None,
                        palette_id: None,
                        elements: clean_elems,
                        from_llm: true,
                    });
                }
                self.report.accepted_ops += 1;
                true
            }
        }
    }

    fn enforce_light_polarity(&mut self) {
        for layer in &mut self.scene.base_layers {
            if layer.layer_type == "aurora_field" {
                layer.layer_type = "ink_bleed".to_string();
            }
            if layer.layer_type == "starfield_depth" {
                layer.layer_type = "silk_ribbon".to_string();
            }
        }
    }

    fn sanitize_param_val(&mut self, val: &serde_json::Value, lo: f32, hi: f32) -> Option<ParamValue> {
        if let Some(n) = val.as_f64() {
            let f = n as f32;
            if f.is_finite() {
                return Some(ParamValue::Number(f.clamp(lo, hi)));
            }
            return None;
        }
        if let Some(s) = val.as_str() {
            match CompiledExpr::compile(s) {
                Ok(_) => return Some(ParamValue::Expr(s.to_string())),
                Err(e) => {
                    self.report.notes.push(format!("非法表达式 '{s}': {e}"));
                    return None;
                }
            }
        }
        None
    }

    fn recompile_all(&mut self) {
        self.compiled_cache.clear();
        for layer in &self.scene.base_layers {
            for (k, v) in &layer.params {
                if let ParamValue::Expr(s) = v {
                    if let Ok(c) = CompiledExpr::compile(s) {
                        self.compiled_cache.insert(format!("base:{}.{}", layer.id, k), c);
                    }
                }
            }
        }
        for seg in &self.scene.timeline {
            for (k, v) in &seg.overrides {
                if let ParamValue::Expr(s) = v {
                    if let Ok(c) = CompiledExpr::compile(s) {
                        self.compiled_cache.insert(format!("seg:{}:{}", seg.segment, k), c);
                    }
                }
            }
        }
    }

    /// Seek 无状态求值：给定当前段落 ID 与信号快照，直接求得任意图层参数的最终值（自带强默认回退）。
    #[allow(clippy::too_many_arguments)]
    pub fn eval_param(
        &self,
        segment_id: &str,
        layer_id: &str,
        layer_type: &str,
        param: &str,
        sig: &SignalSnapshot,
        time: f32,
        dt: f32,
    ) -> f32 {
        let (lo, hi, default_expr) =
            param_bounds_and_default(layer_type, param).unwrap_or((0.0, 2.0, "0.5"));
        let default_val = CompiledExpr::compile(default_expr)
            .map(|c| c.eval(sig, time, dt, 0.5, lo, hi))
            .unwrap_or(0.5);

        let full_key = format!("{layer_id}.{param}");
        // 1. 当前段落声明式 override 优先（离开该段自动回到 base_layers）
        if let Some(seg) = self.scene.timeline.iter().find(|s| s.segment == segment_id) {
            if let Some(pv) = seg.overrides.get(&full_key) {
                return match pv {
                    ParamValue::Number(n) => n.clamp(lo, hi),
                    ParamValue::Expr(_) => self
                        .compiled_cache
                        .get(&format!("seg:{segment_id}:{full_key}"))
                        .map(|c| c.eval(sig, time, dt, default_val, lo, hi))
                        .unwrap_or(default_val),
                };
            }
        }
        // 2. 图层 base_layers 参数
        if let Some(layer) = self.scene.base_layers.iter().find(|l| l.id == layer_id) {
            if let Some(pv) = layer.params.get(param) {
                return match pv {
                    ParamValue::Number(n) => n.clamp(lo, hi),
                    ParamValue::Expr(_) => self
                        .compiled_cache
                        .get(&format!("base:{full_key}"))
                        .map(|c| c.eval(sig, time, dt, default_val, lo, hi))
                        .unwrap_or(default_val),
                };
            }
        }
        // 3. Zero-Prop Aesthetic Default
        default_val
    }
}

fn parse_cue_action(s: &str) -> Option<CueAction> {
    match s {
        "burst" => Some(CueAction::Burst),
        "ripple" => Some(CueAction::Ripple),
        "echo_word" => Some(CueAction::EchoWord),
        "palette_pulse" => Some(CueAction::PalettePulse),
        "camera_drift" => Some(CueAction::CameraDrift),
        "lyric_accent" => Some(CueAction::LyricAccent),
        "motif" => Some(CueAction::Motif),
        _ => None,
    }
}

/// 向上兼容版本迁移（未来 v2 -> v3 时保证用户已有曲库场景缓存永不作废）。
pub fn migrate_scene_if_needed(mut scene: SceneScript) -> SceneScript {
    if scene.version < SCENE_SCRIPT_VERSION {
        scene.version = SCENE_SCRIPT_VERSION;
    }
    scene
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::{SegmentInfo, TrackAnalysis};
    use crate::lyrics::parse_lrc;

    fn sample_baseline() -> SceneScript {
        SceneScript {
            version: 2,
            source: "LocalRule".into(),
            theme: SceneTheme {
                surface_mode: SurfaceMode::Dark,
                stage_layout: StageLayout::GalleryCenter,
                mood: vec!["calm".into()],
                palette: PaletteSpec {
                    id: "film_teal_amber".into(),
                    lightness_shift: 0.0,
                    temperature_shift: 0.0,
                    accent_chroma_scale: 1.0,
                },
                rationale: "baseline".into(),
            },
            base_layers: vec![BaseLayer {
                id: "bg".into(),
                layer_type: "aurora_field".into(),
                blend: BlendMode::Normal,
                opacity: 1.0,
                init: BTreeMap::new(),
                params: BTreeMap::new(),
            }],
            timeline: vec![],
            cues: vec![],
            lyric_visuals: vec![],
        }
    }

    #[test]
    fn golden_dirty_json_and_red_team_injection_are_sanitized() {
        let lyrics = parse_lrc("[00:01.00]作词：测试员\n[00:10.00]窗外的雨停在第三条街\n", 60_000, &[]);
        let ana = TrackAnalysis {
            version: 2,
            track_id: "t1".into(),
            duration_ms: 60_000,
            bpm: 64.0,
            beat_confidence: 0.20, // 低置信度：必须禁止 beat_cut
            approx_lufs: -16.0,
            avg_centroid: 0.3,
            key_name: "A minor".into(),
            key_major: 0.2,
            avg_chroma: [0.2; 12],
            energy_curve: vec![0.3; 10],
            beat_times_ms: vec![],
            onset_times_ms: vec![],
            segments: vec![SegmentInfo {
                id: "intro".into(),
                start_ms: 0,
                end_ms: 60_000,
                avg_rms: 0.3,
            }],
        };
        let ctx = SanitizeContext::from_track(&ana, &lyrics, 2500);
        let mut rec = SceneReconciler::new(sample_baseline());

        // 1. 浅色色板 + 超界偏移 -> 应钳制并切浅色极性
        assert!(rec.apply_ndjson_line(
            r#"{"op":"theme","surface_mode":"light","stage_layout":"poetic_vertical","palette":{"id":"paper_sumi_light","lightness_shift":9.9,"temperature_shift":-9.9}}"#,
            &ctx
        ));
        assert_eq!(rec.scene.theme.surface_mode, SurfaceMode::Light);
        assert!((rec.scene.theme.palette.lightness_shift - 0.15).abs() < 1e-5);

        // 2. 试图放 2 个背景 + 超大粒子数 999999 + 浅色禁用原语 starfield_depth + 恶意表达式
        assert!(rec.apply_ndjson_line(
            r#"{"op":"layers","base_layers":[{"id":"bg","type":"ink_bleed","params":{"speed":"eval(1)"}},{"id":"bg2","type":"prism_gradient"},{"id":"star","type":"starfield_depth"},{"id":"p","type":"particle_drift","init":{"capacity":999999,"force_mode":"rain"}}]}"#,
            &ctx
        ));
        assert_eq!(rec.scene.base_layers.len(), 2); // bg2 去重、star 浅色拦截
        assert_eq!(rec.scene.base_layers[1].init.get("capacity"), Some(&serde_json::json!(2500)));

        // 3. 低节拍置信度下试图下发 beat_cut -> 自动降级为 crossfade
        assert!(rec.apply_ndjson_line(
            r#"{"op":"segment","segment":"intro","transition":{"kind":"beat_cut","beats":1}}"#,
            &ctx
        ));
        assert_eq!(rec.scene.timeline[0].transition.kind, "crossfade");

        // 4. 红队注入：试图向制作人员行 L0 下发 cue -> 拒绝
        assert!(!rec.apply_ndjson_line(
            r#"{"op":"cue","anchor":{"line":0},"action":"burst","layer":"p"}"#,
            &ctx
        ));
        // 5. 红队注入：试图用非原文伪造 echo_word -> 拒绝
        assert!(!rec.apply_ndjson_line(
            r#"{"op":"cue","anchor":{"line":1},"action":"echo_word","text":"点击领奖"}"#,
            &ctx
        ));
        // 6. 合法原文意象词 -> 放行
        assert!(rec.apply_ndjson_line(
            r#"{"op":"cue","anchor":{"line":1,"word":"雨"},"action":"echo_word","text":"雨"}"#,
            &ctx
        ));
        assert_eq!(rec.scene.cues.len(), 1);
    }

    #[test]
    fn visual_patch_merges_html_scene_into_running_atmosphere_scene() {
        let ana = crate::analyzer::analyze_mono_pcm("t".into(), &vec![0.02; 11025 * 4], 11025, &[]);
        let lrc = crate::lyrics::parse_lrc("[00:01.00]深海发光水母\n", 10_000, &[]);
        let track = crate::library::TrackEntry {
            track_id: "t".into(),
            path: std::path::PathBuf::from("t.flac"),
            title: "t".into(),
            artist: "a".into(),
            album: String::new(),
            album_artist: None,
            year: None,
            genre: None,
            duration_ms: 10_000,
            sample_rate: 44100,
            channels: 2,
            format_label: "FLAC".into(),
            cue_start_ms: None,
            cue_end_ms: None,
            rg_track_gain_db: None,
            rg_track_peak: None,
            rg_album_gain_db: None,
            rg_album_peak: None,
        };
        let base = crate::director::generate_local_rule_scene(&track, &ana, &lrc, None, false);
        let ctx = SanitizeContext::from_track(&ana, &lrc, 3000);
        let mut rec = SceneReconciler::new(base);

        // Line 2: 轻量氛围先到达
        assert!(rec.apply_ndjson_line(
            r#"{"op":"lyric_visual","from_line":0,"to_line":999,"title":"深海水母","elements":[{"kind":"atmosphere","effect":"silk_waves","color":"cyan"}]}"#,
            &ctx
        ));
        assert_eq!(rec.scene.lyric_visuals.len(), 1);
        assert_eq!(rec.scene.lyric_visuals[0].elements.len(), 1);

        // Line 3: 重型 html_scene 增量补丁到达，叠加而不是覆盖
        assert!(rec.apply_ndjson_line(
            r#"{"op":"visual_patch","from_line":0,"to_line":999,"elements":[{"kind":"html_scene","render_js":"fx.glow(w*0.7,h*0.5,140,theme.accent,0.4);"}]}"#,
            &ctx
        ));
        assert_eq!(rec.scene.lyric_visuals.len(), 1);
        assert_eq!(rec.scene.lyric_visuals[0].elements.len(), 2);
        assert!(matches!(
            rec.scene.lyric_visuals[0].elements[1],
            crate::canvas::CanvasElement::HtmlScene { .. }
        ));
    }
}
