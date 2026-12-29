//! 应用配置模型与标准安装 / U 盘便携模式路径解析。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrivacyMode {
    /// 完整上下文（歌名 + 歌手 + 已清洗歌词）
    Full,
    /// 脱敏模式（本地只发情绪/意象标签，不发原句歌词）
    Redacted,
    /// 纯离线模式（绝不发起网络请求）
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DirectorMode {
    AutoLlm,
    LocalRule,
    LocalSidecar,
    ManualPreset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplayGainMode {
    Off,
    Track,
    Album,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WasapiMode {
    Shared,
    Exclusive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub privacy_mode: PrivacyMode,
    pub director_mode: DirectorMode,
    pub llm_base_url: String,
    pub llm_model: String,
    /// 对支持推理链的模型（如 deepseek-flash）默认关闭思考以实现 <1s 首包视觉生效。
    pub llm_disable_thinking: bool,
    pub daily_track_budget: u32,
    pub prefetch_next: bool,
    pub cache_limit_mb: u64,
    pub local_llama_server_path: Option<PathBuf>,
    pub local_gguf_model_path: Option<PathBuf>,
    pub wasapi_mode: WasapiMode,
    pub replaygain_mode: ReplayGainMode,
    pub replaygain_preamp_db: f32,
    pub lyric_offset_ms: i64,
    pub show_translation: bool,
    pub reduce_motion_override: Option<bool>,
    pub pure_mode: bool,
    pub desktop_lyrics: bool,
    pub minimize_to_tray: bool,
    pub user_surface_pref: String, // "auto" | "dark" | "light"
    pub manual_palette_id: String,
    /// 按输出设备名称记忆音画偏移（毫秒，蓝牙耳机常用 -180 ~ -250ms）。
    pub device_av_offset_ms: HashMap<String, i64>,
    pub volume: f32,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            privacy_mode: PrivacyMode::Full,
            director_mode: DirectorMode::AutoLlm,
            llm_base_url: "https://api.deepseek.com/v1".to_string(),
            llm_model: "deepseek-flash".to_string(),
            llm_disable_thinking: true,
            daily_track_budget: 100,
            prefetch_next: true,
            cache_limit_mb: 50,
            local_llama_server_path: None,
            local_gguf_model_path: None,
            wasapi_mode: WasapiMode::Shared,
            replaygain_mode: ReplayGainMode::Track,
            replaygain_preamp_db: 0.0,
            lyric_offset_ms: 0,
            show_translation: true,
            reduce_motion_override: None,
            pure_mode: false,
            desktop_lyrics: false,
            minimize_to_tray: false,
            user_surface_pref: "auto".to_string(),
            manual_palette_id: "film_teal_amber".to_string(),
            device_av_offset_ms: HashMap::new(),
            volume: 0.85,
        }
    }
}

impl AppConfig {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| format!("序列化配置失败: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, text).map_err(|e| format!("写入临时配置失败: {e}"))?;
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&tmp, path).map_err(|e| format!("原子替换配置失败: {e}"))
    }

    pub fn av_offset_for(&self, device_name: &str) -> i64 {
        self.device_av_offset_ms.get(device_name).copied().unwrap_or(0)
    }
}

/// 统一数据目录解析（支持 exe 同级 `portable.flag` 或 `data/` 便携模式）。
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub root: PathBuf,
    pub portable: bool,
}

impl AppPaths {
    pub fn resolve(exe_dir: Option<&Path>) -> Self {
        if let Some(dir) = exe_dir {
            let flag = dir.join("portable.flag");
            let data_dir = dir.join("data");
            if flag.exists() || data_dir.exists() {
                return Self {
                    root: data_dir,
                    portable: true,
                };
            }
        }
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            root: base.join("Luma"),
            portable: false,
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.json")
    }
    pub fn secrets_file(&self) -> PathBuf {
        self.root.join("secrets.dpapi")
    }
    pub fn library_index(&self) -> PathBuf {
        self.root.join("library.idx")
    }
    pub fn ledger_file(&self) -> PathBuf {
        self.root.join("ledger.json")
    }
    pub fn feedback_file(&self) -> PathBuf {
        self.root.join("feedback.jsonl")
    }
    pub fn cache_analysis_dir(&self) -> PathBuf {
        self.root.join("cache/analysis")
    }
    pub fn cache_scenes_dir(&self) -> PathBuf {
        self.root.join("cache/scenes")
    }
    pub fn cache_albums_dir(&self) -> PathBuf {
        self.root.join("cache/albums")
    }
    pub fn cache_covers_dir(&self) -> PathBuf {
        self.root.join("cache/covers")
    }
    pub fn primitives_dir(&self) -> PathBuf {
        self.root.join("primitives")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
}
