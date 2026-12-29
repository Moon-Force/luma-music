//! 曲库索引、文件夹树/扁平列表双视图、播放队列（真随机预洗牌 Fisher-Yates / 插入下一首 / 循环模式）
//! 以及原子临时文件 + rename 持久化（防崩溃损坏索引）。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackEntry {
    pub track_id: String,
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: Option<String>,
    pub year: Option<u32>,
    pub genre: Option<String>,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub format_label: String,
    pub cue_start_ms: Option<u64>,
    pub cue_end_ms: Option<u64>,
    pub rg_track_gain_db: Option<f32>,
    pub rg_track_peak: Option<f32>,
    pub rg_album_gain_db: Option<f32>,
    pub rg_album_peak: Option<f32>,
}

impl TrackEntry {
    /// 生成专辑级视觉统一键（Various Artists 合辑返回 None，不启用专辑统一主题）。
    pub fn album_key(&self) -> Option<String> {
        let album = self.album.trim();
        if album.is_empty() || album.eq_ignore_ascii_case("unknown album") {
            return None;
        }
        let artist = self
            .album_artist
            .as_deref()
            .unwrap_or(&self.artist)
            .trim();
        let lower = artist.to_lowercase();
        if lower.is_empty()
            || lower.contains("various")
            || lower.contains("群星")
            || lower.contains("合辑")
        {
            return None;
        }
        let raw = format!(
            "{}|{}|{}",
            lower,
            album.to_lowercase(),
            self.year.unwrap_or(0)
        );
        let hash = blake3::hash(raw.as_bytes()).to_hex();
        Some(hash[..20].to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PlayMode {
    Sequential,
    #[default]
    RepeatAll,
    RepeatOne,
    Shuffle,
}

impl PlayMode {
    pub fn next(self) -> Self {
        match self {
            Self::Sequential => Self::RepeatAll,
            Self::RepeatAll => Self::RepeatOne,
            Self::RepeatOne => Self::Shuffle,
            Self::Shuffle => Self::Sequential,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sequential => "顺序",
            Self::RepeatAll => "列表循环",
            Self::RepeatOne => "单曲循环",
            Self::Shuffle => "真随机",
        }
    }
}

/// 播放队列：支持预洗牌 Fisher-Yates（永不连续重复同一首）与“插入下一首播放”。
#[derive(Debug, Clone, Default)]
pub struct PlayQueue {
    pub tracks: Vec<TrackEntry>,
    order: Vec<usize>,
    cursor: usize,
    pub mode: PlayMode,
    rng_state: u64,
}

impl PlayQueue {
    pub fn new(seed: u64) -> Self {
        Self {
            tracks: Vec::new(),
            order: Vec::new(),
            cursor: 0,
            mode: PlayMode::RepeatAll,
            rng_state: if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed },
        }
    }

    fn next_rand(&mut self) -> u64 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        x
    }

    pub fn set_tracks(&mut self, tracks: Vec<TrackEntry>, start_index: usize) {
        self.tracks = tracks;
        self.rebuild_order(Some(start_index.min(self.tracks.len().saturating_sub(1))));
    }

    pub fn push_track(&mut self, track: TrackEntry) -> usize {
        let idx = self.tracks.len();
        self.tracks.push(track);
        self.order.push(idx);
        idx
    }

    /// 拖拽/菜单“下一首播放”。
    pub fn insert_next(&mut self, track_idx: usize) {
        if track_idx >= self.tracks.len() {
            return;
        }
        let insert_pos = (self.cursor + 1).min(self.order.len());
        self.order.insert(insert_pos, track_idx);
    }

    pub fn set_mode(&mut self, mode: PlayMode) {
        if self.mode == mode {
            return;
        }
        let cur_track = self.current_track_index();
        self.mode = mode;
        self.rebuild_order(cur_track);
    }

    fn rebuild_order(&mut self, keep_current: Option<usize>) {
        self.order = (0..self.tracks.len()).collect();
        if self.mode == PlayMode::Shuffle && self.order.len() > 1 {
            // Fisher-Yates 洗牌
            for i in (1..self.order.len()).rev() {
                let j = (self.next_rand() as usize) % (i + 1);
                self.order.swap(i, j);
            }
            if let Some(cur) = keep_current {
                if let Some(pos) = self.order.iter().position(|&x| x == cur) {
                    self.order.swap(0, pos);
                }
            }
            self.cursor = 0;
        } else if let Some(cur) = keep_current {
            self.cursor = cur.min(self.order.len().saturating_sub(1));
        } else {
            self.cursor = 0;
        }
    }

    pub fn current_track_index(&self) -> Option<usize> {
        self.order.get(self.cursor).copied()
    }

    pub fn current(&self) -> Option<&TrackEntry> {
        self.current_track_index().and_then(|i| self.tracks.get(i))
    }

    pub fn peek_next(&self) -> Option<&TrackEntry> {
        if self.order.is_empty() {
            return None;
        }
        let next_cur = match self.mode {
            PlayMode::RepeatOne => self.cursor,
            PlayMode::Sequential => {
                if self.cursor + 1 < self.order.len() {
                    self.cursor + 1
                } else {
                    return None;
                }
            }
            PlayMode::RepeatAll | PlayMode::Shuffle => (self.cursor + 1) % self.order.len(),
        };
        self.order.get(next_cur).and_then(|&i| self.tracks.get(i))
    }

    pub fn jump_to_track(&mut self, track_idx: usize) -> Option<&TrackEntry> {
        if track_idx >= self.tracks.len() {
            return None;
        }
        if let Some(pos) = self.order.iter().position(|&x| x == track_idx) {
            self.cursor = pos;
        } else {
            self.order.push(track_idx);
            self.cursor = self.order.len() - 1;
        }
        self.current()
    }

    pub fn advance(&mut self) -> Option<&TrackEntry> {
        if self.order.is_empty() {
            return None;
        }
        match self.mode {
            PlayMode::RepeatOne => {}
            PlayMode::Sequential => {
                if self.cursor + 1 < self.order.len() {
                    self.cursor += 1;
                } else {
                    return None;
                }
            }
            PlayMode::RepeatAll => {
                self.cursor = (self.cursor + 1) % self.order.len();
            }
            PlayMode::Shuffle => {
                if self.cursor + 1 < self.order.len() {
                    self.cursor += 1;
                } else {
                    let prev_last = self.current_track_index();
                    self.rebuild_order(None);
                    // 防止新一轮随机首曲撞上上一轮末曲
                    if self.order.len() > 1 && self.order.first().copied() == prev_last {
                        self.order.swap(0, 1);
                    }
                }
            }
        }
        self.current()
    }

    pub fn previous(&mut self) -> Option<&TrackEntry> {
        if self.order.is_empty() {
            return None;
        }
        if self.cursor > 0 {
            self.cursor -= 1;
        } else if matches!(self.mode, PlayMode::RepeatAll | PlayMode::Shuffle) {
            self.cursor = self.order.len() - 1;
        }
        self.current()
    }
}

/// 紧凑二进制曲库索引（postcard 序列化 + 临时文件原子 rename 写入）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LibraryIndex {
    pub version: u32,
    pub roots: Vec<PathBuf>,
    pub tracks: Vec<TrackEntry>,
}

