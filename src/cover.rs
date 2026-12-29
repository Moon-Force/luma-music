//! 标签读取（`lofty`：ID3v2/MP4/Vorbis/FLAC/APE + ReplayGain + 内嵌歌词）、
//! 封面 256px 缩略图缓存（`image` 仅开 jpeg/png）、OKLab 封面主色提取与曲库递归扫描（含 CUE 展开）。

use image::imageops::FilterType;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::prelude::{Accessor, ItemKey};
use lofty::probe::Probe;
use luma_core::{
    compute_track_id, decode_cjk_bytes, extract_cover_accent_and_palette, parse_cue_bytes,
    parse_lrc, LyricsDoc, TrackEntry,
};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub struct CoverArt {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub palette_hint: &'static str,
    #[allow(dead_code)]
    pub accent_linear: [f32; 3],
}

pub fn is_supported_audio_ext(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp3" | "flac" | "wav" | "ogg" | "m4a" | "aac" | "alac" | "ape"
    )
}

/// 均匀抽样纯音频数据区（跳过头部标签区域）生成免疫标签修改的内容指纹 `track_id`。
pub fn compute_file_track_id(
    path: &Path,
    duration_ms: u64,
    sample_rate: u32,
    channels: u16,
    cue_range_ms: Option<(u64, u64)>,
) -> String {
    let mut chunks: Vec<Vec<u8>> = Vec::new();
    if let Ok(mut file) = File::open(path) {
        if let Ok(meta) = file.metadata() {
            let len = meta.len();
            // 跳过首尾常见标签/封面区域（前 64KB 与尾 4KB），仅抽样中间音频数据区
            let data_start = if len > 131_072 { 65_536 } else { 0 };
            let data_end = if len > 8192 { len - 4096 } else { len };
            let (win_start, win_end) = if let (Some((cs, ce)), true) = (cue_range_ms, duration_ms > 0) {
                let total_span = data_end.saturating_sub(data_start);
                let s = data_start + (total_span as u128 * cs as u128 / duration_ms.max(1) as u128) as u64;
                let e = data_start + (total_span as u128 * ce.min(duration_ms) as u128 / duration_ms.max(1) as u128) as u64;
                (s.min(data_end), e.max(s).min(data_end))
            } else {
                (data_start, data_end)
            };

            let span = win_end.saturating_sub(win_start);
            let samples = 8usize;
            let chunk_sz = 16_384usize;
            for i in 0..samples {
                let pos = win_start + (span * i as u64) / samples.max(1) as u64;
                if file.seek(SeekFrom::Start(pos)).is_ok() {
                    let mut buf = vec![0u8; chunk_sz];
                    if let Ok(n) = file.read(&mut buf) {
                        buf.truncate(n);
                        chunks.push(buf);
                    }
                }
            }
        }
    }
    let refs: Vec<&[u8]> = chunks.iter().map(|c| c.as_slice()).collect();
    compute_track_id(&refs, duration_ms, sample_rate, channels, cue_range_ms)
}

fn parse_rg_db(s: &str) -> Option<f32> {
    s.trim()
        .trim_end_matches("dB")
        .trim_end_matches("db")
        .trim()
        .parse::<f32>()
        .ok()
}

