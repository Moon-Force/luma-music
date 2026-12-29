//! 音频实时 DSP：2048 点 Hann 窗 FFT、Parseval 4 频段 + 32 频段对数谱、12 维色度 Chroma、
//! 大小调倾向 `key_major`、频谱质心/平坦度/通量、分策略平滑器（弹簧/包络）、多声道混缩与软限幅。

use rustfft::{num_complex::Complex, Fft, FftPlanner};
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;
use std::sync::Arc;

pub const FFT_SIZE: usize = 2048;
pub const HOP_SIZE: usize = 512;
pub const LOG_BANDS: usize = 32;

/// 渲染侧每帧按可闻时间读取的统一信号快照（零堆分配、全有限数）。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct SignalSnapshot {
    pub rms: f32,
    pub peak: f32,
    pub bass: f32,
    pub low_mid: f32,
    pub mid: f32,
    pub high_mid: f32,
    pub high: f32,
    pub energy: f32,
    pub centroid: f32,
    pub flatness: f32,
    pub flux: f32,
    pub beat_pulse: f32,
    pub beat_env: f32,
    pub beat_phase: f32,
    pub bpm: f32,
    pub bpm_norm: f32,
    pub beat_confidence: f32,
    pub key_major: f32,
    pub chroma: [f32; 12],
    pub bands: [f32; LOG_BANDS],
    pub segment_progress: f32,
    pub line_progress: f32,
    pub word_progress: f32,
    pub lyric_line_norm: f32,
    pub play_time_sec: f32,
}

/// 临界阻尼弹簧平滑器（用于氛围类参数：速度、湍流、亮度基线等）。
#[derive(Debug, Clone, Copy)]
pub struct SpringSmoother {
    pub value: f32,
    pub velocity: f32,
    pub stiffness: f32,
    pub damping_ratio: f32,
}

impl SpringSmoother {
    pub fn new(initial: f32, stiffness: f32, damping_ratio: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            stiffness,
            damping_ratio,
        }
    }

    /// Seek 后短时快速收敛（150ms），避免进度条拖拽产生粘滞拖尾。
    pub fn snap_toward(&mut self, target: f32, factor: f32) {
        if target.is_finite() {
            self.value += (target - self.value) * factor.clamp(0.0, 1.0);
            self.velocity *= 1.0 - factor.clamp(0.0, 1.0);
        }
    }

    pub fn update(&mut self, target: f32, dt: f32) -> f32 {
        let dt = dt.clamp(0.0001, 0.05);
        let target = if target.is_finite() { target } else { self.value };
        let omega = self.stiffness.max(0.1).sqrt();
        let accel = self.stiffness * (target - self.value)
            - 2.0 * self.damping_ratio * omega * self.velocity;
        self.velocity += accel * dt;
        self.value += self.velocity * dt;
        if !self.value.is_finite() {
            self.value = target;
            self.velocity = 0.0;
        }
        self.value
    }
}

/// 快起慢落包络跟随器（用于律动类参数：节拍冲击、粒子爆发、光环脉动）。
#[derive(Debug, Clone, Copy)]
pub struct EnvelopeFollower {
    pub value: f32,
    pub attack_sec: f32,
    pub release_sec: f32,
}

impl EnvelopeFollower {
    pub fn new(attack_sec: f32, release_sec: f32) -> Self {
        Self {
            value: 0.0,
            attack_sec: attack_sec.max(0.001),
            release_sec: release_sec.max(0.01),
        }
    }

    pub fn update(&mut self, target: f32, dt: f32) -> f32 {
        let dt = dt.clamp(0.0001, 0.1);
        let target = if target.is_finite() { target } else { 0.0 };
        let tau = if target > self.value {
            self.attack_sec
        } else {
            self.release_sec
        };
        let coeff = 1.0 - (-dt / tau).exp();
        self.value += (target - self.value) * coeff;
        self.value
    }
}

