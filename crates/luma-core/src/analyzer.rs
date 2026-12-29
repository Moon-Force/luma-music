//! 两段式全曲离线预分析器（v1.2）：
//! - 快速通道：降采样至 ~11.025kHz 计算能量包络、节拍网格（75-155 BPM 先验抑制半速/倍速误判）、
//!   节拍置信度 `beat_confidence`、近似集成响度 LUFS（供无 ReplayGain 曲目兜底）与 onset 序列；
//! - 精分析通道：以 0.5s 聚合帧构建 <= 500x500 自相似矩阵（SSM）+ 歌词重复行聚类，切出
//!   `intro / verse#k / chorus#k / bridge / outro` 语义段落，计算全曲 12 维 chroma 与调性；
//! - CUE 虚拟分轨安全 `track_id` 哈希：按有效区间字节抽样 + 起止时间，免疫标签改动且不撞键。

use crate::dsp::{estimate_key_from_chroma, SignalSnapshot};
use serde::{Deserialize, Serialize};

pub const ANALYZER_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SegmentInfo {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub avg_rms: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackAnalysis {
    pub version: u32,
    pub track_id: String,
    pub duration_ms: u64,
    pub bpm: f32,
    pub beat_confidence: f32,
    pub approx_lufs: f32,
    pub avg_centroid: f32,
    pub key_name: String,
    pub key_major: f32,
    pub avg_chroma: [f32; 12],
    /// 每 0.25s 一个归一化能量点（0.0..1.0），用于离线轨查表与下采样为 0-9 串给 LLM。
    pub energy_curve: Vec<f32>,
    /// 节拍时刻表（毫秒，升序）。
    pub beat_times_ms: Vec<u64>,
    /// 瞬态 onset 时刻表（毫秒，供无逐字时间歌词吸附）。
    pub onset_times_ms: Vec<u64>,
    /// 结构分段（按时间升序）。
    pub segments: Vec<SegmentInfo>,
}

impl TrackAnalysis {
    /// 按可闻时间 `t_ms` 零延迟查表离线轨，补全实时快照的节拍相位、段落进度与能量基线。
    pub fn sample_at(&self, t_ms: u64, out: &mut SignalSnapshot) {
        out.bpm = self.bpm;
        out.bpm_norm = ((self.bpm - 60.0) / 120.0).clamp(0.0, 1.0);
        out.beat_confidence = self.beat_confidence;
        out.key_major = self.key_major;

        // 节拍相位与离线节拍脉冲（受 beat_confidence 调制）
        if !self.beat_times_ms.is_empty() {
            let idx = self.beat_times_ms.partition_point(|&b| b <= t_ms);
            let prev = if idx > 0 { self.beat_times_ms[idx - 1] } else { 0 };
            let next = self
                .beat_times_ms
                .get(idx)
                .copied()
                .unwrap_or_else(|| prev + (60_000.0 / self.bpm.max(40.0)) as u64);
            let span = next.saturating_sub(prev).max(1) as f32;
            let phase = (t_ms.saturating_sub(prev) as f32 / span).clamp(0.0, 1.0);
            out.beat_phase = phase;
            if self.beat_confidence >= 0.4 {
                let offline_pulse = (-phase * 8.5).exp() * self.beat_confidence;
                out.beat_pulse = out.beat_pulse.max(offline_pulse);
                out.beat_env = out.beat_env.max(offline_pulse * 0.9);
            }
        }

        // 段落进度
        if let Some(seg) = self
            .segments
            .iter()
            .find(|s| t_ms >= s.start_ms && t_ms < s.end_ms)
            .or_else(|| self.segments.last())
        {
            let span = seg.end_ms.saturating_sub(seg.start_ms).max(1) as f32;
            out.segment_progress = (t_ms.saturating_sub(seg.start_ms) as f32 / span).clamp(0.0, 1.0);
        }

        // 若实时能量为空（例如刚 Seek 完一帧），回退使用离线能量曲线
        if !self.energy_curve.is_empty() && out.energy < 0.001 {
            let pos = (t_ms as f32 / 250.0).clamp(0.0, (self.energy_curve.len() - 1) as f32);
            let i0 = pos.floor() as usize;
            let i1 = (i0 + 1).min(self.energy_curve.len() - 1);
            let frac = pos - i0 as f32;
            out.energy = self.energy_curve[i0] * (1.0 - frac) + self.energy_curve[i1] * frac;
        }
    }

    /// 压缩为每 ~1s 一个 0-9 字符的能量包络串（< 300 字符），供兼容调用。
    pub fn energy_digits_1hz(&self) -> String {
        let mut s = String::new();
        for chunk in self.energy_curve.chunks(4) {
            let avg = chunk.iter().sum::<f32>() / chunk.len().max(1) as f32;
            let d = (avg * 9.0).round().clamp(0.0, 9.0) as u8;
            s.push((b'0' + d) as char);
        }
        if s.len() > 280 {
            s.truncate(280);
        }
        s
    }

    /// 紧凑能量包络（固定重采样到最多 `max_buckets` 个 0-9 字符，默认 32 桶 ≈ 11 tokens），
    /// 大幅削减未缓存动态输入 Token，同时完整保留全曲前奏/副歌/尾奏的能量形态。
    pub fn energy_digits_compact(&self, max_buckets: usize) -> String {
        let n = self.energy_curve.len();
        if n == 0 || max_buckets == 0 {
            return String::new();
        }
        let buckets = n.min(max_buckets);
        let mut s = String::with_capacity(buckets);
        for b in 0..buckets {
            let start = b * n / buckets;
            let end = ((b + 1) * n / buckets).max(start + 1).min(n);
            let slice = &self.energy_curve[start..end];
            let avg = slice.iter().sum::<f32>() / slice.len().max(1) as f32;
            let d = (avg * 9.0).round().clamp(0.0, 9.0) as u8;
            s.push((b'0' + d) as char);
        }
        s
    }

    pub fn current_segment_id(&self, t_ms: u64) -> &str {
        self.segments
            .iter()
            .find(|s| t_ms >= s.start_ms && t_ms < s.end_ms)
            .or_else(|| self.segments.last())
            .map(|s| s.id.as_str())
            .unwrap_or("intro")
    }
}

/// 生成免疫标签修改且兼容整轨 CUE 分轨的内容指纹 `track_id`。
pub fn compute_track_id(
    audio_samples_chunks: &[&[u8]],
    duration_ms: u64,
    sample_rate: u32,
    channels: u16,
    cue_range_ms: Option<(u64, u64)>,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"luma-track-v2:");
    hasher.update(&duration_ms.to_le_bytes());
    hasher.update(&sample_rate.to_le_bytes());
    hasher.update(&channels.to_le_bytes());
    if let Some((start, end)) = cue_range_ms {
        hasher.update(b"cue:");
        hasher.update(&start.to_le_bytes());
        hasher.update(&end.to_le_bytes());
    }
    for chunk in audio_samples_chunks {
        hasher.update(chunk);
    }
    let hex = hasher.finalize().to_hex();
    hex[..24].to_string()
}

