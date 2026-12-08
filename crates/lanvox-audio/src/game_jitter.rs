//! A single selected stereo track. All work and reordering are bounded.
use crate::game_audio::GameCounters;
use crate::game_audio::{
    EncodedGameAudioFrame, GameAudioOpusCodec, GameAudioReceiveSource, RemoteGameFrame,
    StereoAudioFrame,
};
use std::collections::BTreeMap;
use std::sync::{atomic::Ordering, Arc};
use std::time::{Duration, Instant};

const FRAME_MS: u64 = 20;
const MAX_PACKETS: usize = 6;
const MAX_AGE: Duration = Duration::from_millis(120);
const MAX_PLC_TICKS: u8 = 6;
const STABLE_PACKETS: u16 = 64;

/// Timing samples belong to the highest admitted serial frame, not to arrival
/// order. A delayed reordered packet must not look like a new network stall.
struct AdaptiveTarget {
    frames: u8,
    jitter_ms: f64,
    timing: Option<(u32, u32, Instant)>,
    stable: u16,
}

impl Default for AdaptiveTarget {
    fn default() -> Self {
        Self {
            frames: 2,
            jitter_ms: 0.0,
            timing: None,
            stable: 0,
        }
    }
}

impl AdaptiveTarget {
    fn delay(&self) -> Duration {
        Duration::from_millis(u64::from(self.frames) * FRAME_MS)
    }

    /// Returns the target change in 20 ms ticks. Grow promptly; require 64
    /// stable forward samples for each downward step to avoid oscillation.
    fn observe(&mut self, id: u32, timestamp: u32, arrival: Instant) -> i8 {
        let Some((previous_id, previous_timestamp, previous_arrival)) = self.timing else {
            self.timing = Some((id, timestamp, arrival));
            return 0;
        };
        let frames = id.wrapping_sub(previous_id);
        if frames == 0 || frames >= (1 << 31) || arrival < previous_arrival {
            return 0;
        }
        let samples = timestamp.wrapping_sub(previous_timestamp);
        if frames > 64 || samples != frames * 960 {
            // Capture discontinuity is not network jitter. Do not compare its
            // real timestamp gap with a contiguous sender clock.
            self.timing = Some((id, timestamp, arrival));
            self.jitter_ms = 0.0;
            self.stable = 0;
            return 0;
        }
        self.timing = Some((id, timestamp, arrival));
        let sender_ms = f64::from(samples) / 48.0;
        let receiver_ms = arrival.duration_since(previous_arrival).as_secs_f64() * 1000.0;
        let variation = (receiver_ms - sender_ms).abs();
        self.jitter_ms += (variation - self.jitter_ms) / 16.0;
        // Quantize to a 20 ms tick, with half-tick hysteresis from rounding.
        // This permits a stable nonzero-jitter path to settle at the 20 ms min.
        let desired = ((20.0 + 4.0 * self.jitter_ms) / 20.0)
            .round()
            .clamp(1.0, 4.0) as u8;
        let old = self.frames;
        if desired > self.frames {
            self.frames = desired;
            self.stable = 0;
        } else if desired < self.frames {
            self.stable = self.stable.saturating_add(1);
            if self.stable >= STABLE_PACKETS {
                self.frames -= 1;
                self.stable = 0;
            }
        } else {
            self.stable = 0;
        }
        self.frames as i8 - old as i8
    }
}

