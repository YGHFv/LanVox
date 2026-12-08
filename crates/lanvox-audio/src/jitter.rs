//! Bounded, wrap-aware packet reordering. The caller supplies a monotonic clock
//! and calls pop once per 20 ms playout tick; no sleeps or hardware are needed in
//! tests. Decode happens AFTER reordering, so stateful PLC sees playout order.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{EncodedAudioFrame, FRAME_DURATION_MS, SAMPLE_RATE_HZ};

const MAX_DEPTH: usize = 6;
const MAX_SEQUENCE_GAP: i16 = 64;
const IDLE_LOSSES: u8 = 6;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct JitterStats {
    pub received: u64,
    pub lost: u64,
    pub out_of_order: u64,
    pub duplicates: u64,
    pub late: u64,
    pub discarded: u64,
    pub concealed: u64,
    pub buffered_frames: usize,
    pub current_depth_ms: u16,
    pub target_depth_ms: u16,
    pub jitter_ms: f32,
}

impl JitterStats {
    pub fn loss_ratio(&self) -> f32 {
        let total = self.received.saturating_add(self.lost);
        if total == 0 {
            0.0
        } else {
            self.lost as f32 / total as f32
        }
    }
}

#[derive(Debug)]
pub enum JitterOutput {
    Packet(EncodedAudioFrame),
    /// The expected packet is missing. The following packet is retained in
    /// the jitter map for its normal decode on the next playout tick.
    Recover {
        following: EncodedAudioFrame,
    },
    Conceal,
    Waiting,
}

struct BufferedPacket {
    frame: EncodedAudioFrame,
    fec_eligible: bool,
}

pub struct JitterBuffer {
    packets: BTreeMap<u16, BufferedPacket>,
    expected: Option<u16>,
    highest: Option<u16>,
    first_arrival: Option<Instant>,
    playing: bool,
    target: usize,
    hold_ticks: usize,
    stable_packets: u16,
    empty_losses: u8,
    timing: Option<(u16, u32, Instant)>,
    expected_codec: Option<crate::CodecKind>,
    stats: JitterStats,
}

impl Default for JitterBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl JitterBuffer {
    pub fn new() -> Self {
        Self {
            packets: BTreeMap::new(),
            expected: None,
            highest: None,
            first_arrival: None,
            playing: false,
            target: 2,
            hold_ticks: 0,
            stable_packets: 0,
            empty_losses: 0,
            timing: None,
            expected_codec: None,
            stats: JitterStats::default(),
        }
    }

    /// Returns false for late/duplicate/out-of-window packets. Memory is bounded
    /// to six packets even for a malicious sequence jump or a paused renderer.
    pub fn push(&mut self, packet: EncodedAudioFrame, arrival: Instant) -> bool {
        self.push_with_fec(packet, arrival, false)
    }

    /// FEC eligibility belongs to this admitted packet, never the peer globally.
    /// A packet received before authenticated capability negotiation therefore
    /// cannot become eligible retroactively.
    pub(crate) fn push_with_fec(
        &mut self,
        packet: EncodedAudioFrame,
        arrival: Instant,
        fec_eligible: bool,
    ) -> bool {
        let sequence = packet.sequence;
        if let Some(expected) = self.expected {
            let ahead = sequence.wrapping_sub(expected) as i16;
            if ahead < 0 {
                if !self.playing && ahead >= -(MAX_DEPTH as i16) {
                    self.expected = Some(sequence);
                } else {
                    self.stats.late += 1;
                    return false;
                }
            } else if ahead > MAX_SEQUENCE_GAP {
                self.stats.discarded += 1;
                return false;
            }
        } else {
            self.expected = Some(sequence);
            self.first_arrival = Some(arrival);
        }
        if self.packets.contains_key(&sequence) {
            self.stats.duplicates += 1;
            return false;
        }
        if self
            .highest
            .is_some_and(|highest| (sequence.wrapping_sub(highest) as i16) < 0)
        {
            self.stats.out_of_order += 1;
        } else {
            self.highest = Some(sequence);
        }
        self.adapt(&packet, arrival);
        let expected = self.expected.unwrap();
        if self.packets.len() == MAX_DEPTH {
            let furthest = *self
                .packets
                .keys()
                .max_by_key(|seq| seq.wrapping_sub(expected))
                .unwrap();
            self.stats.discarded += 1;
            if sequence.wrapping_sub(expected) >= furthest.wrapping_sub(expected) {
                return false;
            }
            self.packets.remove(&furthest);
        }
        self.stats.received += 1;
        self.packets.insert(
            sequence,
            BufferedPacket {
                frame: packet,
                fec_eligible,
            },
        );
        true
    }