/// 标准 ITU-R BS.775 多声道混缩至立体声（独立解码线程调用，绝不进音频 RT 回调）。
pub fn downmix_to_stereo(
    interleaved: &[f32],
    channels: usize,
    out_l: &mut Vec<f32>,
    out_r: &mut Vec<f32>,
) {
    out_l.clear();
    out_r.clear();
    if channels == 0 || interleaved.is_empty() {
        return;
    }
    let frames = interleaved.len() / channels;
    out_l.reserve(frames);
    out_r.reserve(frames);

    const INV_SQRT2: f32 = std::f32::consts::FRAC_1_SQRT_2;

    match channels {
        1 => {
            for &s in &interleaved[..frames] {
                out_l.push(s);
                out_r.push(s);
            }
        }
        2 => {
            for frame in interleaved.as_chunks::<2>().0 {
                out_l.push(frame[0]);
                out_r.push(frame[1]);
            }
        }
        6 => {
            for frame in interleaved.as_chunks::<6>().0 {
                let l = (frame[0] + frame[2] * INV_SQRT2 + frame[4] * INV_SQRT2) * 0.707;
                let r = (frame[1] + frame[2] * INV_SQRT2 + frame[5] * INV_SQRT2) * 0.707;
                out_l.push(l);
                out_r.push(r);
            }
        }
        8 => {
            for frame in interleaved.as_chunks::<8>().0 {
                let l = (frame[0]
                    + frame[2] * INV_SQRT2
                    + frame[4] * INV_SQRT2
                    + frame[6] * INV_SQRT2)
                    * 0.58;
                let r = (frame[1]
                    + frame[2] * INV_SQRT2
                    + frame[5] * INV_SQRT2
                    + frame[7] * INV_SQRT2)
                    * 0.58;
                out_l.push(l);
                out_r.push(r);
            }
        }
        _ => {
            let scale = 1.0 / (channels as f32 * 0.5).sqrt().max(1.0);
            for frame in interleaved.chunks_exact(channels) {
                let mut l = 0.0;
                let mut r = 0.0;
                for (i, &s) in frame.iter().enumerate() {
                    if i % 2 == 0 {
                        l += s;
                    } else {
                        r += s;
                    }
                }
                out_l.push(l * scale);
                out_r.push(r * scale);
            }
        }
    }
}

/// 软限幅（防 ReplayGain / 混缩后爆音削波）。
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    if x.abs() <= 0.85 {
        x
    } else {
        x.signum() * (0.85 + 0.15 * ((x.abs() - 0.85) / 0.15).tanh())
    }
}

/// 将 ReplayGain dB 转为线性增益倍率（附带防爆音峰值保护）。
pub fn replaygain_linear(gain_db: f32, peak: Option<f32>, preamp_db: f32) -> f32 {
    let total_db = (gain_db + preamp_db).clamp(-24.0, 18.0);
    let mut gain = 10.0f32.powf(total_db / 20.0);
    if let Some(p) = peak {
        if p > 0.001 && p * gain > 0.98 {
            gain = 0.98 / p;
        }
    }
    gain.clamp(0.05, 4.0)
}

/// 基于 Krumhansl-Schmuckler 模板从 12 维色度向量估算调性名与大调倾向（0=小调，1=大调）。
pub fn estimate_key_from_chroma(chroma: &[f32; 12]) -> (String, f32) {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
    ];
    const MAJ_PROFILE: [f32; 12] = [
        6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
    ];
    const MIN_PROFILE: [f32; 12] = [
        6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
    ];

    let sum: f32 = chroma.iter().sum();
    if sum < 1e-5 {
        return ("A minor".to_string(), 0.45);
    }

    let corr = |profile: &[f32; 12], shift: usize| -> f32 {
        let mut s = 0.0;
        for i in 0..12 {
            s += chroma[(i + shift) % 12] * profile[i];
        }
        s
    };

    let mut best_maj = (-1.0f32, 0usize);
    let mut best_min = (-1.0f32, 0usize);
    for root in 0..12 {
        let m = corr(&MAJ_PROFILE, root);
        if m > best_maj.0 {
            best_maj = (m, root);
        }
        let n = corr(&MIN_PROFILE, root);
        if n > best_min.0 {
            best_min = (n, root);
        }
    }

    let diff = (best_maj.0 - best_min.0) / (best_maj.0 + best_min.0).max(1e-5);
    let key_major = (0.5 + diff * 3.5).clamp(0.0, 1.0);
    let label = if best_maj.0 >= best_min.0 {
        format!("{} major", NAMES[best_maj.1])
    } else {
        format!("{} minor", NAMES[best_min.1])
    };
    (label, key_major)
}