pub(crate) struct GameReceiver {
    peer: String,
    source: GameAudioReceiveSource,
    codec: GameAudioOpusCodec,
    packets: BTreeMap<u32, (EncodedGameAudioFrame, Instant)>,
    expected: Option<u32>,
    floor: Option<u32>,
    timestamp: Option<u32>,
    start: Instant,
    losses: u8,
    target: AdaptiveTarget,
    hold_ticks: u8,
    catch_up: bool,
    counters: Arc<GameCounters>,
}
impl GameReceiver {
    pub(crate) fn new(remote: &RemoteGameFrame) -> Option<Self> {
        Some(Self {
            peer: remote.peer.clone(),
            source: remote.source.clone(),
            codec: GameAudioOpusCodec::new(128).ok()?,
            packets: BTreeMap::new(),
            expected: None,
            floor: None,
            timestamp: None,
            start: remote.arrival,
            losses: 0,
            target: AdaptiveTarget::default(),
            hold_ticks: 0,
            catch_up: false,
            counters: remote.counters.clone(),
        })
    }
    pub(crate) fn matches(&self, peer: &str, source: &GameAudioReceiveSource) -> bool {
        self.peer == peer && self.source.same_source(source)
    }
    pub(crate) fn is_current(&self) -> bool {
        self.source.is_current()
    }
    pub(crate) fn counters(&self) -> Arc<GameCounters> {
        self.counters.clone()
    }
    pub(crate) fn source(&self) -> GameAudioReceiveSource {
        self.source.clone()
    }
    pub(crate) fn peer(&self) -> &str {
        &self.peer
    }
    pub(crate) fn push(&mut self, frame: EncodedGameAudioFrame, arrival: Instant) {
        if !self.is_current() || frame.sequence != frame.frame_id as u16 {
            return;
        }
        if self.floor.is_some_and(|floor| {
            frame.frame_id.wrapping_sub(floor) == 0
                || frame.frame_id.wrapping_sub(floor) >= (1 << 31)
        }) {
            return;
        }
        if self
            .expected
            .is_some_and(|e| frame.frame_id.wrapping_sub(e) > 64)
        {
            self.packets.clear();
            self.expected = None;
            self.start = arrival;
            if let Ok(codec) = GameAudioOpusCodec::new(128) {
                self.codec = codec;
            }
            self.timestamp = None;
            self.losses = 0;
            self.target = AdaptiveTarget::default();
            self.hold_ticks = 0;
            self.catch_up = false;
        }
        if self.packets.contains_key(&frame.frame_id) {
            return;
        }
        if self.packets.len() >= MAX_PACKETS {
            return;
        }
        let change = self
            .target
            .observe(frame.frame_id, frame.timestamp, arrival);
        if self.expected.is_some() {
            if change > 0 {
                // At most three extra ticks can be introduced by a 20->80 ms
                // increase. Never repeat the last PCM block to build depth.
                self.hold_ticks = self.hold_ticks.saturating_add(change as u8).min(3);
                self.catch_up = false;
            } else if change < 0 {
                self.hold_ticks = self.hold_ticks.saturating_sub(change.unsigned_abs());
                self.catch_up = true;
            }
        }
        self.packets.insert(frame.frame_id, (frame, arrival));
    }
    pub(crate) fn pop(&mut self, now: Instant) -> Option<StereoAudioFrame> {
        if !self.is_current() {
            self.packets.clear();
            return None;
        }
        self.packets
            .retain(|_, (_, arrival)| now.saturating_duration_since(*arrival) <= MAX_AGE);
        if self.expected.is_none() {
            if now.saturating_duration_since(self.start) < self.target.delay()
                || self.packets.is_empty()
            {
                return None;
            }
            // Before the first playout, the earliest serial frame may straddle wrap.
            let first = *self.packets.keys().next()?;
            let first = self.packets.keys().copied().fold(first, |a, b| {
                if a.wrapping_sub(b) < (1 << 31) {
                    b
                } else {
                    a
                }
            });
            self.expected = Some(first);
        }
        if self.hold_ticks != 0 && !self.packets.is_empty() {
            self.hold_ticks -= 1;
            return None;
        }
        if self.catch_up {
            let expected = self.expected?;
            if self.packets.len() > usize::from(self.target.frames)
                && self.packets.contains_key(&expected)
                && self.packets.contains_key(&expected.wrapping_add(1))
            {
                // One bounded skip reduces accumulated latency. The timestamp
                // gap below resets Opus prediction before the next decode.
                self.packets.remove(&expected);
                self.floor = Some(expected);
                self.expected = Some(expected.wrapping_add(1));
                self.catch_up = false;
            }
        }
        let expected = self.expected?;
        self.expected = Some(expected.wrapping_add(1));
        self.floor = Some(expected);
        if let Some((frame, _)) = self.packets.remove(&expected) {
            if self
                .timestamp
                .is_some_and(|previous| frame.timestamp.wrapping_sub(previous) != 960)
            {
                if let Ok(codec) = GameAudioOpusCodec::new(128) {
                    self.codec = codec;
                }
            }
            self.timestamp = Some(frame.timestamp);
            self.losses = 0;
            return Some(match self.codec.decode(&frame.payload) {
                Ok(pcm) => {
                    self.counters.decoded.fetch_add(1, Ordering::Relaxed);
                    pcm
                }
                Err(_) => self.codec.plc(),
            });
        }
        self.losses = self.losses.saturating_add(1);
        if self.losses > MAX_PLC_TICKS {
            self.expected = None;
            self.start = now;
            self.target = AdaptiveTarget::default();
            self.hold_ticks = 0;
            self.catch_up = false;
            return None;
        }
        Some(self.codec.plc())
    }
}

