//! In-process congestion decisions and monotonic capture pacing. No sleeping,
//! timers, sockets, encoder calls, or background threads are hidden here.

use std::time::{Duration, Instant};

use crate::{VideoEncoderConfig, VideoError};

const DEFAULT_MIN_BITRATE_KBPS: u32 = 300;
const LOSS_THRESHOLD: f32 = 0.02;
const CLEAN_LOSS_THRESHOLD: f32 = 0.005;
const SEVERE_LOSS_THRESHOLD: f32 = 0.10;
const KEYFRAME_REQUEST_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitrateDecision {
    pub target_bitrate_kbps: u32,
    pub request_keyframe: bool,
}

/// AIMD controller intended for aggregated feedback, e.g. once per 200-500 ms,
/// not once per packet. Starts at the configured maximum. Zero maximum bitrate
/// is an explicit disabled budget; custom minimums are clamped to that maximum.
#[derive(Debug, Clone, PartialEq)]
pub struct BitrateController {
    min_bitrate_kbps: u32,
    max_bitrate_kbps: u32,
    target_bitrate_kbps: u32,
    smoothed_rtt_ms: Option<f64>,
    last_keyframe_request: Option<Instant>,
}

impl BitrateController {
    pub fn new(config: &VideoEncoderConfig) -> Self {
        Self::with_min_bitrate(config, DEFAULT_MIN_BITRATE_KBPS)
    }

    pub fn with_min_bitrate(config: &VideoEncoderConfig, min_bitrate_kbps: u32) -> Self {
        Self {
            min_bitrate_kbps: min_bitrate_kbps.min(config.max_bitrate_kbps),
            max_bitrate_kbps: config.max_bitrate_kbps,
            target_bitrate_kbps: config.max_bitrate_kbps,
            smoothed_rtt_ms: None,
            last_keyframe_request: None,
        }
    }

    pub fn target_bitrate_kbps(&self) -> u32 {
        self.target_bitrate_kbps
    }

    pub fn min_bitrate_kbps(&self) -> u32 {
        self.min_bitrate_kbps
    }

    pub fn max_bitrate_kbps(&self) -> u32 {
        self.max_bitrate_kbps
    }

    pub(crate) fn quantize_target(&mut self, quantum: u32) {
        if self.target_bitrate_kbps == self.max_bitrate_kbps {
            return;
        }
        let quantum = quantum.max(1);
        self.target_bitrate_kbps = (self.target_bitrate_kbps / quantum * quantum)
            .clamp(self.min_bitrate_kbps, self.max_bitrate_kbps);
    }

    pub fn update(&mut self, rtt_ms: u32, loss_ratio: f32) -> BitrateDecision {
        self.update_at(rtt_ms, loss_ratio, Instant::now())
    }

    /// Loss is a fraction in [0, 1]. Non-finite samples are treated as total loss
    /// (never as permission to ramp up). RTT zero means unknown. A sharp RTT
    /// increase or RTT >= 250 ms suppresses growth even without packet loss.
    /// Keyframe requests are rate-limited so prolonged loss cannot cause an
    /// unbounded stream of bandwidth-heavy recovery frames.
    pub fn update_at(&mut self, rtt_ms: u32, loss_ratio: f32, now: Instant) -> BitrateDecision {
        let loss = if loss_ratio.is_finite() {
            loss_ratio.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let rtt = f64::from(rtt_ms);
        let rtt_congested = rtt_ms >= 250
            || self
                .smoothed_rtt_ms
                .is_some_and(|baseline| rtt > baseline * 1.5 && rtt > baseline + 20.0);
        if rtt_ms != 0 {
            self.smoothed_rtt_ms = Some(match self.smoothed_rtt_ms {
                Some(baseline) => baseline * 0.9 + rtt * 0.1,
                None => rtt,
            });
        }

        if loss > LOSS_THRESHOLD {
            let percent = if loss >= 0.25 {
                50
            } else if loss >= SEVERE_LOSS_THRESHOLD {
                65
            } else {
                85
            };
            self.decrease(percent);
        } else if rtt_congested {
            self.decrease(90);
        } else if loss <= CLEAN_LOSS_THRESHOLD {
            // Additive growth is at most 100 kbps per feedback interval, not a
            // multiplicative jump; scale down the step for tiny bitrate budgets.
            let step = (self.max_bitrate_kbps / 100).clamp(1, 100);
            self.target_bitrate_kbps = self.target_bitrate_kbps.saturating_add(step);
        }
        self.target_bitrate_kbps = self
            .target_bitrate_kbps
            .clamp(self.min_bitrate_kbps, self.max_bitrate_kbps);

        let request_keyframe = self.max_bitrate_kbps > 0
            && loss >= SEVERE_LOSS_THRESHOLD
            && self.last_keyframe_request.is_none_or(|previous| {
                now.saturating_duration_since(previous) >= KEYFRAME_REQUEST_INTERVAL
            });
        if request_keyframe {
            self.last_keyframe_request = Some(now);
        }
        BitrateDecision {
            target_bitrate_kbps: self.target_bitrate_kbps,
            request_keyframe,
        }
    }

    fn decrease(&mut self, percent: u64) {
        self.target_bitrate_kbps = (u64::from(self.target_bitrate_kbps) * percent / 100) as u32;
    }
}

/// Clock-driven frame admission. Late callers skip missed slots rather than
/// capturing a burst of catch-up frames. The first frame is immediately due.
#[derive(Debug)]
pub struct FramePacer {
    target_fps: u8,
    frame_interval: Duration,
    next_frame_at: Option<Instant>,
}

impl FramePacer {
    pub fn new(target_fps: u8) -> Result<Self, VideoError> {
        Ok(Self {
            target_fps,
            frame_interval: interval_for_fps(target_fps)?,
            next_frame_at: None,
        })
    }