pub fn read_track_entry(path: &Path) -> Option<TrackEntry> {
    let raw_stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown Track")
        .trim();
    // 剥离无标签音频文件名前导曲目编号（如 "01 - 晴天.wav" -> "晴天"）
    let stripped_stem = raw_stem
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start_matches(['.', '-', '_', ' ', '　']);
    let fallback_title = if stripped_stem.is_empty() {
        raw_stem.to_string()
    } else {
        stripped_stem.to_string()
    };
    let format_label = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("AUDIO")
        .to_ascii_uppercase();

    let tagged = Probe::open(path).ok().and_then(|p| p.read().ok());
    let (
        mut title,
        mut artist,
        mut album,
        mut album_artist,
        mut year,
        mut genre,
        mut duration_ms,
        mut sample_rate,
        mut channels,
        mut rg_track_gain_db,
        mut rg_track_peak,
        mut rg_album_gain_db,
        mut rg_album_peak,
    ) = (
        fallback_title,
        "Unknown Artist".to_string(),
        "Unknown Album".to_string(),
        None,
        None,
        None,
        0u64,
        44_100u32,
        2u16,
        None,
        None,
        None,
        None,
    );

    if let Some(tf) = tagged {
        let props = tf.properties();
        duration_ms = props.duration().as_millis() as u64;
        if let Some(sr) = props.sample_rate() {
            sample_rate = sr;
        }
        if let Some(ch) = props.channels() {
            channels = ch as u16;
        }
        if let Some(tag) = tf.primary_tag().or_else(|| tf.first_tag()) {
            if let Some(t) = tag.title() {
                if !t.trim().is_empty() {
                    title = t.into_owned();
                }
            }
            if let Some(a) = tag.artist() {
                if !a.trim().is_empty() {
                    artist = a.into_owned();
                }
            }
            if let Some(al) = tag.album() {
                if !al.trim().is_empty() {
                    album = al.into_owned();
                }
            }
            album_artist = tag.get_string(&ItemKey::AlbumArtist).map(String::from);
            year = tag.year();
            genre = tag.genre().map(|g| g.into_owned());
            rg_track_gain_db = tag.get_string(&ItemKey::ReplayGainTrackGain).and_then(parse_rg_db);
            rg_track_peak = tag
                .get_string(&ItemKey::ReplayGainTrackPeak)
                .and_then(|s| s.trim().parse::<f32>().ok());
            rg_album_gain_db = tag.get_string(&ItemKey::ReplayGainAlbumGain).and_then(parse_rg_db);
            rg_album_peak = tag
                .get_string(&ItemKey::ReplayGainAlbumPeak)
                .and_then(|s| s.trim().parse::<f32>().ok());
        }
    }

    let track_id = compute_file_track_id(path, duration_ms, sample_rate, channels, None);
    Some(TrackEntry {
        track_id,
        path: path.to_path_buf(),
        title,
        artist,
        album,
        album_artist,
        year,
        genre,
        duration_ms,
        sample_rate,
        channels,
        format_label,
        cue_start_ms: None,
        cue_end_ms: None,
        rg_track_gain_db,
        rg_track_peak,
        rg_album_gain_db,
        rg_album_peak,
    })
}

/// 递归扫描目录（支持音频文件与 CUE 整轨分轨自动展开，跳过被 CUE 引用的整轨源文件防重复）。
pub fn scan_paths_for_tracks(inputs: &[PathBuf]) -> Vec<TrackEntry> {
    let mut files = Vec::new();
    for p in inputs {
        collect_media_files(p, &mut files);
    }

    let mut cue_referenced: HashSet<PathBuf> = HashSet::new();
    let mut out = Vec::new();

    // 1. 先处理 CUE 分轨
    for f in &files {
        if f.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("cue"))
            .unwrap_or(false)
        {
            if let Ok(bytes) = fs::read(f) {
                let cue_tracks = parse_cue_bytes(&bytes, f);
                for ct in cue_tracks {
                    if !ct.audio_file.exists() {
                        continue;
                    }
                    cue_referenced.insert(ct.audio_file.clone());
                    let base = read_track_entry(&ct.audio_file);
                    let total_dur = base.as_ref().map(|b| b.duration_ms).unwrap_or(0);
                    let sr = base.as_ref().map(|b| b.sample_rate).unwrap_or(44_100);
                    let ch = base.as_ref().map(|b| b.channels).unwrap_or(2);
                    let end_ms = ct.end_ms.unwrap_or(total_dur);
                    let dur = end_ms.saturating_sub(ct.start_ms);
                    let track_id = compute_file_track_id(
                        &ct.audio_file,
                        total_dur.max(end_ms),
                        sr,
                        ch,
                        Some((ct.start_ms, end_ms)),
                    );
                    out.push(TrackEntry {
                        track_id,
                        path: ct.audio_file.clone(),
                        title: ct.title,
                        artist: ct.performer,
                        album: ct.album,
                        album_artist: None,
                        year: base.as_ref().and_then(|b| b.year),
                        genre: base.as_ref().and_then(|b| b.genre.clone()),
                        duration_ms: dur,
                        sample_rate: sr,
                        channels: ch,
                        format_label: format!(
                            "CUE/{}",
                            ct.audio_file
                                .extension()
                                .and_then(|e| e.to_str())
                                .unwrap_or("FLAC")
                                .to_ascii_uppercase()
                        ),
                        cue_start_ms: Some(ct.start_ms),
                        cue_end_ms: ct.end_ms,
                        rg_track_gain_db: base.as_ref().and_then(|b| b.rg_track_gain_db),
                        rg_track_peak: base.as_ref().and_then(|b| b.rg_track_peak),
                        rg_album_gain_db: base.as_ref().and_then(|b| b.rg_album_gain_db),
                        rg_album_peak: base.as_ref().and_then(|b| b.rg_album_peak),
                    });
                }
            }
        }
    }

    // 2. 再处理独立音频文件
    for f in &files {
        if is_supported_audio_ext(f) && !cue_referenced.contains(f) {
            if let Some(entry) = read_track_entry(f) {
                out.push(entry);
            }
        }
    }
    out
}

