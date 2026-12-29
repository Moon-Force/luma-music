//! 四级资源自治治理器（Resource Governor L0–L3）+ WCAG 2.3.1 闪烁预算跟踪。

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum QualityTier {
    L0Ambient,
    L1Saver,
    L2Balanced,
    L3Ultra,
}

impl QualityTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::L0Ambient => "L0 静谧",
            Self::L1Saver => "L1 省电",
            Self::L2Balanced => "L2 均衡",
            Self::L3Ultra => "L3 极致",
        }
    }

    pub fn max_particles(self) -> u32 {
        match self {
            Self::L0Ambient => 500,
            Self::L1Saver => 2_500,
            Self::L2Balanced => 8_000,
            Self::L3Ultra => 20_000,
        }
    }

    pub fn bg_scale(self) -> f32 {
        match self {
            Self::L0Ambient => 0.25,
            Self::L1Saver => 0.35,
            Self::L2Balanced => 0.50,
            Self::L3Ultra => 0.75,
        }
    }

    pub fn bloom_enabled(self) -> bool {
        matches!(self, Self::L2Balanced | Self::L3Ultra)
    }

    pub fn target_fps(self, low_motion: bool) -> u32 {
        match self {
            Self::L0Ambient => 20,
            Self::L1Saver => 30,
            Self::L2Balanced => {
                if low_motion {
                    30
                } else {
                    60
                }
            }
            Self::L3Ultra => 120,
        }
    }
}

pub struct ResourceGovernor {
    pub tier: QualityTier,
    pub locked_tier: Option<QualityTier>,
    pub frame_ms_ema: f32,
    high_load_sec: f32,
    low_load_sec: f32,
    paused_sec: f32,
    flash_window_ms: VecDeque<u64>,
    pub flicker_interventions: u64,
}

impl ResourceGovernor {
    pub fn new() -> Self {
        Self {
            tier: QualityTier::L2Balanced,
            locked_tier: None,
            frame_ms_ema: 8.0,
            high_load_sec: 0.0,
            low_load_sec: 0.0,
            paused_sec: 0.0,
            flash_window_ms: VecDeque::with_capacity(8),
            flicker_interventions: 0,
        }
    }

    /// 每帧更新，返回本帧建议目标帧率（0 表示最小化或深度待机，直接跳过渲染与 Present）。
    pub fn tick(
        &mut self,
        dt_sec: f32,
        frame_submit_ms: f32,
        on_battery: bool,
        minimized: bool,
        paused: bool,
        scene_energy: f32,
    ) -> u32 {
        if minimized {
            return 0;
        }
        if paused {
            self.paused_sec += dt_sec;
            if self.paused_sec > 300.0 {
                return 0; // 5 分钟无交互进入完全静态待机
            }
            if self.paused_sec > 10.0 {
                return 10; // 呼吸待机 10fps
            }
        } else {
            self.paused_sec = 0.0;
        }

        self.frame_ms_ema = self.frame_ms_ema * 0.92 + frame_submit_ms * 0.08;

        if let Some(locked) = self.locked_tier {
            self.tier = locked;
        } else if on_battery {
            if self.tier > QualityTier::L1Saver {
                self.tier = QualityTier::L1Saver;
            }
            if self.frame_ms_ema > 24.0 {
                self.high_load_sec += dt_sec;
                if self.high_load_sec > 3.0 {
                    self.tier = QualityTier::L0Ambient;
                    self.high_load_sec = 0.0;
                }
            }
        } else {
            if self.frame_ms_ema > 20.0 {
                self.high_load_sec += dt_sec;
                self.low_load_sec = 0.0;
                if self.high_load_sec > 3.0 {
                    self.tier = match self.tier {
                        QualityTier::L3Ultra => QualityTier::L2Balanced,
                        QualityTier::L2Balanced => QualityTier::L1Saver,
                        QualityTier::L1Saver | QualityTier::L0Ambient => QualityTier::L0Ambient,
                    };
                    self.high_load_sec = 0.0;
                }
            } else if self.frame_ms_ema < 7.5 {
                self.low_load_sec += dt_sec;
                self.high_load_sec = 0.0;
                if self.low_load_sec > 6.0 {
                    self.tier = match self.tier {
                        QualityTier::L0Ambient => QualityTier::L1Saver,
                        QualityTier::L1Saver => QualityTier::L2Balanced,
                        QualityTier::L2Balanced | QualityTier::L3Ultra => QualityTier::L3Ultra,
                    };
                    self.low_load_sec = 0.0;
                }
            } else {
                self.high_load_sec = (self.high_load_sec - dt_sec).max(0.0);
                self.low_load_sec = (self.low_load_sec - dt_sec).max(0.0);
            }
        }

        self.tier.target_fps(scene_energy < 0.22)
    }

    /// CPU 侧 cue/脉冲闪烁预检（WCAG 2.3.1：任意 1 秒窗口不超过 3 次强闪），与 GPU 末端限制器双保险。
    pub fn allow_flash(&mut self, now_ms: u64, reduce_motion: bool) -> bool {
        if reduce_motion {
            self.flicker_interventions += 1;
            return false;
        }
        while let Some(&front) = self.flash_window_ms.front() {
            if now_ms.saturating_sub(front) >= 1000 {
                self.flash_window_ms.pop_front();
            } else {
                break;
            }
        }
        if self.flash_window_ms.len() >= 3 {
            self.flicker_interventions += 1;
            false
        } else {
            self.flash_window_ms.push_back(now_ms);
            true
        }
    }
}

impl Default for ResourceGovernor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wcag_flicker_guard_caps_at_3_per_second() {
        let mut gov = ResourceGovernor::new();
        assert!(gov.allow_flash(100, false));
        assert!(gov.allow_flash(300, false));
        assert!(gov.allow_flash(600, false));
        assert!(!gov.allow_flash(800, false)); // 第 4 次被拦截
        assert!(gov.allow_flash(1200, false)); // 超过 1s 窗口放行
        assert_eq!(gov.flicker_interventions, 1);
    }

    #[test]
    fn governor_steps_down_on_battery_and_pauses_when_minimized() {
        let mut gov = ResourceGovernor::new();
        assert_eq!(gov.tick(0.016, 4.0, false, true, false, 0.5), 0);
        assert_eq!(gov.tick(0.016, 12.0, true, false, false, 0.5), 30);
        assert_eq!(gov.tier, QualityTier::L1Saver);
    }
}