    fn adapt(&mut self, packet: &EncodedAudioFrame, arrival: Instant) {
        if let Some((sequence, timestamp, previous)) = self.timing {
            if (packet.sequence.wrapping_sub(sequence) as i16) <= 0 {
                return;
            }
            let samples = packet.timestamp.wrapping_sub(timestamp) as i32;
            if samples > 0 && samples <= SAMPLE_RATE_HZ as i32 {
                let sender_ms = samples as f32 * 1000.0 / SAMPLE_RATE_HZ as f32;
                let receiver_ms =
                    arrival.saturating_duration_since(previous).as_secs_f32() * 1000.0;
                let variation = (receiver_ms - sender_ms).abs();
                self.stats.jitter_ms += (variation - self.stats.jitter_ms) / 16.0;
                let desired = ((20.0 + 4.0 * self.stats.jitter_ms) / 20.0).ceil() as usize;
                let desired = desired.clamp(1, MAX_DEPTH);
                if desired > self.target {
                    if self.playing {
                        self.hold_ticks += desired - self.target;
                    }
                    self.target = desired;
                    self.stable_packets = 0;
                } else if desired < self.target {
                    self.stable_packets += 1;
                    // Slow release avoids oscillating latency on each arrival.
                    if self.stable_packets >= 50 {
                        self.target -= 1;
                        self.stable_packets = 0;
                    }
                } else {
                    self.stable_packets = 0;
                }
            }
        }
        self.timing = Some((packet.sequence, packet.timestamp, arrival));
    }

    pub fn pop(&mut self, now: Instant) -> JitterOutput {
        let Some(mut expected) = self.expected else {
            return JitterOutput::Waiting;
        };
        if !self.playing {
            let delay = Duration::from_millis(self.target as u64 * u64::from(FRAME_DURATION_MS));
            if now.saturating_duration_since(self.first_arrival.unwrap()) < delay {
                return JitterOutput::Waiting;
            }
            self.playing = true;
        }
        if self.hold_ticks > 0 {
            self.hold_ticks -= 1;
            return JitterOutput::Waiting;
        }
        // Shrink actual queued delay as the adaptive target falls. These are
        // latency drops, not network loss, and are counted separately.
        while self.packets.len() > self.target + 1 && self.packets.contains_key(&expected) {
            self.packets.remove(&expected);
            self.stats.discarded += 1;
            expected = expected.wrapping_add(1);
        }
        self.expected = Some(expected.wrapping_add(1));
        if let Some(packet) = self.packets.remove(&expected) {
            self.empty_losses = 0;
            self.expected_codec = Some(packet.frame.codec);
            return JitterOutput::Packet(packet.frame);
        }
        self.stats.lost += 1;
        let following = expected.wrapping_add(1);
        if self.expected_codec == Some(crate::CodecKind::Opus) {
            if let Some(candidate) = self.packets.get(&following) {
                if candidate.fec_eligible && candidate.frame.codec == crate::CodecKind::Opus {
                    self.empty_losses = 0;
                    return JitterOutput::Recover {
                        following: candidate.frame.clone(),
                    };
                }
            }
        }
        self.stats.concealed += 1;
        if self.packets.is_empty() {
            self.empty_losses += 1;
            if self.empty_losses >= IDLE_LOSSES {
                // Mute/disconnect is not an infinite sequence of lost packets.
                // A new talkspurt can restart at any sequence after this idle gap.
                self.expected = None;
                self.highest = None;
                self.first_arrival = None;
                self.playing = false;
                self.hold_ticks = 0;
                self.empty_losses = 0;
                self.timing = None;
                self.expected_codec = None;
            }
        }
        JitterOutput::Conceal
    }

