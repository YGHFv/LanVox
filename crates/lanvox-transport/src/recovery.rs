//! Bounded media recovery foundations. QUIC datagrams themselves are unreliable;
//! the caller can serialize due NACKs as feedback and retransmit a cached packet.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use bytes::Bytes;
use lanvox_proto::MediaPacketHeader;

use crate::TransportConfig;

pub const RETRANSMIT_HISTORY: Duration = Duration::from_millis(150);
const MAX_HISTORY_PACKETS: usize = 4096;
const MAX_GAP: u16 = 512;
const REORDER_GRACE: Duration = Duration::from_millis(5);
const RETRY_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone)]
pub struct CachedMediaPacket {
    pub header: MediaPacketHeader,
    pub payload: Bytes,
    pub sent_at: Instant,
}

#[derive(Default)]
pub struct PacketRetransmitCache {
    packets: VecDeque<CachedMediaPacket>,
}

impl PacketRetransmitCache {
    pub fn insert(&mut self, header: MediaPacketHeader, payload: Bytes, now: Instant) {
        self.expire(now);
        // A retransmission replaces the old sequence entry rather than growing it.
        self.packets.retain(|p| {
            p.header.stream_id != header.stream_id || p.header.packet_seq != header.packet_seq
        });
        if self.packets.len() == MAX_HISTORY_PACKETS {
            self.packets.pop_front();
        }
        self.packets.push_back(CachedMediaPacket {
            header,
            payload,
            sent_at: now,
        });
    }

    pub fn get(
        &mut self,
        stream_id: u8,
        packet_seq: u16,
        now: Instant,
    ) -> Option<CachedMediaPacket> {
        self.expire(now);
        self.packets
            .iter()
            .rev()
            .find(|p| p.header.stream_id == stream_id && p.header.packet_seq == packet_seq)
            .cloned()
    }

    pub fn expire(&mut self, now: Instant) {
        self.packets
            .retain(|p| now.saturating_duration_since(p.sent_at) < RETRANSMIT_HISTORY);
    }

    pub fn len(&self) -> usize {
        self.packets.len()
    }
    pub fn is_empty(&self) -> bool {
        self.packets.is_empty()
    }
}

struct Missing {
    since: Instant,
    last_nack: Option<Instant>,
    retries: u8,
}

struct ReceiveStream {
    newest: u16,
    missing: BTreeMap<u16, Missing>,
}

pub struct NackTracker {
    streams: BTreeMap<u8, ReceiveStream>,
    max_retries: u8,
    max_rtt_ms: u32,
}

impl Default for NackTracker {
    fn default() -> Self {
        Self::new(&TransportConfig::default())
    }
}

impl NackTracker {
    pub fn new(config: &TransportConfig) -> Self {
        Self {
            streams: BTreeMap::new(),
            max_retries: config.max_nack_retries,
            max_rtt_ms: config.nack_max_rtt_ms,
        }
    }

    /// Track per-stream 16-bit sequences, including wrap, duplicates and reorder.
    /// Discontinuities larger than 512 reset the window instead of allocating an
    /// unbounded loss range (a new sender should use a new stream id).
    pub fn observe(&mut self, stream_id: u8, seq: u16, now: Instant) {
        let Some(stream) = self.streams.get_mut(&stream_id) else {
            self.streams.insert(
                stream_id,
                ReceiveStream {
                    newest: seq,
                    missing: BTreeMap::new(),
                },
            );
            return;
        };
        stream.missing.remove(&seq);
        let advance = seq.wrapping_sub(stream.newest);
        if advance == 0 || advance >= 32768 {
            return;
        }
        if advance > MAX_GAP {
            stream.missing.clear();
        } else {
            for offset in 1..advance {
                stream
                    .missing
                    .entry(stream.newest.wrapping_add(offset))
                    .or_insert(Missing {
                        since: now,
                        last_nack: None,
                        retries: 0,
                    });
            }
        }
        stream.newest = seq;
        stream.missing.retain(|seq, missing| {
            stream.newest.wrapping_sub(*seq) <= MAX_GAP
                && now.saturating_duration_since(missing.since) < RETRANSMIT_HISTORY
        });
    }