fn collect_media_files(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_file() {
        out.push(path.to_path_buf());
        return;
    }
    let Ok(rd) = fs::read_dir(path) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            collect_media_files(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn normalize_lyric_stem(s: &str) -> String {
    let trimmed = s.trim();
    // 剥离常见音轨前缀如 "01. "、"01 - "、"01_"
    let stripped = trimmed
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start_matches(['.', '-', '_', ' ', '　']);
    let src = if stripped.is_empty() { trimmed } else { stripped };
    src.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_' | '.' | '(' | ')' | '[' | ']' | '（' | '）' | '【' | '】'))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn try_read_lyric_file(path: &Path, duration_ms: u64, onsets_ms: &[u64]) -> Option<(LyricsDoc, String)> {
    let bytes = fs::read(path).ok()?;
    let raw = decode_cjk_bytes(&bytes);
    let doc = parse_lrc(&raw, duration_ms, onsets_ms);
    if !doc.lines.is_empty() {
        Some((doc, raw))
    } else {
        None
    }
}

/// 歌词匹配优先级：
/// 1. 同目录同名 `.lrc` / `.srt` / `.txt`
/// 2. 同目录及 `lyrics/` / `lrc/` 子目录下按曲名 / `歌手 - 曲名` / 去序号模糊匹配
/// 3. 音频所有内嵌标签（遍历全部 tag，兼容 ID3v2 USLT / Vorbis LYRICS / UNSYNCEDLYRICS / MP4 ©lyr）
pub fn load_lyrics_for_track(track: &TrackEntry, onsets_ms: &[u64]) -> (LyricsDoc, String) {
    // 1. 同目录同名 .lrc / .srt / .txt
    for ext in ["lrc", "LRC", "srt", "txt"] {
        let cand = track.path.with_extension(ext);
        if let Some(found) = try_read_lyric_file(&cand, track.duration_ms, onsets_ms) {
            return found;
        }
    }

    // 2. 同目录及 lyrics/ lrc/ 子目录精准 + 模糊匹配
    if let Some(dir) = track.path.parent() {
        let search_dirs = [dir.to_path_buf(), dir.join("lyrics"), dir.join("lrc"), dir.join("Lyrics")];
        let exact_names = [
            format!("{}.lrc", track.title),
            format!("{} - {}.lrc", track.artist, track.title),
            format!("{} - {}.lrc", track.title, track.artist),
            format!("{}.srt", track.title),
        ];
        for sdir in &search_dirs {
            if !sdir.is_dir() {
                continue;
            }
            for name in &exact_names {
                if let Some(found) = try_read_lyric_file(&sdir.join(name), track.duration_ms, onsets_ms) {
                    return found;
                }
            }
        }
        // 模糊归一化匹配（自动忽略前导曲目序号如 "01 - 晴天.mp3" 匹配 "周杰伦 - 晴天.lrc"）
        let norm_title = normalize_lyric_stem(&track.title);
        let norm_stem = track
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(normalize_lyric_stem)
            .unwrap_or_default();
        if !norm_title.is_empty() || !norm_stem.is_empty() {
            for sdir in &search_dirs {
                let Ok(rd) = fs::read_dir(sdir) else { continue };
                for entry in rd.flatten() {
                    let p = entry.path();
                    let is_lyr = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "lrc" | "srt"))
                        .unwrap_or(false);
                    if !is_lyr {
                        continue;
                    }
                    let fnorm = p
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .map(normalize_lyric_stem)
                        .unwrap_or_default();
                    if fnorm.is_empty() {
                        continue;
                    }
                    let matched = (!norm_stem.is_empty() && (fnorm == norm_stem || fnorm.contains(&norm_stem)))
                        || (norm_title.chars().count() >= 2 && (fnorm == norm_title || fnorm.ends_with(&norm_title) || fnorm.starts_with(&norm_title)));
                    if matched {
                        if let Some(found) = try_read_lyric_file(&p, track.duration_ms, onsets_ms) {
                            return found;
                        }
                    }
                }
            }
        }
    }

    // 3. 遍历音频全部内嵌标签（不限于 primary_tag，兼容 USLT / UNSYNCEDLYRICS / LYRICS / SYNCEDLYRICS）
    if let Ok(probe) = Probe::open(&track.path) {
        if let Ok(tf) = probe.read() {
            for tag in tf.tags() {
                if let Some(raw) = tag.get_string(&ItemKey::Lyrics) {
                    let doc = parse_lrc(raw, track.duration_ms, onsets_ms);
                    if !doc.lines.is_empty() {
                        return (doc, raw.to_string());
                    }
                }
                for key_name in ["UNSYNCEDLYRICS", "SYNCEDLYRICS", "LYRICS", "UNSYNCED LYRICS"] {
                    let k = ItemKey::Unknown(key_name.to_string());
                    if let Some(raw) = tag.get_string(&k) {
                        let doc = parse_lrc(raw, track.duration_ms, onsets_ms);
                        if !doc.lines.is_empty() {
                            return (doc, raw.to_string());
                        }
                    }
                }
            }
        }
    }
    (LyricsDoc::default(), String::new())
}