#[cfg(test)]
mod target_tests {
    use super::*;

    #[test]
    fn starts_at_forty_ms_and_requires_stability_before_twenty_ms() {
        let start = Instant::now();
        let mut target = AdaptiveTarget::default();
        assert_eq!(target.delay(), Duration::from_millis(40));
        target.observe(0, 0, start);
        for id in 1..u32::from(STABLE_PACKETS) {
            assert_eq!(
                target.observe(
                    id,
                    id * 960,
                    start + Duration::from_millis(u64::from(id) * 20)
                ),
                0
            );
        }
        assert_eq!(target.frames, 2);
        let id = u32::from(STABLE_PACKETS);
        assert_eq!(
            target.observe(
                id,
                id * 960,
                start + Duration::from_millis(u64::from(id) * 20)
            ),
            -1
        );
        assert_eq!(target.delay(), Duration::from_millis(20));
    }

    #[test]
    fn delayed_forward_packets_raise_target_and_stable_path_recovers_gradually() {
        let start = Instant::now();
        let mut target = AdaptiveTarget::default();
        target.observe(0, 0, start);
        assert_eq!(
            target.observe(1, 960, start + Duration::from_millis(400)),
            2
        );
        assert_eq!(target.delay(), Duration::from_millis(80));
        let mut reductions = Vec::new();
        for id in 2..=400 {
            let change = target.observe(
                id,
                id * 960,
                start + Duration::from_millis(400 + u64::from(id - 1) * 20),
            );
            assert!((1..=4).contains(&target.frames));
            if change < 0 {
                assert_eq!(change, -1);
                reductions.push(id);
            }
        }
        assert_eq!(target.frames, 1);
        assert_eq!(reductions.len(), 3);
        assert!(reductions
            .windows(2)
            .all(|ids| ids[1] - ids[0] >= u32::from(STABLE_PACKETS)));
    }

    #[test]
    fn reordered_duplicate_and_backwards_clock_samples_do_not_move_timing_anchor() {
        let start = Instant::now();
        let mut target = AdaptiveTarget::default();
        target.observe(0, 0, start);
        target.observe(2, 1920, start + Duration::from_millis(40));
        let anchor = target.timing;
        let stable = target.stable;
        for (id, timestamp, arrival) in [
            (1, 960, start + Duration::from_millis(900)),
            (2, 1920, start + Duration::from_millis(1000)),
            (3, 2880, start + Duration::from_millis(10)),
            (
                2_u32.wrapping_add(1 << 31),
                0,
                start + Duration::from_secs(2),
            ),
        ] {
            assert_eq!(target.observe(id, timestamp, arrival), 0);
            assert_eq!(target.timing, anchor);
            assert_eq!(target.stable, stable);
            assert_eq!(target.jitter_ms, 0.0);
            assert_eq!(target.frames, 2);
        }
        target.observe(3, 2880, start + Duration::from_millis(60));
        assert_eq!(target.jitter_ms, 0.0);
    }

