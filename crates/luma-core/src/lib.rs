//! Luma Core: 平台无关的实时音频特征分析、分策略平滑器、声道混缩与 OKLab 色彩工具。
//! 在远程 12 核 Linux 上可直接 `cargo test -p luma-core` 运行全套单元测试。

use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::f32::consts::PI;
use std::sync::Arc;

pub const FFT_SIZE: usize = 2048;
pub const HOP_SIZE: usize = 512;

/// 渲染侧每帧无锁读取的音频特征快照（所有标量保证为有限数且归一化在合理区间）。
#[derive(Debug, Clone, Copy, Default)]
pub struct SignalSnapshot {
    pub rms: f32,
    pub bass: f32,
    pub low_mid: f32,
    pub mid: f32,
    pub high: f32,
    pub energy: f32,
    pub centroid: f32,
    pub flux: f32,
    pub beat_env: f32,
    pub beat_confidence: f32,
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

/// 快起慢落包络跟随器（用于律动类参数：节拍脉冲、光环缩放，避免弹簧引入 50-150ms 滞后）。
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

/// 标准 ITU-R BS.775 多声道混缩至立体声（供独立解码线程调用，绝不进音频 RT 回调）。
pub fn downmix_to_stereo(interleaved: &[f32], channels: usize, out_l: &mut Vec<f32>, out_r: &mut Vec<f32>) {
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
            // 5.1: FL, FR, FC, LFE, BL, BR
            for frame in interleaved.as_chunks::<6>().0 {
                let l = (frame[0] + frame[2] * INV_SQRT2 + frame[4] * INV_SQRT2) * 0.707;
                let r = (frame[1] + frame[2] * INV_SQRT2 + frame[5] * INV_SQRT2) * 0.707;
                out_l.push(l);
                out_r.push(r);
            }
        }
        8 => {
            // 7.1: FL, FR, FC, LFE, BL, BR, SL, SR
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
            // 通用安全折叠：偶通道进左，奇通道进右并归一化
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
    if x.abs() <= 0.85 {
        x
    } else {
        x.signum() * (0.85 + 0.15 * ((x.abs() - 0.85) / 0.15).tanh())
    }
}

/// 实时 2048 点 Hann 窗 FFT 分析器（4 频段能量 + 频谱质心 + 频谱通量 + 快起慢落节拍包络）。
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
            snapshot: SignalSnapshot::default(),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = (sample_rate.max(8000)) as f32;
    }

    /// 喂入单声道（左右混合）PCM 采样，每满 HOP_SIZE 更新一次频谱快照。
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
        for i in 0..FFT_SIZE {
            let idx = (self.write_pos + i) % FFT_SIZE;
            let x = self.ring[idx];
            sum_sq += x * x;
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
        let mut high_sq = 0.0f32;

        let mut weighted_freq = 0.0f32;
        let mut total_mag = 0.0f32;
        let mut flux = 0.0f32;

        for k in 1..half {
            let mag = self.fft_buf[k].norm() * norm;
            let diff = (mag - self.prev_mag[k]).max(0.0);
            flux += diff;
            self.prev_mag[k] = mag;

            let hz = k as f32 * bin_hz;
            weighted_freq += hz * mag;
            total_mag += mag;

            // 按 Parseval 能量平方和聚合各频带，避免高频带因线性 bin 数量多而被过度稀释
            let pwr = mag * mag;
            if hz < 180.0 {
                bass_sq += pwr;
            } else if hz < 600.0 {
                low_mid_sq += pwr;
            } else if hz < 2500.0 {
                mid_sq += pwr;
            } else if hz < 14000.0 {
                high_sq += pwr;
            }
        }

        // 用对数压扩映射至视觉友好的 0..1 区间
        let compress = |v: f32, gain: f32| -> f32 { ((v * gain).ln_1p() / 2.2).clamp(0.0, 1.0) };

        let bass = compress(bass_sq.sqrt(), 4.5);
        let low_mid = compress(low_mid_sq.sqrt(), 5.5);
        let mid = compress(mid_sq.sqrt(), 6.0);
        let high = compress(high_sq.sqrt(), 8.0);

        let energy = (bass * 0.35 + low_mid * 0.25 + mid * 0.25 + high * 0.15).clamp(0.0, 1.0);
        let centroid = if total_mag > 1e-6 {
            ((weighted_freq / total_mag) / 6000.0).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let flux_norm = (flux * 1.4).clamp(0.0, 1.0);

        let dt = HOP_SIZE as f32 / self.sample_rate;
        // 自适应基线，检测瞬态鼓点与节拍置信度
        self.bass_avg = self.bass_avg * 0.96 + bass * 0.04;
        self.flux_avg = self.flux_avg * 0.96 + flux_norm * 0.04;
        let bass_onset = ((bass - self.bass_avg * 1.18) * 3.2).clamp(0.0, 1.0);
        let flux_onset = ((flux_norm - self.flux_avg * 1.25) * 2.4).clamp(0.0, 1.0);
        let trigger = bass_onset.max(flux_onset * 0.7);
        let beat_env = self.beat_env.update(trigger, dt);

        // 瞬态对比度高说明存在明显打击乐节拍，反之偏平滑（古典/氛围）
        let beat_confidence = ((self.flux_avg * 2.5 + beat_env * 0.6).min(1.0)
            * if rms > 0.01 { 1.0 } else { 0.0 })
        .clamp(0.0, 1.0);

        self.snapshot = SignalSnapshot {
            rms,
            bass,
            low_mid,
            mid,
            high,
            energy,
            centroid,
            flux: flux_norm,
            beat_env,
            beat_confidence,
            play_time_sec: self.snapshot.play_time_sec,
        };
    }
}

