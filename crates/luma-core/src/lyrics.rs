//! LRC / 增强型逐字 LRC 解析器 + 编码自动识别（UTF-8 / GBK / Big5）+ 制作人员行清洗
//! + `[offset:]` 偏移校准 + 双语交错合并 + 无逐字时间戳估算（含间奏单字时长截断与 onset 吸附）。

use encoding_rs::{BIG5, GBK, UTF_16BE, UTF_16LE, UTF_8};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WordTiming {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub estimated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricLine {
    pub index: usize,
    pub time_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub translation: Option<String>,
    pub is_credit: bool,
    pub words: Vec<WordTiming>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LyricsDoc {
    pub offset_ms: i64,
    pub lines: Vec<LyricLine>,
    pub has_word_timings: bool,
    pub has_translation: bool,
}

/// 自动识别 UTF-8（含 BOM）/ GBK / Big5 字节流为 String，解决中文老歌 LRC/CUE 乱码。
pub fn decode_cjk_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (s, _, _) = UTF_16LE.decode(&bytes[2..]);
        return s.into_owned();
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (s, _, _) = UTF_16BE.decode(&bytes[2..]);
        return s.into_owned();
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    let (utf8_str, _, had_utf8_err) = UTF_8.decode(bytes);
    if !had_utf8_err {
        return utf8_str.into_owned();
    }
    let (gbk_str, _, had_gbk_err) = GBK.decode(bytes);
    if !had_gbk_err {
        return gbk_str.into_owned();
    }
    let (big5_str, _, _) = BIG5.decode(bytes);
    big5_str.into_owned()
}

/// 判断是否为制作人员元信息行（严禁参与情绪词典匹配与 LLM cues / echo_word 锚点）。
pub fn is_credit_line(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed
        .chars()
        .all(|c| matches!(c, '-' | '=' | '*' | '~' | '·' | '•' | '—' | '─' | ' ' | '　'))
    {
        return true;
    }
    let lower = trimmed.to_lowercase();
    const CN_EXACT_CONTAINS: [&str; 10] = [
        "纯音乐",
        "请欣赏",
        "qq音乐",
        "网易云音乐",
        "酷狗音乐",
        "酷我音乐",
        "歌词编辑",
        "lrc制作",
        "制作人",
        "版权声明",
    ];
    if CN_EXACT_CONTAINS.iter().any(|p| lower.contains(p)) {
        return true;
    }
    const CN_ROLES: [&str; 29] = [
        "作词", "作曲", "编曲", "混音", "制作", "词", "曲", "录音", "母带", "和声", "吉他",
        "贝斯", "鼓", "弦乐", "钢琴", "提琴", "小提琴", "大提琴", "监制", "出品", "发行",
        "版权", "企划", "统筹", "文案", "封面", "鸣谢", "演唱", "原唱",
    ];
    for role in CN_ROLES {
        if trimmed.starts_with(&format!("{role}："))
            || trimmed.starts_with(&format!("{role}:"))
            || trimmed.starts_with(&format!("{role} :"))
            || trimmed.starts_with(&format!("{role} ："))
        {
            return true;
        }
        if role.chars().count() >= 2
            && (trimmed.starts_with(&format!("{role} "))
                || trimmed.contains(&format!("{role}："))
                || trimmed.contains(&format!("{role}:")))
        {
            return true;
        }
    }
    const EN_PREFIXES: [&str; 16] = [
        "lyrics by",
        "composed by",
        "arranged by",
        "produced by",
        "mixed by",
        "mastered by",
        "written by",
        "music by",
        "vocal:",
        "lyricist:",
        "composer:",
        "arranger:",
        "op:",
        "sp:",
        "op：",
        "sp：",
    ];
    EN_PREFIXES.iter().any(|p| lower.starts_with(p))
}

fn parse_frac_ms(frac: &str) -> Option<u64> {
    let digits: String = frac.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
    match digits.len() {
        0 => Some(0),
        1 => digits.parse::<u64>().ok().map(|v| v * 100),
        2 => digits.parse::<u64>().ok().map(|v| v * 10),
        _ => digits[..3].parse::<u64>().ok(),
    }
}

fn parse_timestamp_ms(tag: &str) -> Option<u64> {
    let clean = tag.trim();
    let parts: Vec<&str> = clean.split(':').collect();
    match parts.len() {
        2 => {
            let mins: u64 = parts[0].trim().parse().ok()?;
            let sec_part = parts[1].trim();
            let (sec_whole, frac_ms) =
                if let Some((s, f)) = sec_part.split_once('.').or_else(|| sec_part.split_once(',')) {
                    (s.trim().parse::<u64>().ok()?, parse_frac_ms(f)?)
                } else {
                    (sec_part.parse::<u64>().ok()?, 0)
                };
            Some(mins * 60_000 + sec_whole * 1000 + frac_ms)
        }
        3 => {
            let p0 = parts[0].trim();
            let p1 = parts[1].trim();
            let p2 = parts[2].trim();
            if p2.contains('.') || p2.contains(',') {
                let hrs: u64 = p0.parse().ok()?;
                let mins: u64 = p1.parse().ok()?;
                let (s, f) = p2.split_once('.').or_else(|| p2.split_once(','))?;
                let secs: u64 = s.trim().parse().ok()?;
                let fm = parse_frac_ms(f)?;
                return Some(hrs * 3_600_000 + mins * 60_000 + secs * 1000 + fm);
            }
            let a: u64 = p0.parse().ok()?;
            let b: u64 = p1.parse().ok()?;
            if b < 60 && p2.len() <= 3 {
                let fm = parse_frac_ms(p2)?;
                return Some(a * 60_000 + b * 1000 + fm);
            }
            let c: u64 = p2.parse().ok()?;
            Some(a * 3_600_000 + b * 60_000 + c * 1000)
        }
        _ => None,
    }
}

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn has_non_cjk_script(s: &str) -> bool {
    s.chars().any(|c| {
        c.is_ascii_alphabetic()
            || ('\u{3040}'..='\u{30FF}').contains(&c)
            || ('\u{AC00}'..='\u{D7AF}').contains(&c)
    })
}

fn split_inline_bilingual(line: &str) -> (String, Option<String>) {
    for sep in [" / ", " ｜ ", " | ", "／"] {
        if let Some((left, right)) = line.split_once(sep) {
            let l = left.trim();
            let r = right.trim();
            if !l.is_empty()
                && !r.is_empty()
                && ((has_non_cjk_script(l) && has_cjk(r)) || (has_cjk(l) && has_non_cjk_script(r)))
            {
                return (l.to_string(), Some(r.to_string()));
            }
        }
    }
    (line.to_string(), None)
}

fn parse_srt_entries(raw_text: &str) -> Vec<(u64, String, Vec<WordTiming>)> {
    let mut out = Vec::new();
    let mut cur_ts: Option<u64> = None;
    let mut cur_lines: Vec<String> = Vec::new();

    for raw_line in raw_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            if let Some(ts) = cur_ts.take() {
                if !cur_lines.is_empty() {
                    out.push((ts, cur_lines.join(" / "), Vec::new()));
                    cur_lines.clear();
                }
            }
            continue;
        }
        if let Some((start_part, _)) = line.split_once("-->") {
            if let Some(ts) = parse_timestamp_ms(start_part) {
                cur_ts = Some(ts);
                cur_lines.clear();
                continue;
            }
        }
        if cur_ts.is_some() {
            cur_lines.push(line.to_string());
        }
    }
    if let Some(ts) = cur_ts {
        if !cur_lines.is_empty() {
            out.push((ts, cur_lines.join(" / "), Vec::new()));
        }
    }
    out
}