    #[test]
    fn frame_and_timestamp_wrap_are_contiguous_but_capture_gap_is_not_network_jitter() {
        let start = Instant::now();
        let mut target = AdaptiveTarget::default();
        target.observe(u32::MAX, u32::MAX - 959, start);
        target.observe(0, 0, start + Duration::from_millis(20));
        assert_eq!(target.jitter_ms, 0.0);
        target.observe(1, 48_000, start + Duration::from_secs(1));
        assert_eq!(target.jitter_ms, 0.0);
        assert_eq!(target.frames, 2);
        assert_eq!(target.stable, 0);
        target.observe(2, 48_960, start + Duration::from_millis(1020));
        assert_eq!(target.jitter_ms, 0.0);
    }
}

#[cfg(all(test, feature = "opus-game-audio"))]
mod tests {
    use super::*;
    use crate::game_audio::{GameAudioSourceGate, StereoAudioFrame};
    use std::sync::{atomic::AtomicBool, Arc};

    fn fixture(start: Instant) -> (GameReceiver, Vec<u8>) {
        let gate = GameAudioSourceGate::new();
        let mut codec = GameAudioOpusCodec::new(128).unwrap();
        let payload = codec
            .encode(
                &gate
                    .stamp()
                    .unwrap()
                    .frame(StereoAudioFrame::default(), 0)
                    .unwrap(),
            )
            .unwrap()
            .frame()
            .payload
            .clone();
        let (_, source) = GameAudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
        let remote = RemoteGameFrame {
            peer: "adaptive".into(),
            frame: EncodedGameAudioFrame {
                sequence: 0,
                frame_id: 0,
                timestamp: 0,
                payload: payload.clone(),
            },
            arrival: start,
            source,
            revision: 1,
            counters: Arc::new(GameCounters::default()),
        };
        (GameReceiver::new(&remote).unwrap(), payload)
    }

    fn packet(id: u32, payload: &[u8]) -> EncodedGameAudioFrame {
        EncodedGameAudioFrame {
            sequence: id as u16,
            frame_id: id,
            timestamp: id.wrapping_mul(960),
            payload: payload.to_vec(),
        }
    }

    #[test]
    fn target_growth_holds_bounded_ticks_then_loss_stops_after_six_plc_blocks() {
        let start = Instant::now();
        let (mut receiver, payload) = fixture(start);
        receiver.push(packet(0, &payload), start);
        assert!(receiver.pop(start + Duration::from_millis(40)).is_some());
        receiver.push(packet(1, &payload), start + Duration::from_millis(400));
        assert_eq!(receiver.target.frames, 4);
        assert_eq!(receiver.hold_ticks, 2);
        for ms in [400, 420] {
            assert!(receiver.pop(start + Duration::from_millis(ms)).is_none());
            assert_eq!(receiver.expected, Some(1));
        }
        assert!(receiver.pop(start + Duration::from_millis(440)).is_some());
        assert_eq!(receiver.expected, Some(2));
        for tick in 1..=6 {
            assert!(receiver
                .pop(start + Duration::from_millis(440 + tick * 20))
                .is_some());
        }
        assert!(receiver.pop(start + Duration::from_millis(580)).is_none());
        assert_eq!(receiver.expected, None);
        assert_eq!(receiver.target.delay(), Duration::from_millis(40));
        assert_eq!(receiver.hold_ticks, 0);
    }