/// 提取封面并缩放至 <= 256px 写入磁盘缓存，同时在 OKLab 空间提取审美主色与推荐色板。
pub fn load_or_cache_cover(track: &TrackEntry, cache_dir: &Path) -> Option<CoverArt> {
    let cached_png = cache_dir.join(format!("{}.png", track.track_id));
    let raw_img_bytes = if let Ok(b) = fs::read(&cached_png) {
        Some(b)
    } else {
        extract_raw_cover_bytes(&track.path)
    }?;

    let dyn_img = image::load_from_memory(&raw_img_bytes).ok()?;
    let thumb = if dyn_img.width() > 256 || dyn_img.height() > 256 {
        dyn_img.resize(256, 256, FilterType::Triangle)
    } else {
        dyn_img
    };

    if !cached_png.exists() {
        let _ = fs::create_dir_all(cache_dir);
        let _ = thumb.save(&cached_png);
    }

    let rgb = thumb.to_rgb8();
    let (palette_hint, accent_linear) = extract_cover_accent_and_palette(rgb.as_raw());
    let rgba_img = thumb.to_rgba8();
    Some(CoverArt {
        width: rgba_img.width(),
        height: rgba_img.height(),
        rgba: rgba_img.into_raw(),
        palette_hint,
        accent_linear,
    })
}

fn extract_raw_cover_bytes(audio_path: &Path) -> Option<Vec<u8>> {
    if let Ok(probe) = Probe::open(audio_path) {
        if let Ok(tf) = probe.read() {
            if let Some(tag) = tf.primary_tag().or_else(|| tf.first_tag()) {
                if let Some(pic) = tag.pictures().first() {
                    return Some(pic.data().to_vec());
                }
            }
        }
    }
    if let Some(dir) = audio_path.parent() {
        for name in ["cover.jpg", "cover.png", "folder.jpg", "folder.png", "front.jpg"] {
            let p = dir.join(name);
            if let Ok(b) = fs::read(p) {
                return Some(b);
            }
        }
    }
    None
}