/// 解析增强型逐字标签 `<mm:ss.xx>词`。
fn parse_enhanced_words(raw: &str, line_start_ms: u64) -> (String, Vec<WordTiming>) {
    if !raw.contains('<') || !raw.contains('>') {
        return (raw.trim().to_string(), Vec::new());
    }
    let mut words = Vec::new();
    let mut plain = String::new();
    let mut cur_time = line_start_ms;
    let mut rest = raw;

    while let Some(lt) = rest.find('<') {
        let before = &rest[..lt];
        if !before.is_empty() {
            plain.push_str(before);
            words.push(WordTiming {
                start_ms: cur_time,
                end_ms: cur_time,
                text: before.to_string(),
                estimated: false,
            });
        }
        let after_lt = &rest[lt + 1..];
        if let Some(gt) = after_lt.find('>') {
            let tag = &after_lt[..gt];
            if let Some(ms) = parse_timestamp_ms(tag) {
                if let Some(prev) = words.last_mut() {
                    prev.end_ms = ms.max(prev.start_ms);
                }
                cur_time = ms;
            }
            rest = &after_lt[gt + 1..];
        } else {
            plain.push_str(rest);
            break;
        }
    }
    if !rest.is_empty() {
        plain.push_str(rest);
        words.push(WordTiming {
            start_ms: cur_time,
            end_ms: cur_time + 400,
            text: rest.to_string(),
            estimated: false,
        });
    }
    (plain.trim().to_string(), words)
}