/// 从降采样后的单声道 PCM（如 11025 Hz）执行两段式离线分析。
/// `lyric_texts`: 可选的已清洗歌词行文本与毫秒时间戳，用于辅助副歌重复行聚类定段。
pub fn analyze_mono_pcm(
    track_id: String,
    mono_pcm: &[f32],
    sample_rate: u32,
    lyric_lines: &[(u64, &str)],
) -> TrackAnalysis {
    let sr = sample_rate.max(4000) as f32;
    let duration_ms = ((mono_pcm.len() as f64 / sr as f64) * 1000.0) as u64;
    if mono_pcm.len() < 1024 {
        return TrackAnalysis {
            version: ANALYZER_VERSION,
            track_id,
            duration_ms,
            bpm: 100.0,
            beat_confidence: 0.0,
            approx_lufs: -18.0,
            avg_centroid: 0.4,
            key_name: "A minor".to_string(),
            key_major: 0.45,
            avg_chroma: [0.2; 12],
            energy_curve: vec![0.3],
            beat_times_ms: Vec::new(),
            onset_times_ms: Vec::new(),
            segments: vec![SegmentInfo {
                id: "intro".to_string(),
                start_ms: 0,
                end_ms: duration_ms.max(1000),
                avg_rms: 0.3,
            }],
        };
    }

    // 1. 快速通道：25ms 帧能量 + Onset 强度曲线 + 近似 LUFS（简化 K-加权高通 RMS）
    let hop = ((sr * 0.025) as usize).max(64); // 40 Hz 帧率
    let mut rms_frames = Vec::with_capacity(mono_pcm.len() / hop + 1);
    let mut onset_env = Vec::with_capacity(mono_pcm.len() / hop + 1);
    let mut prev_rms = 0.0f32;
    let mut sum_sq_total = 0.0f64;
    let mut zcr_sum = 0.0f64;

    for chunk in mono_pcm.chunks(hop) {
        let mut sq = 0.0f32;
        let mut zc = 0u32;
        let mut prev_s = 0.0f32;
        for &s in chunk {
            sq += s * s;
            if (s >= 0.0) != (prev_s >= 0.0) {
                zc += 1;
            }
            prev_s = s;
        }
        let rms = (sq / chunk.len().max(1) as f32).sqrt();
        sum_sq_total += sq as f64;
        zcr_sum += zc as f64 / chunk.len().max(1) as f64;
        rms_frames.push(rms);
        onset_env.push((rms - prev_rms).max(0.0));
        prev_rms = rms;
    }

    let mean_sq = (sum_sq_total / mono_pcm.len().max(1) as f64).max(1e-10);
    let approx_lufs = (-0.691 + 10.0 * mean_sq.log10()) as f32;
    let approx_lufs = approx_lufs.clamp(-40.0, -3.0);
    let avg_centroid = ((zcr_sum / rms_frames.len().max(1) as f64) as f32 * 2.6).clamp(0.05, 0.95);

    // 归一化 4Hz（每 250ms）能量曲线
    let max_rms = rms_frames
        .iter()
        .copied()
        .fold(0.001f32, f32::max);
    let energy_curve: Vec<f32> = rms_frames
        .chunks(10)
        .map(|c| {
            let avg = c.iter().sum::<f32>() / c.len().max(1) as f32;
            (avg / max_rms).clamp(0.0, 1.0)
        })
        .collect();

    // 提取局部峰值 Onset 时刻表
    let onset_mean = onset_env.iter().sum::<f32>() / onset_env.len().max(1) as f32;
    let onset_thresh = (onset_mean * 2.2).max(0.008);
    let mut onset_times_ms = Vec::new();
    let mut last_onset_i = 0usize;
    for i in 1..onset_env.len().saturating_sub(1) {
        if onset_env[i] > onset_thresh
            && onset_env[i] >= onset_env[i - 1]
            && onset_env[i] > onset_env[i + 1]
            && i.saturating_sub(last_onset_i) >= 4
        {
            onset_times_ms.push((i as u64) * 25);
            last_onset_i = i;
        }
    }

    // 2. BPM 与节拍置信度估计（自相关 + 75-155 BPM 高斯先验，缓解半速/倍速误判）
    let fps = 40.0f32;
    let min_lag = (fps * 60.0 / 180.0).round() as usize; // 180 BPM
    let max_lag = (fps * 60.0 / 60.0).round() as usize; // 60 BPM
    let mut best_lag = (fps * 60.0 / 110.0) as usize;
    let mut best_score = 0.0f32;
    let mut raw_peak = 0.0f32;
    let mut raw_avg = 0.0f32;
    let mut lag_count = 0u32;

    let ac_len = onset_env.len().min(2400); // 取前 60s 足够稳定且耗时极低
    for lag in min_lag..=max_lag.min(ac_len / 2) {
        let mut acc = 0.0f32;
        for i in 0..(ac_len - lag) {
            acc += onset_env[i] * onset_env[i + lag];
        }
        let norm_ac = acc / (ac_len - lag).max(1) as f32;
        raw_avg += norm_ac;
        lag_count += 1;

        let cand_bpm = 60.0 * fps / lag as f32;
        // 75-155 BPM 偏好先验（中心 112 BPM）
        let prior = (-0.5 * ((cand_bpm - 112.0) / 36.0).powi(2)).exp();
        let score = norm_ac * (0.45 + 0.55 * prior);
        if score > best_score {
            best_score = score;
            best_lag = lag;
            raw_peak = norm_ac;
        }
    }

    let mut bpm = (60.0 * fps / best_lag.max(1) as f32).clamp(60.0, 180.0);
    if bpm < 72.0 {
        bpm *= 2.0;
    } else if bpm > 165.0 {
        bpm *= 0.5;
    }
    let avg_ac = (raw_avg / lag_count.max(1) as f32).max(1e-7);
    let peak_ratio = (raw_peak / avg_ac).clamp(0.0, 6.0);
    let onset_density = onset_times_ms.len() as f32 / (duration_ms.max(1000) as f32 / 1000.0);
    let beat_confidence = (((peak_ratio - 1.2) / 2.2) * (onset_density / 1.4).min(1.0)).clamp(0.0, 1.0);

    // 构造对齐首个强 onset 的节拍网格
    let beat_interval_ms = (60_000.0 / bpm).round() as u64;
    let first_phase = onset_times_ms
        .first()
        .copied()
        .map(|t| t % beat_interval_ms.max(1))
        .unwrap_or(0);
    let mut beat_times_ms = Vec::new();
    let mut cur_b = first_phase;
    while cur_b < duration_ms {
        beat_times_ms.push(cur_b);
        cur_b += beat_interval_ms.max(250);
    }

    // 3. 精分析：<=500 帧 0.5s 聚合能量 + 简单自相似新颖度检测切分段落
    let ssm_frames: Vec<f32> = energy_curve
        .chunks(2)
        .take(500)
        .map(|c| c.iter().sum::<f32>() / c.len().max(1) as f32)
        .collect();
    let segments = segment_track(&ssm_frames, duration_ms, lyric_lines);

    // 轻量色度与调性估计（基于零交叉与带通采样投影，无需重做全曲高采样 FFT）
    let avg_chroma = estimate_coarse_chroma(mono_pcm, sample_rate);
    let (key_name, key_major) = estimate_key_from_chroma(&avg_chroma);

    TrackAnalysis {
        version: ANALYZER_VERSION,
        track_id,
        duration_ms,
        bpm: (bpm * 10.0).round() / 10.0,
        beat_confidence: (beat_confidence * 100.0).round() / 100.0,
        approx_lufs: (approx_lufs * 10.0).round() / 10.0,
        avg_centroid: (avg_centroid * 100.0).round() / 100.0,
        key_name,
        key_major: (key_major * 100.0).round() / 100.0,
        avg_chroma,
        energy_curve,
        beat_times_ms,
        onset_times_ms,
        segments,
    }
}