/// 实时 2048 点 Hann 窗 FFT 分析器。
pub struct SpectrumAnalyzer {
    sample_rate: f32,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    ring: Vec<f32>,
    write_pos: usize,
    since_last_hop: usize,
    fft_buf: Vec<Complex<f32>>,
    prev_mag: Vec<f32>,
    bass_avg: f32,
    flux_avg: f32,
    beat_env: EnvelopeFollower,
    beat_pulse: f32,
    snapshot: SignalSnapshot,
}

impl SpectrumAnalyzer {
    pub fn new(sample_rate: u32) -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let window: Vec<f32> = (0..FFT_SIZE)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / (FFT_SIZE - 1) as f32).cos()))
            .collect();

        Self {
            sample_rate: (sample_rate.max(8000)) as f32,
            fft,
            window,
            ring: vec![0.0; FFT_SIZE],
            write_pos: 0,
            since_last_hop: 0,
            fft_buf: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            prev_mag: vec![0.0; FFT_SIZE / 2],
            bass_avg: 0.05,
            flux_avg: 0.05,
            beat_env: EnvelopeFollower::new(0.008, 0.18),
            beat_pulse: 0.0,
            snapshot: SignalSnapshot::default(),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = (sample_rate.max(8000)) as f32;
    }

    pub fn push_mono(&mut self, samples: &[f32]) -> SignalSnapshot {
        for &s in samples {
            let clean = if s.is_finite() { s.clamp(-2.0, 2.0) } else { 0.0 };
            self.ring[self.write_pos] = clean;
            self.write_pos = (self.write_pos + 1) % FFT_SIZE;
            self.since_last_hop += 1;
            if self.since_last_hop >= HOP_SIZE {
                self.since_last_hop = 0;
                self.compute_frame();
            }
        }
        self.snapshot
    }

    pub fn snapshot(&self) -> SignalSnapshot {
        self.snapshot
    }

    fn compute_frame(&mut self) {
        let mut sum_sq = 0.0f32;
        let mut peak = 0.0f32;
        for i in 0..FFT_SIZE {
            let idx = (self.write_pos + i) % FFT_SIZE;
            let x = self.ring[idx];
            sum_sq += x * x;
            peak = peak.max(x.abs());
            self.fft_buf[i] = Complex::new(x * self.window[i], 0.0);
        }
        let rms = (sum_sq / FFT_SIZE as f32).sqrt().clamp(0.0, 1.0);

        self.fft.process(&mut self.fft_buf);

        let bin_hz = self.sample_rate / FFT_SIZE as f32;
        let half = FFT_SIZE / 2;
        let norm = 2.0 / FFT_SIZE as f32;

        let mut bass_sq = 0.0f32;
        let mut low_mid_sq = 0.0f32;
        let mut mid_sq = 0.0f32;
        let mut high_mid_sq = 0.0f32;
        let mut high_sq = 0.0f32;

        let mut weighted_freq = 0.0f32;
        let mut total_mag = 0.0f32;
        let mut log_mag_sum = 0.0f32;
        let mut flux = 0.0f32;
        let mut chroma = [0.0f32; 12];
        let mut bands_sq = [0.0f32; LOG_BANDS];

        let min_f = 30.0f32;
        let max_f = (self.sample_rate * 0.45).min(16_000.0);
        let log_ratio = (max_f / min_f).ln();

        for k in 1..half {
            let mag = self.fft_buf[k].norm() * norm;
            let diff = (mag - self.prev_mag[k]).max(0.0);
            flux += diff;
            self.prev_mag[k] = mag;

            let hz = k as f32 * bin_hz;
            weighted_freq += hz * mag;
            total_mag += mag;
            log_mag_sum += (mag + 1e-7).ln();

            let pwr = mag * mag;
            if hz < 180.0 {
                bass_sq += pwr;
            } else if hz < 550.0 {
                low_mid_sq += pwr;
            } else if hz < 1800.0 {
                mid_sq += pwr;
            } else if hz < 4500.0 {
                high_mid_sq += pwr;
            } else if hz < 14_000.0 {
                high_sq += pwr;
            }

            // 32 频段对数谱
            if hz >= min_f && hz <= max_f {
                let pos = ((hz / min_f).ln() / log_ratio * LOG_BANDS as f32) as usize;
                let bi = pos.min(LOG_BANDS - 1);
                bands_sq[bi] += pwr;
            }

            // 12 维色度投影（65Hz C2 ~ 4200Hz C8）
            if (65.0..=4200.0).contains(&hz) {
                let midi = 69.0 + 12.0 * (hz / 440.0).log2();
                let pc = ((midi.round() as i32).rem_euclid(12)) as usize;
                chroma[pc] += pwr;
            }
        }

        let chroma_max = chroma.iter().copied().fold(0.0f32, f32::max);
        if chroma_max > 1e-8 {
            for c in &mut chroma {
                *c = (*c / chroma_max).clamp(0.0, 1.0);
            }
        }
        let (_, key_major) = estimate_key_from_chroma(&chroma);

        let compress = |v: f32, gain: f32| -> f32 { ((v * gain).ln_1p() / 2.2).clamp(0.0, 1.0) };

        let bass = compress(bass_sq.sqrt(), 4.5);
        let low_mid = compress(low_mid_sq.sqrt(), 5.5);
        let mid = compress(mid_sq.sqrt(), 6.0);
        let high_mid = compress(high_mid_sq.sqrt(), 7.0);
        let high = compress(high_sq.sqrt(), 8.0);

        let mut bands = [0.0f32; LOG_BANDS];
        for (i, sq) in bands_sq.iter().enumerate() {
            bands[i] = compress(sq.sqrt(), 7.0);
        }

        let energy =
            (bass * 0.30 + low_mid * 0.22 + mid * 0.22 + high_mid * 0.14 + high * 0.12)
                .clamp(0.0, 1.0);
        let centroid = if total_mag > 1e-6 {
            ((weighted_freq / total_mag) / 6000.0).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let geom_mean = (log_mag_sum / (half - 1) as f32).exp();
        let arith_mean = total_mag / (half - 1) as f32;
        let flatness = if arith_mean > 1e-7 {
            (geom_mean / arith_mean).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let flux_norm = (flux * 1.4).clamp(0.0, 1.0);

        let dt = HOP_SIZE as f32 / self.sample_rate;
        self.bass_avg = self.bass_avg * 0.96 + bass * 0.04;
        self.flux_avg = self.flux_avg * 0.96 + flux_norm * 0.04;
        let bass_onset = ((bass - self.bass_avg * 1.18) * 3.2).clamp(0.0, 1.0);
        let flux_onset = ((flux_norm - self.flux_avg * 1.25) * 2.4).clamp(0.0, 1.0);
        let trigger = bass_onset.max(flux_onset * 0.7);
        let beat_env = self.beat_env.update(trigger, dt);
        self.beat_pulse = (self.beat_pulse * (-dt * 8.0).exp()).max(trigger);

        let beat_confidence = ((self.flux_avg * 2.5 + beat_env * 0.6).min(1.0)
            * if rms > 0.01 { 1.0 } else { 0.0 })
        .clamp(0.0, 1.0);

        self.snapshot = SignalSnapshot {
            rms,
            peak: peak.clamp(0.0, 1.0),
            bass,
            low_mid,
            mid,
            high_mid,
            high,
            energy,
            centroid,
            flatness,
            flux: flux_norm,
            beat_pulse: self.beat_pulse,
            beat_env,
            beat_phase: self.snapshot.beat_phase,
            bpm: self.snapshot.bpm,
            bpm_norm: self.snapshot.bpm_norm,
            beat_confidence,
            key_major,
            chroma,
            bands,
            segment_progress: self.snapshot.segment_progress,
            line_progress: self.snapshot.line_progress,
            word_progress: self.snapshot.word_progress,
            lyric_line_norm: self.snapshot.lyric_line_norm,
            play_time_sec: self.snapshot.play_time_sec,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_sine(freq_hz: f32, sample_rate: u32, samples: usize) -> Vec<f32> {
        (0..samples)
            .map(|i| (2.0 * PI * freq_hz * i as f32 / sample_rate as f32).sin() * 0.5)
            .collect()
    }

    #[test]
    fn fft_separates_bass_and_high_bands() {
        let sr = 48_000;
        let mut bass_analyzer = SpectrumAnalyzer::new(sr);
        let low_sig = synth_sine(90.0, sr, FFT_SIZE * 2);
        let low_snap = bass_analyzer.push_mono(&low_sig);
        assert!(low_snap.bass > low_snap.high * 3.0 && low_snap.bass > 0.2);

        let mut high_analyzer = SpectrumAnalyzer::new(sr);
        let hi_sig = synth_sine(6000.0, sr, FFT_SIZE * 2);
        let hi_snap = high_analyzer.push_mono(&hi_sig);
        assert!(hi_snap.high > hi_snap.bass * 3.0 && hi_snap.high > 0.2);
    }

    #[test]
    fn analyzer_handles_nan_and_silence_safely() {
        let mut analyzer = SpectrumAnalyzer::new(48_000);
        let bad = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0].repeat(FFT_SIZE / 4);
        let snap = analyzer.push_mono(&bad);
        assert!(snap.rms.is_finite() && snap.energy.is_finite() && snap.beat_env.is_finite());
        assert_eq!(snap.rms, 0.0);
    }

    #[test]
    fn spring_and_envelope_converge() {
        let mut spring = SpringSmoother::new(0.0, 64.0, 0.85);
        for _ in 0..120 {
            spring.update(1.0, 1.0 / 60.0);
        }
        assert!((spring.value - 1.0).abs() < 0.02);

        let mut env = EnvelopeFollower::new(0.008, 0.2);
        let after_attack = env.update(1.0, 0.016);
        assert!(after_attack > 0.8);
        let after_release = env.update(0.0, 0.016);
        assert!(after_release > 0.6 && after_release < after_attack);
    }

    #[test]
    fn downmix_5_1_and_7_1_balanced() {
        let frame_51 = [1.0, 0.0, 0.5, 0.2, 0.4, 0.0];
        let mut l = Vec::new();
        let mut r = Vec::new();
        downmix_to_stereo(&frame_51, 6, &mut l, &mut r);
        assert!(l[0] > r[0] && r[0] > 0.0);

        let frame_71 = [0.8, 0.2, 0.4, 0.1, 0.3, 0.1, 0.3, 0.1];
        downmix_to_stereo(&frame_71, 8, &mut l, &mut r);
        assert!(l[0] > r[0] && r[0] > 0.0);
    }

    #[test]
    fn replaygain_respects_peak_limiting() {
        let g = replaygain_linear(6.0, Some(0.9), 0.0);
        assert!((g * 0.9 - 0.98).abs() < 0.01);
    }
}