/// 解析标准 / 增强型逐字 / 双语 LRC，并自动为无逐字时间戳的行估算逐字进度（可选 onset 吸附）。
pub fn parse_lrc(raw_text: &str, duration_ms: u64, onsets_ms: &[u64]) -> LyricsDoc {
    let mut offset_ms = 0i64;
    let mut entries: Vec<(u64, String, Vec<WordTiming>)> = Vec::new();

    for raw_line in raw_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        // 解析 [offset:±ms]
        if let Some(rest) = line.strip_prefix("[offset:") {
            if let Some(end) = rest.find(']') {
                if let Ok(v) = rest[..end].trim().parse::<i64>() {
                    offset_ms = v;
                }
            }
            continue;
        }

        // 支持一行多时间戳 [00:12.00][01:04.00]歌词
        let mut timestamps = Vec::new();
        let mut cursor = line;
        while let Some(after_open) = cursor.strip_prefix('[') {
            if let Some(close) = after_open.find(']') {
                let tag = &after_open[..close];
                if let Some(ms) = parse_timestamp_ms(tag) {
                    timestamps.push(ms);
                    cursor = &after_open[close + 1..];
                    continue;
                }
            }
            break;
        }

        if timestamps.is_empty() {
            continue;
        }
        let body = cursor.trim();
        if body.is_empty() {
            continue;
        }

        for ts in timestamps {
            let (plain, words) = parse_enhanced_words(body, ts);
            if !plain.is_empty() {
                entries.push((ts, plain, words));
            }
        }
    }

    if entries.is_empty() && raw_text.contains("-->") {
        entries = parse_srt_entries(raw_text);
    }
    if entries.is_empty() {
        let plain_lines: Vec<String> = raw_text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !(l.starts_with('[') && l.ends_with(']')))
            .map(String::from)
            .collect();
        if plain_lines.len() >= 2 {
            let eff_dur = duration_ms.max((plain_lines.len() as u64) * 3500);
            let start_pad = (eff_dur as f64 * 0.05) as u64;
            let usable = (eff_dur as f64 * 0.90) as u64;
            let step = (usable / plain_lines.len().max(1) as u64).max(1500);
            for (i, text) in plain_lines.into_iter().enumerate() {
                entries.push((start_pad + i as u64 * step, text, Vec::new()));
            }
        }
    }

    entries.sort_by_key(|e| e.0);

    // 合并相同时间戳的双语行（原文 + 译文）
    let mut merged: Vec<LyricLine> = Vec::new();
    let mut has_translation = false;
    let mut has_word_timings = false;

    for (ts, raw_line_text, words) in entries {
        let (text, inline_tr) = split_inline_bilingual(&raw_line_text);
        if inline_tr.is_none() {
            if let Some(last) = merged.last_mut() {
                let near_same = ts.abs_diff(last.time_ms) <= 150;
                if near_same
                    && last.translation.is_none()
                    && !last.is_credit
                    && !is_credit_line(&text)
                    && last.text != text
                {
                    last.translation = Some(text);
                    has_translation = true;
                    continue;
                }
            }
        }
        let is_title_banner = merged.is_empty()
            && ts <= 3000
            && text.contains(" - ")
            && text.chars().count() <= 36;
        let is_credit = is_credit_line(&text) || is_title_banner;
        if inline_tr.is_some() {
            has_translation = true;
        }
        if !words.is_empty() {
            has_word_timings = true;
        }
        merged.push(LyricLine {
            index: merged.len(),
            time_ms: ts,
            end_ms: ts + 4000,
            text,
            translation: inline_tr,
            is_credit,
            words,
        });
    }

    // 计算每行结束时间并对无逐字时间的行执行字符权重 + 间奏截断 + onset 吸附估算
    let total = merged.len();
    for i in 0..total {
        let start = merged[i].time_ms;
        let next_start = if i + 1 < total {
            merged[i + 1].time_ms
        } else {
            duration_ms.max(start + 4000)
        };
        let char_count = merged[i].text.chars().count().max(1) as u64;
        // 间奏保护：单字最大持续时间上限 650ms，避免最后一句撞上 30s 间奏被拉长
        let max_sing_span = (char_count * 650).clamp(1800, 12_000);
        let end = next_start.min(start + max_sing_span).max(start + 500);
        merged[i].end_ms = end;

        if merged[i].words.is_empty() && !merged[i].is_credit {
            merged[i].words = estimate_words(&merged[i].text, start, end, onsets_ms);
        } else if let Some(last_w) = merged[i].words.last_mut() {
            if last_w.end_ms <= last_w.start_ms {
                last_w.end_ms = end;
            }
        }
    }

    LyricsDoc {
        offset_ms,
        lines: merged,
        has_word_timings,
        has_translation,
    }
}