impl LibraryIndex {
    pub const CURRENT_VERSION: u32 = 1;

    /// 生成按父文件夹分组的树视图映射。
    pub fn folder_groups(&self) -> BTreeMap<String, Vec<usize>> {
        let mut map: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, t) in self.tracks.iter().enumerate() {
            let folder = t
                .path
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| ".".to_string());
            map.entry(folder).or_default().push(i);
        }
        map
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建索引目录失败: {e}"))?;
        }
        let bytes = postcard::to_allocvec(self).map_err(|e| format!("序列化曲库索引失败: {e}"))?;
        let tmp = path.with_extension("idx.tmp");
        fs::write(&tmp, &bytes).map_err(|e| format!("写入临时索引失败: {e}"))?;
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&tmp, path).map_err(|e| format!("原子替换索引失败: {e}"))
    }

    pub fn load(path: &Path) -> Option<Self> {
        let bytes = fs::read(path).ok()?;
        let idx: Self = postcard::from_bytes(&bytes).ok()?;
        if idx.version == Self::CURRENT_VERSION {
            Some(idx)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_track(n: usize) -> TrackEntry {
        TrackEntry {
            track_id: format!("t{n}"),
            path: PathBuf::from(format!("dir/{n}.flac")),
            title: format!("Song {n}"),
            artist: "Artist".into(),
            album: "Album".into(),
            album_artist: None,
            year: Some(2026),
            genre: None,
            duration_ms: 180_000,
            sample_rate: 44100,
            channels: 2,
            format_label: "FLAC".into(),
            cue_start_ms: None,
            cue_end_ms: None,
            rg_track_gain_db: None,
            rg_track_peak: None,
            rg_album_gain_db: None,
            rg_album_peak: None,
        }
    }

    #[test]
    fn shuffle_queue_visits_all_and_supports_play_next() {
        let mut q = PlayQueue::new(12345);
        q.set_tracks((0..5).map(mk_track).collect(), 0);
        q.set_mode(PlayMode::Shuffle);
        q.insert_next(4);
        let next = q.advance().map(|t| t.track_id.as_str());
        assert_eq!(next, Some("t4"));
    }

    #[test]
    fn various_artists_skips_album_theme() {
        let mut t = mk_track(1);
        assert!(t.album_key().is_some());
        t.album_artist = Some("Various Artists".into());
        assert!(t.album_key().is_none());
    }
}
