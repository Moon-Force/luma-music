//! 三层磁盘缓存（分析缓存 / 多版本场景缓存 / 专辑主题缓存）+ 50MB LRU 淘汰
//! + Token 账本/每日预算上限 + 连续失败熔断器 + 本地用户反馈闭环 + `.sigrec` SignalBus 录制回放。

use crate::analyzer::{TrackAnalysis, ANALYZER_VERSION};
use crate::config::AppPaths;
use crate::dsp::SignalSnapshot;
use crate::scene::{migrate_scene_if_needed, AlbumTheme, SceneScript};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn today_day_index() -> u64 {
    now_unix_secs() / 86_400
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedSceneVersion {
    pub version_id: String,
    pub model_id: String,
    pub prompt_version: u32,
    pub created_unix: u64,
    pub rating: i32, // +1 喜欢, -1 不喜欢, 0 中性
    pub custom_mood: Option<String>,
    pub script: SceneScript,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SceneVersionStore {
    pub track_id: String,
    pub lyrics_hash: String,
    pub versions: Vec<CachedSceneVersion>,
}

impl SceneVersionStore {
    /// 优先返回该曲目默认（无一次性灵感覆盖）且评分最高、提示词版本最新的场景。
    pub fn best_scene(&self) -> Option<&CachedSceneVersion> {
        self.best_scene_for_mood(None)
    }

    /// 按 `custom_mood` 隔离检索场景缓存：
    /// - `None`：仅匹配默认歌词分镜版本（绝不被用户随手输入的灵感串味覆盖）；
    /// - `Some(m)`：精确匹配同一灵感（去除首尾空白），再次输入同灵感可 0ms 本地命中。
    ///
    /// 排序优先级：`用户评分 > 提示词架构版本 > 创建时间`，保留用户点赞旧版同时自动优先新版电影级视觉。
    pub fn best_scene_for_mood(&self, custom_mood: Option<&str>) -> Option<&CachedSceneVersion> {
        let needle = custom_mood.map(str::trim).filter(|s| !s.is_empty());
        self.versions
            .iter()
            .filter(|v| {
                let vm = v.custom_mood.as_deref().map(str::trim).filter(|s| !s.is_empty());
                vm == needle
            })
            .max_by_key(|v| (v.rating, v.prompt_version, v.created_unix))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackKind {
    Like,
    Dislike,
    TooFlashy,
    TooPlain,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedbackEntry {
    pub unix_secs: u64,
    pub track_id: String,
    pub palette_id: String,
    pub kind: FeedbackKind,
}

/// Token 成本账本 + 每日预算护栏 + 连续失败 3 次熔断 5 分钟。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenLedger {
    pub day_index: u64,
    pub today_tracks: u32,
    pub total_prompt_tokens: u64,
    pub total_cached_tokens: u64,
    pub total_completion_tokens: u64,
    pub consecutive_failures: u32,
    pub circuit_open_until_unix: u64,
}

impl TokenLedger {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        if let Some(p) = path.parent() {
            let _ = fs::create_dir_all(p);
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, s).is_ok() {
                let _ = fs::remove_file(path);
                let _ = fs::rename(&tmp, path);
            }
        }
    }

    fn roll_day(&mut self) {
        let today = today_day_index();
        if self.day_index != today {
            self.day_index = today;
            self.today_tracks = 0;
        }
    }

    pub fn can_request(&mut self, daily_budget: u32) -> Result<(), String> {
        self.roll_day();
        let now = now_unix_secs();
        if now < self.circuit_open_until_unix {
            let rem = self.circuit_open_until_unix - now;
            return Err(format!("熔断保护中（剩余 {rem}s），已自动回退本地规则导演"));
        }
        if self.today_tracks >= daily_budget {
            return Err(format!("已达今日新曲生成预算上限（{daily_budget} 首）"));
        }
        Ok(())
    }

    pub fn record_success(&mut self, prompt_tok: u64, cached_tok: u64, completion_tok: u64) {
        self.roll_day();
        self.today_tracks += 1;
        self.total_prompt_tokens += prompt_tok;
        self.total_cached_tokens += cached_tok;
        self.total_completion_tokens += completion_tok;
        self.consecutive_failures = 0;
        self.circuit_open_until_unix = 0;
    }

    pub fn record_failure(&mut self) {
        self.consecutive_failures += 1;
        if self.consecutive_failures >= 3 {
            self.circuit_open_until_unix = now_unix_secs() + 300; // 熔断 5 分钟
            self.consecutive_failures = 0;
        }
    }

    /// 累计云端 KV Prefix Cache 命中率（0.0..=1.0）。
    pub fn cache_hit_ratio(&self) -> f32 {
        if self.total_prompt_tokens == 0 {
            0.0
        } else {
            (self.total_cached_tokens as f32 / self.total_prompt_tokens as f32).clamp(0.0, 1.0)
        }
    }
}

/// 三层缓存管理器（分析 / 多版本场景 / 专辑主题 + LRU 磁盘限额）。
pub struct CacheManager {
    pub paths: AppPaths,
    pub limit_bytes: u64,
}

impl CacheManager {
    pub fn new(paths: AppPaths, limit_mb: u64) -> Self {
        Self {
            paths,
            limit_bytes: limit_mb.max(5) * 1024 * 1024,
        }
    }

    pub fn load_analysis(&self, track_id: &str) -> Option<TrackAnalysis> {
        let p = self.paths.cache_analysis_dir().join(format!("{track_id}.bin"));
        let bytes = fs::read(p).ok()?;
        let ana: TrackAnalysis = postcard::from_bytes(&bytes).ok()?;
        if ana.version == ANALYZER_VERSION {
            Some(ana)
        } else {
            None
        }
    }

    pub fn save_analysis(&self, ana: &TrackAnalysis) {
        let dir = self.paths.cache_analysis_dir();
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        if let Ok(bytes) = postcard::to_allocvec(ana) {
            let path = dir.join(format!("{}.bin", ana.track_id));
            let tmp = path.with_extension("bin.tmp");
            if fs::write(&tmp, bytes).is_ok() {
                let _ = fs::remove_file(&path);
                let _ = fs::rename(&tmp, &path);
            }
        }
    }

    fn scene_store_path(&self, track_id: &str, lyrics_hash: &str) -> PathBuf {
        let shard = &track_id[..track_id.len().min(2)];
        self.paths
            .cache_scenes_dir()
            .join(shard)
            .join(format!("{track_id}_{lyrics_hash}.json"))
    }

    pub fn load_best_scene(&self, track_id: &str, lyrics_hash: &str) -> Option<SceneScript> {
        self.load_best_scene_for_mood(track_id, lyrics_hash, None)
    }

    pub fn load_best_scene_for_mood(
        &self,
        track_id: &str,
        lyrics_hash: &str,
        custom_mood: Option<&str>,
    ) -> Option<SceneScript> {
        let p = self.scene_store_path(track_id, lyrics_hash);
        let text = fs::read_to_string(p).ok()?;
        let store: SceneVersionStore = serde_json::from_str(&text).ok()?;
        store
            .best_scene_for_mood(custom_mood)
            .map(|v| migrate_scene_if_needed(v.script.clone()))
    }

    pub fn save_scene_version(
        &self,
        track_id: &str,
        lyrics_hash: &str,
        model_id: &str,
        prompt_version: u32,
        custom_mood: Option<String>,
        script: SceneScript,
    ) {
        let p = self.scene_store_path(track_id, lyrics_hash);
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut store = fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str::<SceneVersionStore>(&s).ok())
            .unwrap_or_else(|| SceneVersionStore {
                track_id: track_id.to_string(),
                lyrics_hash: lyrics_hash.to_string(),
                versions: Vec::new(),
            });

        let ts = now_unix_secs();
        let normalized_mood = custom_mood
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        store.versions.push(CachedSceneVersion {
            version_id: format!("v{ts}"),
            model_id: model_id.to_string(),
            prompt_version,
            created_unix: ts,
            rating: 0,
            custom_mood: normalized_mood,
            script,
        });
        // 每首歌最多保留最近 8 个版本；淘汰时优先保留默认歌词分镜，绝不让一次性灵感把默认版本挤出缓存
        while store.versions.len() > 8 {
            let default_count = store.versions.iter().filter(|v| v.custom_mood.is_none()).count();
            let drop_idx = if default_count <= 1 {
                store
                    .versions
                    .iter()
                    .position(|v| v.custom_mood.is_some())
                    .unwrap_or(0)
            } else {
                0
            };
            store.versions.remove(drop_idx);
        }
        if let Ok(text) = serde_json::to_string_pretty(&store) {
            let tmp = p.with_extension("json.tmp");
            if fs::write(&tmp, text).is_ok() {
                let _ = fs::remove_file(&p);
                let _ = fs::rename(&tmp, &p);
            }
        }
        self.evict_lru_if_needed();
    }

    pub fn rate_latest_scene(&self, track_id: &str, lyrics_hash: &str, delta: i32) {
        let p = self.scene_store_path(track_id, lyrics_hash);
        let Ok(text) = fs::read_to_string(&p) else { return };
        let Ok(mut store) = serde_json::from_str::<SceneVersionStore>(&text) else { return };
        if let Some(last) = store.versions.last_mut() {
            last.rating = (last.rating + delta).clamp(-2, 3);
            if let Ok(out) = serde_json::to_string_pretty(&store) {
                let _ = fs::write(&p, out);
            }
        }
    }

    pub fn load_album_theme(&self, album_key: &str) -> Option<AlbumTheme> {
        let p = self.paths.cache_albums_dir().join(format!("{album_key}.json"));
        let text = fs::read_to_string(p).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save_album_theme(&self, theme: &AlbumTheme) {
        let dir = self.paths.cache_albums_dir();
        let _ = fs::create_dir_all(&dir);
        let p = dir.join(format!("{}.json", theme.album_key));
        if let Ok(text) = serde_json::to_string_pretty(theme) {
            let _ = fs::write(p, text);
        }
    }

    pub fn append_feedback(&self, entry: &FeedbackEntry) {
        let p = self.paths.feedback_file();
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(line) = serde_json::to_string(entry) {
            if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(f, "{line}");
            }
        }
    }

    /// 压缩最近 20 条本地反馈为 2-3 条自然语言偏好提示注入 Prompt。
    pub fn summarize_recent_feedback(&self) -> Option<String> {
        let text = fs::read_to_string(self.paths.feedback_file()).ok()?;
        let entries: Vec<FeedbackEntry> = text
            .lines()
            .rev()
            .take(20)
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        if entries.is_empty() {
            return None;
        }
        let too_flashy = entries.iter().filter(|e| e.kind == FeedbackKind::TooFlashy).count();
        let too_plain = entries.iter().filter(|e| e.kind == FeedbackKind::TooPlain).count();
        // 使用 BTreeSet 去重并按字典序稳定输出，避免多点一次赞导致 Prompt 前缀顺序抖动破坏云端 KV Cache
        let liked_set: std::collections::BTreeSet<String> = entries
            .iter()
            .filter(|e| e.kind == FeedbackKind::Like && !e.palette_id.trim().is_empty())
            .map(|e| e.palette_id.trim().to_string())
            .collect();
        let liked: Vec<String> = liked_set.into_iter().take(3).collect();

        let mut hints = Vec::new();
        if too_flashy > too_plain {
            hints.push("User prefers calmer transitions, gentler glow, and fewer beat_cut pulses.".to_string());
        } else if too_plain > too_flashy {
            hints.push("User prefers richer particle presence and clearer chorus contrast.".to_string());
        }
        if !liked.is_empty() {
            hints.push(format!("User previously liked palettes: {}.", liked.join(", ")));
        }
        if hints.is_empty() {
            None
        } else {
            Some(hints.join(" "))
        }
    }

    /// 遍历缓存目录按最后修改时间淘汰最老文件，确保总大小不超过 `limit_bytes`（默认 50MB）。
    pub fn evict_lru_if_needed(&self) {
        let cache_root = self.paths.root.join("cache");
        let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
        collect_files(&cache_root, &mut files);
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        if total <= self.limit_bytes {
            return;
        }
        files.sort_by_key(|f| f.2);
        let target = (self.limit_bytes as f64 * 0.85) as u64;
        for (path, size, _) in files {
            if total <= target {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
            }
        }
    }
}

fn collect_files(dir: &Path, out: &mut Vec<(PathBuf, u64, SystemTime)>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_files(&p, out);
        } else if let Ok(meta) = entry.metadata() {
            let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
            out.push((p, meta.len(), mtime));
        }
    }
}

