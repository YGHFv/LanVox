//! Only original source stamps may cross native-packet and 20ms boundaries.
use crate::game_audio::{GameAudioSourceStamp, StampedGameAudioFrame, StereoAudioFrame};
pub(super) struct Framer {
    partial: Vec<[f32; 2]>,
    stamp: Option<GameAudioSourceStamp>,
    first_tick: u64,
    next_tick: Option<u64>,
    source: Option<GameAudioSourceStamp>,
    discontinuity: bool,
}
impl Framer {
    pub(super) fn new() -> Self {
        Self {
            partial: Vec::with_capacity(960),
            stamp: None,
            first_tick: 0,
            next_tick: None,
            source: None,
            discontinuity: false,
        }
    }
    pub(super) fn reset(&mut self) {
        self.partial.clear();
        self.stamp = None;
        // Keep the last accepted packet's end: a flagged discontinuity does
        // not authorize replaying an older native packet under a new anchor.
        self.discontinuity = true;
    }
    #[cfg(test)]
    pub(super) fn feed(
        &mut self,
        pcm: Vec<[f32; 2]>,
        qpc_100ns: u64,
        stamp: GameAudioSourceStamp,
        publish: impl FnMut(StampedGameAudioFrame),
    ) {
        self.feed_packet(pcm, qpc_100ns, stamp, false, publish);
    }
    pub(super) fn feed_packet(
        &mut self,
        pcm: Vec<[f32; 2]>,
        qpc_100ns: u64,
        stamp: GameAudioSourceStamp,
        discontinuity: bool,
        mut publish: impl FnMut(StampedGameAudioFrame),
    ) {
        if !stamp.is_current() {
            self.reset();
            return;
        }
        let tick = ((u128::from(qpc_100ns) * 48_000) / 10_000_000).min(u128::from(u64::MAX)) as u64;
        if pcm.is_empty() {
            return;
        }
        if self
            .source
            .as_ref()
            .is_some_and(|old| !old.same_source(&stamp))
        {
            self.reset();
            self.next_tick = None;
        }
        if let Some(expected) = self.next_tick {
            // Integer conversion of a 100 ns position to sample ticks can
            // round adjacent native positions by one sample. Larger overlap
            // is stale PCM: discard it without changing the accepted anchor.
            if tick.saturating_add(1) < expected {
                return;
            }
            if tick > expected.saturating_add(1) {
                self.reset();
            }
        }
        if discontinuity {
            self.reset();
        }
        self.source = Some(stamp.clone());
        if self.partial.is_empty() {
            self.first_tick = tick;
            self.stamp = Some(stamp.clone());
        }
        self.next_tick = tick.checked_add(pcm.len() as u64);
        let mut current_tick = tick;
        for sample in pcm {
            if !stamp.is_current() {
                self.reset();
                return;
            }
            if self.partial.is_empty() {
                self.first_tick = current_tick;
                self.stamp = Some(stamp.clone());
            }
            self.partial.push(sample.map(|v| {
                if v.is_finite() {
                    v.clamp(-1.0, 1.0)
                } else {
                    0.0
                }
            }));
            current_tick = current_tick.saturating_add(1);
            if self.partial.len() == 960 {
                let mut samples = [[0.0; 2]; 960];
                samples.copy_from_slice(&self.partial);
                if let Some(mut frame) = self.stamp.as_ref().and_then(|source| {
                    source.frame(StereoAudioFrame { samples }, self.first_tick as u32)
                }) {
                    if self.discontinuity {
                        frame.mark_discontinuity();
                        self.discontinuity = false;
                    }
                    publish(frame);
                }
                self.partial.clear();
                self.stamp = None;
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_audio::GameAudioSourceGate;
    #[test]
    fn backward_overlap_and_duplicate_packets_preserve_accepted_partial_and_anchor() {
        let gate = GameAudioSourceGate::new();
        let stamp = gate.stamp().unwrap();
        let mut framer = Framer::new();
        let mut frames = Vec::new();
        framer.feed(vec![[0.2, 0.4]; 480], 10_000_000, stamp.clone(), |f| {
            frames.push(f)
        });
        assert_eq!(framer.next_tick, Some(48_480));
        for qpc in [9_000_000, 10_000_000, 10_050_000] {
            // Even an old packet flagged discontinuous cannot erase or replace
            // the high-water anchor and its original pending PCM.
            framer.feed_packet(vec![[0.9, 0.9]; 960], qpc, stamp.clone(), true, |f| {
                frames.push(f)
            });
            assert_eq!(framer.next_tick, Some(48_480));
            assert_eq!(framer.partial.len(), 480);
            assert!(frames.is_empty());
        }
        framer.feed(vec![[0.6, 0.8]; 480], 10_100_000, stamp, |f| frames.push(f));
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].timestamp(), 48_000);
        assert!(frames[0].frame().samples[..480]
            .iter()
            .all(|s| *s == [0.2, 0.4]));
        assert!(frames[0].frame().samples[480..]
            .iter()
            .all(|s| *s == [0.6, 0.8]));
        assert!(!frames[0].has_discontinuity());
    }

    #[test]
    fn one_sample_qpc_rounding_is_tolerated_but_two_sample_overlap_is_dropped() {
        for rounding in [-1_i64, 0, 1] {
            let gate = GameAudioSourceGate::new();
            let mut framer = Framer::new();
            let mut frames = Vec::new();
            let first_qpc = 10_000_001; // 48,000 ticks after integer division.
            framer.feed(
                vec![[0.2, 0.4]; 480],
                first_qpc,
                gate.stamp().unwrap(),
                |f| frames.push(f),
            );
            let expected = 48_480_u64;
            let sample_tick = (expected as i64 + rounding) as u64;
            let qpc = (sample_tick * 10_000_000).div_ceil(48_000);
            assert_eq!(qpc * 48_000 / 10_000_000, sample_tick);
            framer.feed(vec![[0.6, 0.8]; 480], qpc, gate.stamp().unwrap(), |f| {
                frames.push(f)
            });
            assert_eq!(frames.len(), 1);
            assert!(!frames[0].has_discontinuity());
            assert_eq!(frames[0].timestamp(), 48_000);
        }
        let gate = GameAudioSourceGate::new();
        let mut framer = Framer::new();
        framer.feed(
            vec![[0.2, 0.4]; 480],
            10_000_000,
            gate.stamp().unwrap(),
            |_| {},
        );
        let qpc = (48_478_u64 * 10_000_000).div_ceil(48_000);
        framer.feed(vec![[0.9, 0.9]; 480], qpc, gate.stamp().unwrap(), |_| {
            panic!("stale overlap emitted")
        });
        assert_eq!(framer.partial.len(), 480);
        assert_eq!(framer.next_tick, Some(48_480));
    }

    #[test]
    fn native_discontinuity_and_forward_gap_mark_only_next_complete_original_block() {
        let gate = GameAudioSourceGate::new();
        let mut framer = Framer::new();
        let mut frames = Vec::new();
        framer.feed(vec![[0.1, 0.2]; 480], 0, gate.stamp().unwrap(), |f| {
            frames.push(f)
        });
        framer.feed_packet(
            vec![[0.3, 0.4]; 480],
            100_000,
            gate.stamp().unwrap(),
            true,
            |f| frames.push(f),
        );
        assert!(frames.is_empty());
        framer.feed(
            vec![[0.5, 0.6]; 1440],
            200_000,
            gate.stamp().unwrap(),
            |f| frames.push(f),
        );
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].timestamp(), 480);
        assert!(frames[0].has_discontinuity());
        assert!(!frames[1].has_discontinuity());
        assert!(frames[0].frame().samples[..480]
            .iter()
            .all(|s| *s == [0.3, 0.4]));
        framer.feed(
            vec![[0.7, 0.8]; 1920],
            10_000_000,
            gate.stamp().unwrap(),
            |f| frames.push(f),
        );
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[2].timestamp(), 48_000);
        assert!(frames[2].has_discontinuity());
        assert!(!frames[3].has_discontinuity());
    }
    #[test]
    fn original_partial_cannot_cross_source_and_qpc_is_already_100ns() {
        let old = GameAudioSourceGate::new();
        let new = GameAudioSourceGate::new();
        let mut framer = Framer::new();
        let mut frames = Vec::new();
        framer.feed(
            vec![[0.2, 0.4]; 480],
            10_000_000,
            old.stamp().unwrap(),
            |f| frames.push(f),
        );
        old.close();
        framer.feed(
            vec![[0.6, 0.8]; 960],
            20_000_000,
            new.stamp().unwrap(),
            |f| frames.push(f),
        );
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].timestamp(), 96_000);
        assert!(frames[0]
            .frame()
            .samples
            .iter()
            .all(|sample| *sample == [0.6, 0.8]));
        // Inspect values only through the read-only frame accessor.
        assert!(frames[0].source_stamp().same_source(&new.stamp().unwrap()));
    }
    #[test]
    fn retired_copy_and_large_clock_gap_clear_partial() {
        let gate = GameAudioSourceGate::new();
        let stamp = gate.stamp().unwrap();
        let mut framer = Framer::new();
        let mut frames = Vec::new();
        framer.feed(vec![[0.1, 0.2]; 480], 0, stamp.clone(), |f| frames.push(f));
        framer.feed(vec![[0.3, 0.4]; 480], 10_000_000, stamp.clone(), |f| {
            frames.push(f)
        });
        assert!(frames.is_empty());
        gate.close();
        framer.feed(vec![[0.5, 0.6]; 960], 10_100_000, stamp, |f| frames.push(f));
        assert!(frames.is_empty());
    }
}