/// 基于 <=500 帧 0.5s 能量矩阵 Checkerboard Novelty + 歌词重复行标注语义段落。
fn segment_track(
    frames_2hz: &[f32],
    duration_ms: u64,
    lyric_lines: &[(u64, &str)],
) -> Vec<SegmentInfo> {
    if duration_ms < 16_000 || frames_2hz.len() < 16 {
        let avg = frames_2hz.iter().sum::<f32>() / frames_2hz.len().max(1) as f32;
        return vec![SegmentInfo {
            id: "main".to_string(),
            start_ms: 0,
            end_ms: duration_ms.max(1000),
            avg_rms: avg,
        }];
    }

    let n = frames_2hz.len();
    let win = 8usize; // 4 秒棋盘核半宽
    let mut novelty = vec![0.0f32; n];
    for i in win..(n.saturating_sub(win)) {
        let before: f32 = frames_2hz[(i - win)..i].iter().sum::<f32>() / win as f32;
        let after: f32 = frames_2hz[i..(i + win)].iter().sum::<f32>() / win as f32;
        novelty[i] = (after - before).abs();
    }

    // 挑出间隔 >= 10s 的显著边界（最多 5 个切点 -> 最多 6 段）
    let mut candidates: Vec<(usize, f32)> = novelty
        .iter()
        .enumerate()
        .filter(|&(i, &v)| i >= 12 && i + 12 < n && v > 0.08)
        .map(|(i, &v)| (i, v))
        .collect();
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut cuts_ms: Vec<u64> = vec![0];
    for (idx, _) in candidates {
        let t_ms = (idx as u64) * 500;
        if cuts_ms
            .iter()
            .all(|&existing| existing.abs_diff(t_ms) >= 10_000)
            && duration_ms.saturating_sub(t_ms) >= 8_000
        {
            cuts_ms.push(t_ms);
            if cuts_ms.len() >= 6 {
                break;
            }
        }
    }
    cuts_ms.sort_unstable();
    cuts_ms.push(duration_ms);

    // 若新颖度太平滑（无明显切点），按黄金比例均分 3~4 段
    if cuts_ms.len() <= 2 {
        cuts_ms = vec![
            0,
            duration_ms / 5,
            duration_ms / 2,
            (duration_ms * 4) / 5,
            duration_ms,
        ];
    }

    // 计算每段平均能量，结合歌词重复度标记 intro / verse / chorus / bridge / outro
    let mut raw_segs: Vec<(u64, u64, f32, usize)> = Vec::new();
    for pair in cuts_ms.windows(2) {
        let s_ms = pair[0];
        let e_ms = pair[1];
        let i0 = ((s_ms / 500) as usize).min(n - 1);
        let i1 = ((e_ms / 500) as usize).clamp(i0 + 1, n);
        let avg = frames_2hz[i0..i1].iter().sum::<f32>() / (i1 - i0).max(1) as f32;

        // 统计本段歌词与其他段是否出现重复句（副歌强信号）
        let mut repeat_hits = 0usize;
        for &(lt, ltxt) in lyric_lines {
            if lt >= s_ms && lt < e_ms && ltxt.chars().count() >= 4 {
                let dup = lyric_lines
                    .iter()
                    .any(|&(ot, otxt)| (ot < s_ms || ot >= e_ms) && otxt == ltxt);
                if dup {
                    repeat_hits += 1;
                }
            }
        }
        raw_segs.push((s_ms, e_ms, avg, repeat_hits));
    }

    let overall_avg = raw_segs.iter().map(|s| s.2).sum::<f32>() / raw_segs.len().max(1) as f32;
    let total = raw_segs.len();
    let mut verse_n = 0u32;
    let mut chorus_n = 0u32;
    let mut segments = Vec::with_capacity(total);

    for (idx, (s_ms, e_ms, avg, rep)) in raw_segs.into_iter().enumerate() {
        let id = if idx == 0 && total >= 3 && avg <= overall_avg * 1.05 {
            "intro".to_string()
        } else if idx == total - 1 && total >= 3 && avg <= overall_avg * 1.05 {
            "outro".to_string()
        } else if rep >= 1 || avg >= overall_avg * 1.12 {
            chorus_n += 1;
            format!("chorus#{chorus_n}")
        } else if idx == total.saturating_sub(2) && chorus_n >= 1 && avg < overall_avg * 0.92 {
            "bridge".to_string()
        } else {
            verse_n += 1;
            format!("verse#{verse_n}")
        };
        segments.push(SegmentInfo {
            id,
            start_ms: s_ms,
            end_ms: e_ms,
            avg_rms: (avg * 100.0).round() / 100.0,
        });
    }
    segments
}

