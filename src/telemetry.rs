//! 运行期性能与占用遥测（FPS EMA、CPU 帧提交耗时、音频 underrun 统计）。

use crate::audio::AUDIO_UNDERRUNS;
use std::sync::atomic::Ordering;

pub struct Telemetry {
    pub fps_ema: f32,
    pub submit_ms_ema: f32,
    pub frame_count: u64,
}

impl Telemetry {
    pub fn new() -> Self {
        Self {
            fps_ema: 60.0,
            submit_ms_ema: 0.5,
            frame_count: 0,
        }
    }

    pub fn record_frame(&mut self, dt_sec: f32, submit_ms: f32) {
        self.frame_count += 1;
        let fps = (1.0 / dt_sec.max(0.0005)).min(500.0);
        self.fps_ema = self.fps_ema * 0.92 + fps * 0.08;
        self.submit_ms_ema = self.submit_ms_ema * 0.92 + submit_ms * 0.08;
    }

    pub fn underruns(&self) -> u64 {
        AUDIO_UNDERRUNS.load(Ordering::Relaxed)
    }
}