/// 策展低饱和画廊色板（线性 sRGB，供 HDR 着色器直接使用）。
#[derive(Debug, Clone, Copy)]
pub struct CuratedPalette {
    pub name: &'static str,
    pub bg: [f32; 3],
    pub primary: [f32; 3],
    pub secondary: [f32; 3],
    pub accent: [f32; 3],
}

/// 将 0..=255 sRGB 转线性光强度。
pub const fn srgb_u8_to_linear(c: u8) -> f32 {
    let x = c as f32 / 255.0;
    // 近似 gamma 2.2（const 兼容，M0 足够精确；着色器内部在 OKLab 空间插值）
    x * x
}

pub const CURATED_PALETTES: [CuratedPalette; 4] = [
    CuratedPalette {
        name: "Nocturne Teal & Amber (胶片蓝金)",
        bg: [0.008, 0.012, 0.024],
        primary: [0.075, 0.210, 0.360],
        secondary: [0.220, 0.175, 0.420],
        accent: [0.850, 0.560, 0.210],
    },
    CuratedPalette {
        name: "Ink & Mist (水墨松烟)",
        bg: [0.011, 0.013, 0.015],
        primary: [0.120, 0.195, 0.210],
        secondary: [0.240, 0.230, 0.200],
        accent: [0.760, 0.420, 0.280],
    },
    CuratedPalette {
        name: "Velvet Dusk (暮色紫金)",
        bg: [0.014, 0.009, 0.020],
        primary: [0.260, 0.110, 0.290],
        secondary: [0.110, 0.160, 0.340],
        accent: [0.900, 0.460, 0.340],
    },
    CuratedPalette {
        name: "Nordic Pine (极夜冷杉)",
        bg: [0.007, 0.015, 0.014],
        primary: [0.060, 0.260, 0.220],
        secondary: [0.090, 0.180, 0.300],
        accent: [0.700, 0.800, 0.520],
    },
];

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
        assert!(
            low_snap.bass > low_snap.high * 3.0 && low_snap.bass > 0.2,
            "90Hz signal should dominate bass: {low_snap:?}"
        );

        let mut high_analyzer = SpectrumAnalyzer::new(sr);
        let hi_sig = synth_sine(6000.0, sr, FFT_SIZE * 2);
        let hi_snap = high_analyzer.push_mono(&hi_sig);
        assert!(
            hi_snap.high > hi_snap.bass * 3.0 && hi_snap.high > 0.2,
            "6kHz signal should dominate high band: {hi_snap:?}"
        );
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
    fn spring_and_envelope_converge_without_overshoot_explosion() {
        let mut spring = SpringSmoother::new(0.0, 64.0, 0.85);
        for _ in 0..120 {
            spring.update(1.0, 1.0 / 60.0);
        }
        assert!((spring.value - 1.0).abs() < 0.02);

        let mut env = EnvelopeFollower::new(0.008, 0.2);
        let after_attack = env.update(1.0, 0.016);
        assert!(after_attack > 0.8, "fast attack should rise quickly: {after_attack}");
        let after_release = env.update(0.0, 0.016);
        assert!(after_release > 0.6 && after_release < after_attack);
    }

    #[test]
    fn downmix_5_1_produces_balanced_stereo() {
        let frame_51 = [1.0, 0.0, 0.5, 0.2, 0.4, 0.0];
        let mut l = Vec::new();
        let mut r = Vec::new();
        downmix_to_stereo(&frame_51, 6, &mut l, &mut r);
        assert_eq!(l.len(), 1);
        assert_eq!(r.len(), 1);
        assert!(l[0] > r[0] && r[0] > 0.0);
    }
}