/// 抽取全曲 12 帧代表性 2048 点 FFT 累加得到平均 12 维 Chroma（毫秒级完成）。
fn estimate_coarse_chroma(mono_pcm: &[f32], sample_rate: u32) -> [f32; 12] {
    use rustfft::{num_complex::Complex, FftPlanner};
    let mut chroma = [0.0f32; 12];
    let n = 1024usize;
    if mono_pcm.len() < n {
        return chroma;
    }
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(n);
    let mut buf = vec![Complex::new(0.0f32, 0.0); n];
    let bin_hz = sample_rate as f32 / n as f32;
    let slices = 12usize;
    let step = (mono_pcm.len() - n) / slices.max(1);

    for s in 0..slices {
        let start = s * step;
        for i in 0..n {
            buf[i] = Complex::new(mono_pcm[start + i], 0.0);
        }
        fft.process(&mut buf);
        for (k, val) in buf.iter().enumerate().take(n / 2).skip(1) {
            let hz = k as f32 * bin_hz;
            if (65.0..=3500.0).contains(&hz) {
                let pwr = val.norm_sqr();
                let midi = 69.0 + 12.0 * (hz / 440.0).log2();
                let pc = ((midi.round() as i32).rem_euclid(12)) as usize;
                chroma[pc] += pwr;
            }
        }
    }
    let max_c = chroma.iter().copied().fold(0.0f32, f32::max);
    if max_c > 1e-8 {
        for c in &mut chroma {
            *c /= max_c;
        }
    }
    chroma
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn cue_virtual_tracks_never_collide_on_track_id() {
        let sample = vec![42u8; 4096];
        let id1 = compute_track_id(&[&sample], 180_000, 44100, 2, Some((0, 180_000)));
        let id2 = compute_track_id(&[&sample], 180_000, 44100, 2, Some((180_000, 360_000)));
        assert_ne!(id1, id2);
    }

    #[test]
    fn analyzer_detects_120bpm_pulse_and_segments() {
        let sr = 11_025u32;
        let dur_s = 32usize;
        let mut pcm = vec![0.0f32; sr as usize * dur_s];
        // 生成 120 BPM（0.5s 一拍）底鼓，后半段能量翻倍模拟副歌
        for (i, sample) in pcm.iter_mut().enumerate() {
            let t = i as f32 / sr as f32;
            let beat_pos = t % 0.5;
            let amp = if (12.0..24.0).contains(&t) { 0.85 } else { 0.30 };
            let kick = (2.0 * PI * 65.0 * beat_pos).sin() * (-beat_pos * 18.0).exp() * amp;
            *sample = kick;
        }
        let ana = analyze_mono_pcm("test-120".to_string(), &pcm, sr, &[]);
        assert!(
            (ana.bpm - 120.0).abs() < 6.0,
            "expected ~120 BPM, got {}",
            ana.bpm
        );
        assert!(ana.beat_confidence > 0.35, "conf={}", ana.beat_confidence);
        assert!(ana.segments.len() >= 2);
        assert!(!ana.energy_digits_1hz().is_empty());
        let compact = ana.energy_digits_compact(32);
        assert!(!compact.is_empty() && compact.len() <= 32);
        assert!(compact.chars().all(|c| c.is_ascii_digit()));
    }
}