fn char_weight(c: char) -> f32 {
    if c.is_whitespace() || c.is_ascii_punctuation() || "，。！？、；：‘’“”（）【】《》—…".contains(c) {
        0.0
    } else if c.is_ascii_alphanumeric() {
        0.45
    } else {
        1.0 // CJK 汉字 / 假名 / 韩文
    }
}

fn estimate_words(text: &str, start_ms: u64, end_ms: u64, onsets_ms: &[u64]) -> Vec<WordTiming> {
    // 中文按单字，英文按词切分
    let mut chunks: Vec<(String, f32)> = Vec::new();
    let mut ascii_buf = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '\'' {
            ascii_buf.push(ch);
        } else {
            if !ascii_buf.is_empty() {
                let w = (ascii_buf.len() as f32 * 0.45).clamp(0.8, 2.5);
                chunks.push((std::mem::take(&mut ascii_buf), w));
            }
            chunks.push((ch.to_string(), char_weight(ch)));
        }
    }
    if !ascii_buf.is_empty() {
        let w = (ascii_buf.len() as f32 * 0.45).clamp(0.8, 2.5);
        chunks.push((ascii_buf, w));
    }

    let total_w: f32 = chunks.iter().map(|c| c.1).sum::<f32>().max(1.0);
    let span = end_ms.saturating_sub(start_ms).max(100) as f32;
    let mut acc_w = 0.0f32;
    let mut out = Vec::with_capacity(chunks.len());

    for (tok, w) in chunks {
        let mut ws = start_ms + (span * (acc_w / total_w)) as u64;
        acc_w += w;
        let we = start_ms + (span * (acc_w / total_w)) as u64;
        // 若有离线 onset，吸附到 ±120ms 内最近人声瞬态
        if w > 0.0 && !onsets_ms.is_empty() {
            let idx = onsets_ms.partition_point(|&o| o < ws);
            let best = [idx.checked_sub(1).and_then(|j| onsets_ms.get(j)), onsets_ms.get(idx)]
                .into_iter()
                .flatten()
                .min_by_key(|&&o| o.abs_diff(ws));
            if let Some(&o) = best {
                if o.abs_diff(ws) <= 120 && o >= start_ms && o < we {
                    ws = o;
                }
            }
        }
        out.push(WordTiming {
            start_ms: ws,
            end_ms: we.max(ws + 40),
            text: tok,
            estimated: true,
        });
    }
    out
}

impl LyricsDoc {
    /// 查询可闻时间 `t_ms`（结合 user_offset_ms）下的当前行、行内进度与逐字进度。
    pub fn query(&self, t_ms: u64, user_offset_ms: i64) -> (Option<usize>, f32, f32, f32) {
        if self.lines.is_empty() {
            return (None, 0.0, 0.0, 0.0);
        }
        let eff_t = (t_ms as i64 + self.offset_ms + user_offset_ms).max(0) as u64;
        let pos = self.lines.partition_point(|l| l.time_ms <= eff_t);
        if pos == 0 {
            return (None, 0.0, 0.0, 0.0);
        }
        let idx = pos - 1;
        let line = &self.lines[idx];
        let line_span = line.end_ms.saturating_sub(line.time_ms).max(1) as f32;
        let line_prog = (eff_t.saturating_sub(line.time_ms) as f32 / line_span).clamp(0.0, 1.0);

        let word_prog = if line.words.is_empty() {
            line_prog
        } else {
            let wpos = line.words.partition_point(|w| w.start_ms <= eff_t);
            let wi = wpos.saturating_sub(1);
            let w = &line.words[wi];
            let wspan = w.end_ms.saturating_sub(w.start_ms).max(1) as f32;
            let inner = (eff_t.saturating_sub(w.start_ms) as f32 / wspan).clamp(0.0, 1.0);
            let raw = (wi as f32 + inner) / line.words.len() as f32;
            // 估算结果打 7 折强度平滑，掩盖细微误差
            if w.estimated {
                (raw * 0.7 + line_prog * 0.3).clamp(0.0, 1.0)
            } else {
                raw.clamp(0.0, 1.0)
            }
        };
        let norm_idx = idx as f32 / self.lines.len().max(1) as f32;
        (Some(idx), line_prog, word_prog, norm_idx)
    }