    /// Changing FPS resets the schedule so the next frame is immediately due.
    /// Invalid updates leave the existing schedule unchanged.
    pub fn set_target_fps(&mut self, target_fps: u8) -> Result<(), VideoError> {
        let interval = interval_for_fps(target_fps)?;
        self.target_fps = target_fps;
        self.frame_interval = interval;
        self.next_frame_at = None;
        Ok(())
    }

    pub fn target_fps(&self) -> u8 {
        self.target_fps
    }

    pub fn frame_interval(&self) -> Duration {
        self.frame_interval
    }

    pub fn time_until_next_frame(&self, now: Instant) -> Duration {
        self.next_frame_at.map_or(Duration::ZERO, |deadline| {
            deadline.saturating_duration_since(now)
        })
    }

    /// Slots skipped by the next due capture, excluding the slot that will be
    /// admitted. Polling before the deadline never counts as a dropped frame.
    /// Call before `should_capture`, which advances the schedule.
    pub fn missed_frame_slots(&self, now: Instant) -> u64 {
        self.next_frame_at.map_or(0, |deadline| {
            (now.saturating_duration_since(deadline).as_nanos() / self.frame_interval.as_nanos())
                .min(u128::from(u64::MAX)) as u64
        })
    }

    pub fn should_capture(&mut self, now: Instant) -> bool {
        let wait = match self.next_frame_at {
            Some(deadline) if now < deadline => return false,
            Some(deadline) => {
                // The remainder is always < one second, so this conversion fits.
                let phase_ns = now.saturating_duration_since(deadline).as_nanos()
                    % self.frame_interval.as_nanos();
                self.frame_interval - Duration::from_nanos(phase_ns as u64)
            }
            None => self.frame_interval,
        };
        self.next_frame_at = now.checked_add(wait);
        true
    }
}

fn interval_for_fps(target_fps: u8) -> Result<Duration, VideoError> {
    if target_fps == 0 {
        return Err(VideoError::InvalidConfig("target FPS must be nonzero"));
    }
    Ok(Duration::from_nanos(1_000_000_000 / u64::from(target_fps)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aimd_reduces_on_loss_then_gently_recovers_on_clean_feedback() {
        let config = VideoEncoderConfig::default();
        let mut controller = BitrateController::new(&config);
        let lossy = controller.update(30, 0.03);
        assert_eq!(lossy.target_bitrate_kbps, 8_500);
        assert!(!lossy.request_keyframe);
        let clean = controller.update(30, 0.0);
        assert_eq!(clean.target_bitrate_kbps, 8_600);
        assert!(!clean.request_keyframe);
        for _ in 0..200 {
            controller.update(30, 0.0);
        }
        assert_eq!(controller.target_bitrate_kbps(), config.max_bitrate_kbps);
        // Between 0.5% and 2% loss, hold instead of oscillating.
        assert_eq!(
            controller.update(30, 0.02).target_bitrate_kbps,
            config.max_bitrate_kbps
        );
        assert!(controller.update(30, 0.021).target_bitrate_kbps < config.max_bitrate_kbps);
        let held = controller.target_bitrate_kbps();
        assert_eq!(controller.update(30, 0.01).target_bitrate_kbps, held);
    }

    #[test]
    fn severe_loss_requests_recovery_with_a_cooldown() {
        let now = Instant::now();
        let mut controller = BitrateController::new(&VideoEncoderConfig::default());
        let first = controller.update_at(30, 0.10, now);
        assert_eq!(first.target_bitrate_kbps, 6_500);
        assert!(first.request_keyframe);
        assert!(
            !controller
                .update_at(30, 0.20, now + Duration::from_millis(999))
                .request_keyframe
        );
        assert!(
            controller
                .update_at(30, 0.20, now + KEYFRAME_REQUEST_INTERVAL)
                .request_keyframe
        );
        assert!(
            !controller
                .update_at(30, 0.0, now + KEYFRAME_REQUEST_INTERVAL * 2)
                .request_keyframe
        );
    }

    #[test]
    fn bitrate_is_clamped_for_small_zero_and_extreme_budgets() {
        for max_bitrate_kbps in [0, 1, 100, 300, 10_000, u32::MAX] {
            let config = VideoEncoderConfig {
                max_bitrate_kbps,
                ..VideoEncoderConfig::default()
            };
            let mut controller = BitrateController::new(&config);
            let minimum = DEFAULT_MIN_BITRATE_KBPS.min(max_bitrate_kbps);
            assert_eq!(controller.min_bitrate_kbps(), minimum);
            assert_eq!(controller.max_bitrate_kbps(), max_bitrate_kbps);
            for _ in 0..100 {
                let decision = controller.update(20, 1.0);
                assert!(decision.target_bitrate_kbps >= minimum);
                assert!(decision.target_bitrate_kbps <= max_bitrate_kbps);
                if max_bitrate_kbps == 0 {
                    assert!(!decision.request_keyframe);
                }
            }
            assert_eq!(controller.target_bitrate_kbps(), minimum);
            for _ in 0..100 {
                let decision = controller.update(20, 0.0);
                assert!(decision.target_bitrate_kbps >= minimum);
                assert!(decision.target_bitrate_kbps <= max_bitrate_kbps);
            }
            let custom = BitrateController::with_min_bitrate(&config, u32::MAX);
            assert_eq!(custom.min_bitrate_kbps(), max_bitrate_kbps);
        }
    }

    #[test]
    fn rtt_growth_and_persistently_high_rtt_do_not_ramp_up() {
        let mut controller = BitrateController::new(&VideoEncoderConfig::default());
        controller.update(30, 0.0);
        assert_eq!(controller.update(100, 0.0).target_bitrate_kbps, 9_000);
        assert_eq!(controller.update(300, 0.0).target_bitrate_kbps, 8_100);
        let before = controller.target_bitrate_kbps();
        assert!(controller.update(30, 0.0).target_bitrate_kbps > before);
        let before = controller.target_bitrate_kbps();
        assert!(controller.update(0, 0.0).target_bitrate_kbps > before);
    }

    #[test]
    fn invalid_loss_samples_never_cause_growth_or_panics() {
        for loss in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 2.0] {
            let mut controller = BitrateController::new(&VideoEncoderConfig::default());
            let decision = controller.update(0, loss);
            assert_eq!(decision.target_bitrate_kbps, 5_000);
            assert!(decision.request_keyframe);
        }
        let mut controller = BitrateController::new(&VideoEncoderConfig::default());
        assert_eq!(controller.update(0, -1.0).target_bitrate_kbps, 10_000);
    }

    #[test]
    fn frame_pacer_admits_only_one_frame_per_slot() {
        let now = Instant::now();
        let mut pacer = FramePacer::new(50).unwrap();
        let interval = Duration::from_millis(20);
        assert_eq!(pacer.target_fps(), 50);
        assert_eq!(pacer.frame_interval(), interval);
        assert_eq!(pacer.time_until_next_frame(now), Duration::ZERO);
        assert!(pacer.should_capture(now));
        assert!(!pacer.should_capture(now));
        assert_eq!(pacer.time_until_next_frame(now), interval);
        assert!(!pacer.should_capture(now + interval - Duration::from_nanos(1)));
        assert!(pacer.should_capture(now + interval));
    }

    #[test]
    fn late_pacer_skips_missed_slots_without_burst_or_cadence_drift() {
        let now = Instant::now();
        let mut pacer = FramePacer::new(50).unwrap();
        assert!(pacer.should_capture(now));
        let late = now + Duration::from_millis(105);
        assert!(pacer.should_capture(late));
        assert!(!pacer.should_capture(late));
        assert_eq!(pacer.time_until_next_frame(late), Duration::from_millis(15));
        assert!(pacer.should_capture(now + Duration::from_millis(120)));
        assert!(!pacer.should_capture(now)); // Regressing input clocks do not burst.
    }

    #[test]
    fn frame_pacer_rejects_zero_fps_and_can_be_reconfigured() {
        assert!(FramePacer::new(0).is_err());
        let mut pacer = FramePacer::new(60).unwrap();
        let now = Instant::now();
        assert!(pacer.should_capture(now));
        assert!(pacer.set_target_fps(0).is_err());
        assert_eq!(pacer.target_fps(), 60);
        assert!(!pacer.should_capture(now));
        pacer.set_target_fps(25).unwrap();
        assert_eq!(pacer.frame_interval(), Duration::from_millis(40));
        assert!(pacer.should_capture(now));
        for fps in 1..=u8::MAX {
            assert!(!FramePacer::new(fps).unwrap().frame_interval().is_zero());
        }
    }
}
