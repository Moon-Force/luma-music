//! CUE 整轨分轨解析（UTF-8 / GBK / Big5 自动识别）与 M3U8 歌单导入导出。

use crate::lyrics::decode_cjk_bytes;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CueTrack {
    pub track_number: u32,
    pub title: String,
    pub performer: String,
    pub album: String,
    pub audio_file: PathBuf,
    pub start_ms: u64,
    pub end_ms: Option<u64>,
}

/// 解析 CUE 的 `MM:SS:FF`（每帧 1/75 秒）为毫秒。
fn parse_cue_index_ms(s: &str) -> Option<u64> {
    let mut parts = s.trim().split(':');
    let m: u64 = parts.next()?.parse().ok()?;
    let sec: u64 = parts.next()?.parse().ok()?;
    let frames: u64 = parts.next()?.parse().ok()?;
    Some(m * 60_000 + sec * 1000 + (frames * 1000) / 75)
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    if let Some(inner) = t.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        inner.to_string()
    } else {
        t.to_string()
    }
}

/// 解析 CUE 字节流（支持中文 GBK/Big5 老盘与同目录同名音频配对）。
pub fn parse_cue_bytes(bytes: &[u8], cue_path: &Path) -> Vec<CueTrack> {
    let text = decode_cjk_bytes(bytes);
    let base_dir = cue_path.parent().unwrap_or_else(|| Path::new("."));

    let mut album_title = cue_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown Album")
        .to_string();
    let mut album_performer = "Unknown Artist".to_string();
    let mut current_file: Option<PathBuf> = None;

    let mut tracks: Vec<CueTrack> = Vec::new();
    let mut cur_track_num: Option<u32> = None;
    let mut cur_title = String::new();
    let mut cur_performer = String::new();
    let mut cur_start_ms: Option<u64> = None;

    let flush = |tracks: &mut Vec<CueTrack>,
                 num: &mut Option<u32>,
                 title: &mut String,
                 perf: &mut String,
                 start: &mut Option<u64>,
                 file: &Option<PathBuf>,
                 alb: &str,
                 alb_perf: &str| {
        if let (Some(n), Some(st), Some(f)) = (*num, *start, file) {
            if let Some(prev) = tracks.last_mut() {
                if prev.audio_file == *f && prev.end_ms.is_none() {
                    prev.end_ms = Some(st);
                }
            }
            tracks.push(CueTrack {
                track_number: n,
                title: if title.is_empty() {
                    format!("Track {n:02}")
                } else {
                    std::mem::take(title)
                },
                performer: if perf.is_empty() {
                    alb_perf.to_string()
                } else {
                    std::mem::take(perf)
                },
                album: alb.to_string(),
                audio_file: f.clone(),
                start_ms: st,
                end_ms: None,
            });
        }
        *num = None;
        title.clear();
        perf.clear();
        *start = None;
    };

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("FILE ") {
            flush(
                &mut tracks,
                &mut cur_track_num,
                &mut cur_title,
                &mut cur_performer,
                &mut cur_start_ms,
                &current_file,
                &album_title,
                &album_performer,
            );
            let fname = if let Some(q1) = rest.find('"') {
                let after = &rest[q1 + 1..];
                after.find('"').map(|q2| &after[..q2]).unwrap_or(after)
            } else {
                rest.split_whitespace().next().unwrap_or("")
            };
            let mut candidate = base_dir.join(fname);
            // 常见国内无损整理：CUE 内写 .wav 但同目录实际是 .flac / .ape
            if !candidate.exists() {
                for ext in ["flac", "wav", "ape", "wv", "mp3"] {
                    let alt = candidate.with_extension(ext);
                    if alt.exists() {
                        candidate = alt;
                        break;
                    }
                }
            }
            current_file = Some(candidate);
        } else if let Some(rest) = line.strip_prefix("TRACK ") {
            flush(
                &mut tracks,
                &mut cur_track_num,
                &mut cur_title,
                &mut cur_performer,
                &mut cur_start_ms,
                &current_file,
                &album_title,
                &album_performer,
            );
            if let Some(num_str) = rest.split_whitespace().next() {
                cur_track_num = num_str.parse().ok();
            }
        } else if let Some(rest) = line.strip_prefix("TITLE ") {
            if cur_track_num.is_some() {
                cur_title = unquote(rest);
            } else {
                album_title = unquote(rest);
            }
        } else if let Some(rest) = line.strip_prefix("PERFORMER ") {
            if cur_track_num.is_some() {
                cur_performer = unquote(rest);
            } else {
                album_performer = unquote(rest);
            }
        } else if let Some(rest) = line.strip_prefix("INDEX 01 ") {
            cur_start_ms = parse_cue_index_ms(rest);
        }
    }

    flush(
        &mut tracks,
        &mut cur_track_num,
        &mut cur_title,
        &mut cur_performer,
        &mut cur_start_ms,
        &current_file,
        &album_title,
        &album_performer,
    );
    tracks
}

/// 导入 M3U / M3U8 歌单（支持相对路径与 GBK/UTF-8）。
pub fn parse_m3u8_bytes(bytes: &[u8], playlist_path: &Path) -> Vec<PathBuf> {
    let text = decode_cjk_bytes(bytes);
    let base_dir = playlist_path.parent().unwrap_or_else(|| Path::new("."));
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let p = PathBuf::from(line);
        if p.is_absolute() {
            out.push(p);
        } else {
            out.push(base_dir.join(p));
        }
    }
    out
}

/// 导出标准 UTF-8 M3U8 歌单。
pub fn export_m3u8(entries: &[(String, u64, PathBuf)]) -> String {
    let mut s = String::from("#EXTM3U\n");
    for (title, dur_ms, path) in entries {
        let secs = dur_ms / 1000;
        s.push_str(&format!("#EXTINF:{secs},{title}\n{}\n", path.display()));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::GBK;

    #[test]
    fn parses_gbk_cue_sheet_with_virtual_track_ranges() {
        let cue = "\
PERFORMER \"林序\"
TITLE \"夜雨集\"
FILE \"album.flac\" WAVE
  TRACK 01 AUDIO
    TITLE \"第一首\"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE \"第二首\"
    INDEX 01 03:20:37
";
        let (gbk_bytes, _, _) = GBK.encode(cue);
        let tracks = parse_cue_bytes(&gbk_bytes, Path::new("music/album.cue"));
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].title, "第一首");
        assert_eq!(tracks[0].start_ms, 0);
        assert_eq!(tracks[0].end_ms, Some(200_493));
        assert_eq!(tracks[1].title, "第二首");
        assert_eq!(tracks[1].start_ms, 200_493);
        assert_eq!(tracks[1].end_ms, None);
    }

    #[test]
    fn m3u8_roundtrip() {
        let text = export_m3u8(&[("Song A".into(), 185_000, PathBuf::from("a.flac"))]);
        let parsed = parse_m3u8_bytes(text.as_bytes(), Path::new("lists/fav.m3u8"));
        assert_eq!(parsed, vec![PathBuf::from("lists/a.flac")]);
    }
}