/// SignalBus 确定性录制与回放（`.sigrec`，供视觉回归测试复用）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SignalRecording {
    pub track_id: String,
    pub frames: Vec<SignalSnapshot>,
}

impl SignalRecording {
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let bytes = postcard::to_allocvec(self).map_err(|e| format!("{e}"))?;
        fs::write(path, bytes).map_err(|e| format!("{e}"))
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|e| format!("{e}"))?;
        postcard::from_bytes(&bytes).map_err(|e| format!("{e}"))
    }
}

pub fn lyrics_content_hash(raw_lrc: &str) -> String {
    if raw_lrc.trim().is_empty() {
        return "nolrc".to_string();
    }
    let h = blake3::hash(raw_lrc.as_bytes()).to_hex();
    h[..12].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_ledger_enforces_daily_budget_and_circuit_breaker() {
        let mut ledger = TokenLedger::default();
        assert!(ledger.can_request(2).is_ok());
        ledger.record_success(1000, 800, 400);
        ledger.record_success(1000, 800, 400);
        assert!(ledger.can_request(2).is_err()); // 超过每日 2 首预算

        let mut l2 = TokenLedger::default();
        l2.record_failure();
        l2.record_failure();
        assert!(l2.can_request(100).is_ok());
        l2.record_failure(); // 第 3 次触发熔断 5 分钟
        assert!(l2.can_request(100).is_err());
        assert!((ledger.cache_hit_ratio() - 0.8).abs() < 1e-5);
    }

    #[test]
    fn custom_mood_versions_do_not_pollute_default_scene_cache() {
        use crate::palettes::SurfaceMode;
        use crate::scene::{PaletteSpec, SceneTheme, StageLayout};

        let make_script = |rationale: &str| SceneScript {
            version: 2,
            source: "test".into(),
            theme: SceneTheme {
                surface_mode: SurfaceMode::Dark,
                stage_layout: StageLayout::EditorialLeft,
                mood: vec![],
                palette: PaletteSpec {
                    id: "rain_slate_silver".into(),
                    lightness_shift: 0.0,
                    temperature_shift: 0.0,
                    accent_chroma_scale: 1.0,
                },
                rationale: rationale.into(),
            },
            base_layers: vec![],
            timeline: vec![],
            cues: vec![],
            lyric_visuals: vec![],
        };

        let store = SceneVersionStore {
            track_id: "trk1".into(),
            lyrics_hash: "abc".into(),
            versions: vec![
                CachedSceneVersion {
                    version_id: "v1".into(),
                    model_id: "deepseek-flash".into(),
                    prompt_version: 2,
                    created_unix: 100,
                    rating: 0,
                    custom_mood: None,
                    script: make_script("old-v2-default"),
                },
                CachedSceneVersion {
                    version_id: "v2".into(),
                    model_id: "deepseek-flash".into(),
                    prompt_version: 3,
                    created_unix: 150,
                    rating: 0,
                    custom_mood: None,
                    script: make_script("new-v3-default"),
                },
                CachedSceneVersion {
                    version_id: "v3".into(),
                    model_id: "deepseek-flash".into(),
                    prompt_version: 3,
                    created_unix: 200,
                    rating: 0,
                    custom_mood: Some("赛博霓虹机甲".into()),
                    script: make_script("custom-cyber"),
                },
            ],
        };

        // 默认播放绝不被更新时间的 custom_mood 串味，且自动优选新版 prompt_version=3
        assert_eq!(
            store.best_scene().map(|v| v.script.theme.rationale.as_str()),
            Some("new-v3-default")
        );
        // 再次输入同一灵感可精准命中本地缓存
        assert_eq!(
            store
                .best_scene_for_mood(Some(" 赛博霓虹机甲 "))
                .map(|v| v.script.theme.rationale.as_str()),
            Some("custom-cyber")
        );
        // 新灵感未命中本地缓存
        assert!(store.best_scene_for_mood(Some("极光星海")).is_none());
    }
}
