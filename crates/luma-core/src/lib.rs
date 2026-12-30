//! Luma Core — 平台无关的音乐分析、歌词/CUE/曲库、EFX 协议、Binding VM、协调器与治理器。

pub mod analyzer;
pub mod cache;
pub mod canvas;
pub mod config;
pub mod cue;
pub mod director;
pub mod dsp;
pub mod governor;
pub mod library;
pub mod lyrics;
pub mod motif;
pub mod palettes;
pub mod scene;
pub mod vm;

pub use analyzer::{analyze_mono_pcm, compute_track_id, SegmentInfo, TrackAnalysis, ANALYZER_VERSION};
pub use cache::{
    lyrics_content_hash, CacheManager, FeedbackEntry, FeedbackKind, SignalRecording, TokenLedger,
};
pub use canvas::{
    compose_offline_lyric_visual, parse_svg_path, sanitize_canvas_elements, sanitize_shader_name,
    CanvasElement, LyricVisualScene, SvgSubpath,
};
pub use config::{AppConfig, AppPaths, DirectorMode, PrivacyMode, ReplayGainMode, WasapiMode};
pub use cue::{export_m3u8, parse_cue_bytes, parse_m3u8_bytes, CueTrack};
pub use director::{
    build_dynamic_user_prompt, build_painter_user_prompt, extract_lyric_imagery_tags,
    generate_local_rule_scene, PainterTask, SceneScriptLite, PAINTER_SYSTEM_PROMPT,
    PLANNER_SYSTEM_PROMPT, PROMPT_VERSION, SHARED_LUMA_PREFIX, STATIC_SYSTEM_PROMPT,
};
pub use dsp::{
    downmix_to_stereo, estimate_key_from_chroma, replaygain_linear, soft_clip, EnvelopeFollower,
    SignalSnapshot, SpectrumAnalyzer, SpringSmoother, FFT_SIZE, HOP_SIZE, LOG_BANDS,
};
pub use governor::{QualityTier, ResourceGovernor};
pub use library::{LibraryIndex, PlayMode, PlayQueue, TrackEntry};
pub use lyrics::{decode_cjk_bytes, is_credit_line, parse_lrc, LyricLine, LyricsDoc, WordTiming};
pub use motif::{detect_lyric_motif, detect_lyric_motifs_multi, VisualMotif};
pub use palettes::{
    adjust_oklab, extract_cover_accent_and_palette, find_palette, lerp_oklab,
    linear_srgb_to_oklab, linear_to_srgb_u8, oklab_to_linear_srgb, palette_by_mood,
    srgb_u8_to_linear, CuratedPalette, SurfaceMode, CURATED_PALETTES,
};
pub use scene::{
    migrate_scene_if_needed, param_bounds_and_default, AlbumTheme, BaseLayer, BlendMode, CueAction,
    CueAnchor, PaletteSpec, ParamValue, SanitizeContext, SanitizeReport, SceneCue, SceneReconciler,
    SceneScript, SceneTheme, StageLayout, StreamOp, TimelineSegment, TransitionSpec,
    SCENE_SCRIPT_VERSION,
};
pub use vm::CompiledExpr;