    #[test]
    fn stable_real_playout_reaches_twenty_ms_and_reordering_does_not_raise_it() {
        let start = Instant::now();
        let (mut receiver, payload) = fixture(start);
        for id in 0..100 {
            let now = start + Duration::from_millis(u64::from(id) * 20);
            receiver.push(packet(id, &payload), now);
            let played = receiver.pop(now);
            if id < 2 {
                assert!(played.is_none());
            } else {
                assert!(played.is_some());
            }
            assert!(receiver.packets.len() <= MAX_PACKETS);
        }
        assert_eq!(receiver.target.frames, 1);
        assert_eq!(receiver.expected, Some(99));
        // Receive the later serial frame first, then its predecessor. Only
        // the forward high-water observation contributes to the estimator.
        receiver.push(packet(101, &payload), start + Duration::from_millis(2020));
        let anchor = receiver.target.timing;
        receiver.push(packet(100, &payload), start + Duration::from_millis(2040));
        receiver.push(packet(101, &payload), start + Duration::from_millis(2060));
        assert_eq!(receiver.target.timing, anchor);
        assert_eq!(receiver.target.frames, 1);
        assert!(receiver.pop(start + Duration::from_millis(2060)).is_some());
    }

    #[test]
    fn downward_step_skips_one_buffered_packet_without_unbounded_drain() {
        let start = Instant::now();
        let (mut receiver, payload) = fixture(start);
        for id in 10..=12 {
            receiver.push(packet(id, &payload), start);
        }
        receiver.expected = Some(10);
        receiver.floor = Some(9);
        receiver.timestamp = Some(9 * 960);
        receiver.target.frames = 1;
        receiver.catch_up = true;
        assert!(receiver.pop(start + Duration::from_millis(40)).is_some());
        assert_eq!(receiver.expected, Some(12));
        assert_eq!(receiver.floor, Some(11));
        assert_eq!(receiver.timestamp, Some(11 * 960));
        assert_eq!(receiver.packets.len(), 1);
        assert!(receiver.packets.contains_key(&12));
        assert!(!receiver.catch_up);
    }

    #[test]
    fn fresh_receiver_resets_adaptation_and_expired_packets_do_not_bypass_startup() {
        let start = Instant::now();
        let (mut receiver, payload) = fixture(start);
        receiver.target.frames = 4;
        receiver.hold_ticks = 3;
        receiver.catch_up = true;
        let (fresh, _) = fixture(start);
        assert_eq!(fresh.target.delay(), Duration::from_millis(40));
        assert_eq!(fresh.hold_ticks, 0);
        assert!(!fresh.catch_up);
        receiver.push(packet(0, &payload), start);
        assert!(receiver.pop(start + Duration::from_millis(121)).is_none());
        assert!(receiver.packets.is_empty());
    }

    #[test]
    fn wrap_reorder_duplicate_capacity_and_retirement_are_bounded() {
        let gate = GameAudioSourceGate::new();
        let stamp = gate.stamp().unwrap();
        let mut codec = GameAudioOpusCodec::new(128).unwrap();
        let payload = codec
            .encode(&stamp.frame(StereoAudioFrame::default(), 0).unwrap())
            .unwrap()
            .frame()
            .payload
            .clone();
        let start = Instant::now();
        let (controller, source) = GameAudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
        let frame = |id: u32| EncodedGameAudioFrame {
            sequence: id as u16,
            frame_id: id,
            timestamp: id.wrapping_mul(960),
            payload: payload.clone(),
        };
        let first = RemoteGameFrame {
            peer: "p".into(),
            frame: frame(u32::MAX),
            arrival: start,
            source,
            revision: 1,
            counters: Arc::new(GameCounters::default()),
        };
        let mut jitter = GameReceiver::new(&first).unwrap();
        jitter.push(frame(0), start);
        jitter.push(frame(u32::MAX), start);
        jitter.push(frame(0), start);
        assert_eq!(jitter.packets.len(), 2);
        assert!(jitter.pop(start + Duration::from_millis(20)).is_none());
        assert!(jitter.pop(start + Duration::from_millis(40)).is_some());
        assert_eq!(jitter.expected, Some(0));
        assert!(jitter.pop(start + Duration::from_millis(60)).is_some());
        assert_eq!(jitter.expected, Some(1));
        for id in 1..20 {
            jitter.push(frame(id), start + Duration::from_millis(60));
        }
        assert_eq!(jitter.packets.len(), 6);
        controller.revoke();
        assert!(jitter.pop(start + Duration::from_millis(80)).is_none());
        assert!(jitter.packets.is_empty());
    }
}