    /// A lookahead attempt that did not produce a complete Opus FEC frame
    /// falls back to PLC; record that only after the native decode fails.
    pub(crate) fn record_concealed(&mut self) {
        self.stats.concealed = self.stats.concealed.saturating_add(1);
    }

    pub fn stats(&self) -> JitterStats {
        JitterStats {
            buffered_frames: self.packets.len(),
            current_depth_ms: self.packets.len() as u16 * FRAME_DURATION_MS,
            target_depth_ms: self.target as u16 * FRAME_DURATION_MS,
            ..self.stats.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CodecKind;

    fn packet(sequence: u16, timestamp: u32) -> EncodedAudioFrame {
        EncodedAudioFrame {
            sequence,
            timestamp,
            codec: CodecKind::ImaAdpcm,
            payload: vec![],
        }
    }

    fn opus_packet(sequence: u16, timestamp: u32) -> EncodedAudioFrame {
        EncodedAudioFrame {
            sequence,
            timestamp,
            codec: CodecKind::Opus,
            payload: vec![],
        }
    }

    fn seq(output: JitterOutput) -> u16 {
        match output {
            JitterOutput::Packet(packet) => packet.sequence,
            other => panic!("expected packet, got {other:?}"),
        }
    }

    #[test]
    fn reorders_wraparound_and_detects_duplicates_and_late_packets() {
        let start = Instant::now();
        let mut buffer = JitterBuffer::new();
        assert!(buffer.push(packet(65535, 960), start));
        assert!(buffer.push(packet(0, 1920), start + Duration::from_millis(20)));
        assert!(buffer.push(packet(65534, 0), start + Duration::from_millis(21)));
        assert!(!buffer.push(packet(0, 1920), start + Duration::from_millis(22)));
        assert!(matches!(buffer.pop(start), JitterOutput::Waiting));
        assert_eq!(seq(buffer.pop(start + Duration::from_millis(40))), 65534);
        assert_eq!(seq(buffer.pop(start + Duration::from_millis(60))), 65535);
        assert_eq!(seq(buffer.pop(start + Duration::from_millis(80))), 0);
        assert!(!buffer.push(packet(65535, 960), start + Duration::from_millis(81)));
        let stats = buffer.stats();
        assert_eq!(stats.out_of_order, 1);
        assert_eq!(stats.duplicates, 1);
        assert_eq!(stats.late, 1);
    }

    #[test]
    fn missing_packet_requests_plc_then_recovers_and_idle_restarts() {
        let start = Instant::now();
        let mut buffer = JitterBuffer::new();
        buffer.push(packet(10, 0), start);
        buffer.push(packet(12, 1920), start + Duration::from_millis(40));
        assert_eq!(seq(buffer.pop(start + Duration::from_millis(40))), 10);
        assert!(matches!(
            buffer.pop(start + Duration::from_millis(60)),
            JitterOutput::Conceal
        ));
        assert_eq!(seq(buffer.pop(start + Duration::from_millis(80))), 12);
        assert_eq!(buffer.stats().lost, 1);
        for n in 0..6 {
            buffer.pop(start + Duration::from_millis(100 + n * 20));
        }
        assert!(matches!(
            buffer.pop(start + Duration::from_secs(2)),
            JitterOutput::Waiting
        ));
        assert!(buffer.push(packet(13, 100_000), start + Duration::from_secs(3)));
        assert_eq!(seq(buffer.pop(start + Duration::from_millis(3120))), 13);
    }

    #[test]
    fn adapts_between_twenty_and_one_twenty_ms_and_bounds_memory() {
        let start = Instant::now();
        let mut buffer = JitterBuffer::new();
        let mut clock = start;
        for n in 0..30 {
            clock += Duration::from_millis(if n % 2 == 0 { 200 } else { 1 });
            buffer.push(packet(n, u32::from(n) * 960), clock);
            assert!(buffer.stats().current_depth_ms <= 120);
        }
        assert_eq!(buffer.stats().target_depth_ms, 120);
        // Consume/expire the old talkspurt, then drive a long stable one.
        for _ in 0..100 {
            clock += Duration::from_millis(20);
            buffer.pop(clock);
        }
        for n in 30..600 {
            clock += Duration::from_millis(20);
            buffer.push(packet(n, u32::from(n) * 960), clock);
            buffer.pop(clock);
        }
        assert_eq!(buffer.stats().target_depth_ms, 20);
        assert!(buffer.stats().discarded > 0);
    }

    #[test]
    fn fec_lookahead_recovers_one_loss_and_retains_following_packet() {
        let start = Instant::now();
        let mut buffer = JitterBuffer::new();
        assert!(buffer.push_with_fec(
            opus_packet(12, 2_880),
            start + Duration::from_millis(20),
            true
        ));
        assert!(buffer.push_with_fec(opus_packet(10, 960), start, false));

        assert_eq!(seq(buffer.pop(start + Duration::from_millis(60))), 10);
        match buffer.pop(start + Duration::from_millis(80)) {
            JitterOutput::Recover { following } => assert_eq!(following.sequence, 12),
            other => panic!("expected FEC lookahead, got {other:?}"),
        }
        assert_eq!(seq(buffer.pop(start + Duration::from_millis(100))), 12);
        let stats = buffer.stats();
        assert_eq!(stats.lost, 1);
        assert_eq!(stats.concealed, 0, "FEC does not count as PLC");
        assert_eq!(stats.received, 2, "lookahead is not consumed early");
        assert_eq!(stats.out_of_order, 1);
    }

    #[test]
    fn fec_requires_packet_scoped_capability_exact_sequence_and_opus_continuity() {
        let start = Instant::now();

        // A duplicate that arrives with FEC permission cannot upgrade the
        // already-admitted ineligible packet.
        let mut duplicate = JitterBuffer::new();
        assert!(duplicate.push_with_fec(opus_packet(10, 960), start, false));
        assert!(duplicate.push_with_fec(opus_packet(12, 2_880), start, false));
        assert!(!duplicate.push_with_fec(opus_packet(12, 2_880), start, true));
        assert_eq!(seq(duplicate.pop(start + Duration::from_millis(40))), 10);
        assert!(matches!(
            duplicate.pop(start + Duration::from_millis(60)),
            JitterOutput::Conceal
        ));
        assert_eq!(duplicate.stats().concealed, 1);

        // A non-Opus frame breaks the codec fence even when the next packet is
        // Opus and marked FEC-eligible.
        let mut switched = JitterBuffer::new();
        assert!(switched.push(opus_packet(20, 0), start));
        assert!(switched.push(packet(22, 1_920), start + Duration::from_millis(40)));
        assert!(switched.push_with_fec(
            opus_packet(23, 2_880),
            start + Duration::from_millis(60),
            true
        ));
        assert_eq!(seq(switched.pop(start + Duration::from_millis(40))), 20);
        assert!(matches!(
            switched.pop(start + Duration::from_millis(60)),
            JitterOutput::Conceal
        ));
        assert_eq!(seq(switched.pop(start + Duration::from_millis(80))), 22);
        assert_eq!(seq(switched.pop(start + Duration::from_millis(100))), 23);
    }

    #[test]
    fn fec_recovers_only_the_last_packet_of_a_burst_across_sequence_wrap() {
        let start = Instant::now();
        let mut buffer = JitterBuffer::new();
        assert!(buffer.push_with_fec(opus_packet(u16::MAX - 2, u32::MAX - 1_919), start, false));
        assert!(buffer.push_with_fec(opus_packet(0, 960), start + Duration::from_millis(60), true));
        assert_eq!(
            seq(buffer.pop(start + Duration::from_millis(40))),
            u16::MAX - 2
        );
        assert!(matches!(
            buffer.pop(start + Duration::from_millis(60)),
            JitterOutput::Conceal
        ));
        match buffer.pop(start + Duration::from_millis(80)) {
            JitterOutput::Recover { following } => assert_eq!(following.sequence, 0),
            other => panic!("expected wrapped FEC lookahead, got {other:?}"),
        }
        assert_eq!(seq(buffer.pop(start + Duration::from_millis(100))), 0);
        let stats = buffer.stats();
        assert_eq!(stats.lost, 2);
        assert_eq!(stats.concealed, 1);
    }
}