    /// 供 LLM 使用的已清洗有效歌词列表（自动过滤制作人员行）。
    pub fn clean_lines_for_llm(&self) -> Vec<(usize, u64, &str)> {
        self.lines
            .iter()
            .filter(|l| !l.is_credit)
            .map(|l| (l.index, l.time_ms, l.text.as_str()))
            .collect()
    }

    /// 供 LLM 使用的完整双语歌词列表（保留原文 + 中文译文，显著提升英/日/韩歌词语义理解）。
    pub fn clean_lines_rich(&self) -> Vec<(usize, u64, &str, Option<&str>)> {
        self.lines
            .iter()
            .filter(|l| !l.is_credit)
            .map(|l| (l.index, l.time_ms, l.text.as_str(), l.translation.as_deref()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_world_netease_qq_colon_utf16_bilingual_and_srt() {
        let messy_lrc = "\
[00:00:00]周杰伦 - 晴天
[00:01.00]词：周杰伦
[00:02.00]弦乐：国际首席爱乐乐团
[00:03.00]OP：杰威尔音乐
[00:12:34]故事的小黄花 从出生那年就飘着
[00:25.10]I set fire to the rain
[00:25.14]我在雨中燃起烈火
[00:38.00]夜に駆ける / 奔向夜晚
";
        let doc = parse_lrc(messy_lrc, 240_000, &[]);
        let clean = doc.clean_lines_rich();
        assert_eq!(clean.len(), 3, "应精确过滤 4 条标题/制作人员行，保留 3 条真实歌词");
        assert_eq!(clean[0].1, 12_340);
        assert!(clean[0].2.contains("小黄花"));
        assert_eq!(clean[1].3, Some("我在雨中燃起烈火"));
        assert_eq!(clean[2].2, "夜に駆ける");
        assert_eq!(clean[2].3, Some("奔向夜晚"));

        let mut utf16 = vec![0xFFu8, 0xFEu8];
        for cu in "[00:10.00]天青色等烟雨".encode_utf16() {
            utf16.extend_from_slice(&cu.to_le_bytes());
        }
        assert!(decode_cjk_bytes(&utf16).contains("天青色等烟雨"));

        let srt = "1\n00:00:08,500 --> 00:00:12,000\n夜空中最亮的星\n\n2\n00:00:14,000 --> 00:00:18,000\n能否听清\n";
        let srt_doc = parse_lrc(srt, 180_000, &[]);
        assert_eq!(srt_doc.lines.len(), 2);
        assert_eq!(srt_doc.lines[0].time_ms, 8500);

        let plain = "和我在成都的街头走一走\n直到所有的灯都熄灭了也不停留\n你会挽着我的衣袖\n";
        let plain_doc = parse_lrc(plain, 210_000, &[]);
        assert_eq!(plain_doc.lines.len(), 3);
        assert!(plain_doc.lines[1].time_ms > plain_doc.lines[0].time_ms);
    }

    #[test]
    fn parses_bilingual_enhanced_lrc_and_filters_credits() {
        let lrc = "\
[offset:100]
[00:01.00]作词：张三
[00:05.00]<00:05.00>窗<00:05.50>外<00:06.00>的雨
[00:05.00]Rain outside the window
[00:45.00]最后一句
";
        let doc = parse_lrc(lrc, 90_000, &[5020, 45050]);
        assert_eq!(doc.offset_ms, 100);
        assert!(doc.has_translation);
        assert!(doc.has_word_timings);
        assert!(doc.lines[0].is_credit);
        assert!(!doc.lines[1].is_credit);
        assert_eq!(doc.lines[1].translation.as_deref(), Some("Rain outside the window"));
        // 最后一句虽然离 90s 还有 45s 间奏，但应被单字最大时长截断在 <= 12s 内
        assert!(doc.lines[2].end_ms - doc.lines[2].time_ms <= 12_000);
        assert_eq!(doc.clean_lines_for_llm().len(), 2);
    }

    #[test]
    fn decodes_gbk_bytes_cleanly() {
        let (gbk_bytes, _, _) = GBK.encode("[00:10.00]窗外的雨停在第三条街");
        let text = decode_cjk_bytes(&gbk_bytes);
        assert!(text.contains("第三条街"));
    }
}