    /// A small reorder grace, 20ms retry spacing, configured RTT ceiling and retry
    /// budget avoid useless feedback after the sender's 150ms history expires.
    pub fn nacks_due(&mut self, now: Instant, rtt: Duration) -> Vec<(u8, u16)> {
        let mut due = Vec::new();
        for (&id, stream) in &mut self.streams {
            stream.missing.retain(|_, missing| {
                now.saturating_duration_since(missing.since) < RETRANSMIT_HISTORY
            });
            if rtt > Duration::from_millis(u64::from(self.max_rtt_ms)) {
                continue;
            }
            for (&seq, missing) in &mut stream.missing {
                if missing.retries >= self.max_retries
                    || now.saturating_duration_since(missing.since) < REORDER_GRACE
                    || missing
                        .last_nack
                        .is_some_and(|last| now.saturating_duration_since(last) < RETRY_INTERVAL)
                {
                    continue;
                }
                missing.retries += 1;
                missing.last_nack = Some(now);
                due.push((id, seq));
            }
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanvox_proto::{media::MEDIA_PROTO_VERSION, MediaFlags, MediaPacketType};

    #[test]
    fn history_is_stream_specific_bounded_and_expires_at_150ms() {
        let now = Instant::now();
        let mut cache = PacketRetransmitCache::default();
        let mut header = MediaPacketHeader {
            version: MEDIA_PROTO_VERSION,
            packet_type: MediaPacketType::Voice,
            flags: MediaFlags::default(),
            stream_id: 1,
            packet_seq: 65535,
            frame_id: 0,
            timestamp: 0,
            frag_index: 0,
            frag_count: 1,
            payload_len: 1,
        };
        cache.insert(header, Bytes::from_static(b"x"), now);
        assert!(cache.get(2, 65535, now).is_none());
        assert!(cache
            .get(1, 65535, now + Duration::from_millis(149))
            .is_some());
        assert!(cache.get(1, 65535, now + RETRANSMIT_HISTORY).is_none());
        for seq in 0..5000 {
            header.packet_seq = seq;
            cache.insert(header, Bytes::new(), now);
        }
        assert_eq!(cache.len(), MAX_HISTORY_PACKETS);
        assert!(cache.get(1, 0, now).is_none());
        assert!(cache.get(1, 4999, now).is_some());
    }

    #[test]
    fn gaps_wrap_reorder_duplicates_rtt_and_retry_budget() {
        let now = Instant::now();
        let mut tracker = NackTracker::default();
        tracker.observe(1, 65534, now);
        tracker.observe(1, 1, now);
        tracker.observe(2, 10, now);
        tracker.observe(2, 12, now);
        tracker.observe(1, 65535, now); // Reordered arrival repairs one gap.
        tracker.observe(1, 1, now); // Duplicate must not add gaps.
        assert!(tracker.nacks_due(now, Duration::ZERO).is_empty());
        let t = now + Duration::from_millis(5);
        assert!(tracker.nacks_due(t, Duration::from_millis(61)).is_empty());
        assert_eq!(
            tracker.nacks_due(t, Duration::from_millis(20)),
            vec![(1, 0), (2, 11)]
        );
        assert!(tracker.nacks_due(t, Duration::ZERO).is_empty());
        assert_eq!(
            tracker.nacks_due(t + RETRY_INTERVAL, Duration::ZERO),
            vec![(1, 0), (2, 11)]
        );
        assert!(tracker
            .nacks_due(t + RETRY_INTERVAL * 2, Duration::ZERO)
            .is_empty());
        tracker.observe(1, 0, t); // Late repair does not move newest backwards.
        tracker.observe(1, 3, t);
        assert_eq!(
            tracker.nacks_due(t + REORDER_GRACE, Duration::ZERO),
            vec![(1, 2)]
        );
        assert!(tracker
            .nacks_due(now + RETRANSMIT_HISTORY, Duration::ZERO)
            .iter()
            .all(|(id, _)| *id == 1));
    }

    #[test]
    fn large_discontinuities_do_not_generate_nack_storms() {
        let now = Instant::now();
        let mut tracker = NackTracker::default();
        tracker.observe(1, 0, now);
        tracker.observe(1, 10000, now);
        assert!(tracker
            .nacks_due(now + REORDER_GRACE, Duration::ZERO)
            .is_empty());
    }
}
