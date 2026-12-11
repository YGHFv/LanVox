//! Selective, bounded recovery for video over unreliable media datagrams.
//! Callers carry `(stream_id, packet_seq)` NACK lists over their control channel;
//! retransmissions must go through the same QoS scheduler as original packets.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Cursor;
use std::time::{Duration, Instant};

use bytes::Bytes;
use lanvox_proto::{MediaPacketHeader, MediaPacketType};
use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::{MediaSendFence, TransportConfig};

pub const RETRANSMIT_HISTORY: Duration = Duration::from_millis(150);
/// Reserved by lanvox-core's voice protocol. Also filter by packet type, since
/// older clients can use a different stream ID for voice. This crate cannot
/// depend on lanvox-core (which itself depends on the transport).
pub const VOICE_STREAM_ID: u8 = 1;
/// The only stream allowed in an on-wire NACK batch. Feedback for another
/// media stream is ignored rather than allowing a peer to steer recovery into
/// a control or audio stream.
pub const VIDEO_STREAM_ID: u8 = 2;
/// Keep feedback small enough to remain a single media datagram and to bound
/// decoder work even when a peer reports a large gap.
pub const MAX_NACK_FEEDBACK_ENTRIES: usize = 64;
pub const MAX_NACK_FEEDBACK_PAYLOAD: usize = 1024;
const MAX_HISTORY_PACKETS: usize = 4096;
const MAX_GAP: u16 = 512;
const REORDER_GRACE: Duration = Duration::from_millis(5);
const RETRY_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NackFeedbackError {
    Empty,
    TooManyEntries,
    InvalidStream,
    Encode,
    InvalidPayload,
    TrailingBytes,
}

struct BoundedNacks(Vec<(u8, u16)>);

impl<'de> Deserialize<'de> for BoundedNacks {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct NackVisitor;
        impl<'de> Visitor<'de> for NackVisitor {
            type Value = BoundedNacks;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a bounded array of video stream NACK pairs")
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut nacks = Vec::with_capacity(MAX_NACK_FEEDBACK_ENTRIES);
                while let Some((stream_id, packet_seq)) = seq.next_element::<(u8, u16)>()? {
                    if nacks.len() >= MAX_NACK_FEEDBACK_ENTRIES {
                        return Err(de::Error::custom("too many NACK entries"));
                    }
                    if stream_id != VIDEO_STREAM_ID {
                        return Err(de::Error::custom("NACK entry is not for the video stream"));
                    }
                    nacks.push((stream_id, packet_seq));
                }
                if nacks.is_empty() {
                    return Err(de::Error::custom("empty NACK batch"));
                }
                Ok(BoundedNacks(nacks))
            }
        }
        deserializer.deserialize_seq(NackVisitor)
    }
}

/// Encode one bounded, video-only feedback batch for a `MediaPacketType::Feedback`
/// datagram. The media header carries the stream binding; each tuple repeats it
/// so malformed or misrouted payloads cannot select another recovery stream.
pub fn encode_nack_feedback(nacks: &[(u8, u16)]) -> Result<Bytes, NackFeedbackError> {
    if nacks.is_empty() {
        return Err(NackFeedbackError::Empty);
    }
    if nacks.len() > MAX_NACK_FEEDBACK_ENTRIES {
        return Err(NackFeedbackError::TooManyEntries);
    }
    if nacks
        .iter()
        .any(|(stream_id, _)| *stream_id != VIDEO_STREAM_ID)
    {
        return Err(NackFeedbackError::InvalidStream);
    }
    let mut payload = Vec::new();
    ciborium::into_writer(nacks, &mut payload).map_err(|_| NackFeedbackError::Encode)?;
    if payload.len() > MAX_NACK_FEEDBACK_PAYLOAD {
        return Err(NackFeedbackError::TooManyEntries);
    }
    Ok(Bytes::from(payload))
}

/// Decode one bounded feedback body without preallocating from an attacker
/// supplied CBOR array length. Trailing bytes and empty batches are rejected.
pub fn decode_nack_feedback(payload: &[u8]) -> Result<Vec<(u8, u16)>, NackFeedbackError> {
    if payload.is_empty() || payload.len() > MAX_NACK_FEEDBACK_PAYLOAD {
        return Err(NackFeedbackError::InvalidPayload);
    }
    let mut cursor = Cursor::new(payload);
    let BoundedNacks(nacks) =
        ciborium::from_reader(&mut cursor).map_err(|_| NackFeedbackError::InvalidPayload)?;
    if cursor.position() != payload.len() as u64 {
        return Err(NackFeedbackError::TrailingBytes);
    }
    Ok(nacks)
}

#[derive(Debug, Clone)]
pub struct CachedMediaPacket {
    pub fence: Option<MediaSendFence>,
    pub header: MediaPacketHeader,
    pub payload: Bytes,
    pub sent_at: Instant,
}

#[derive(Default)]
pub struct PacketRetransmitCache {
    packets: VecDeque<CachedMediaPacket>,
}

/// Sender-side 150ms / 4096-packet history (legacy name retained).
pub type PacketHistory = PacketRetransmitCache;

impl PacketRetransmitCache {
    pub fn insert(&mut self, header: MediaPacketHeader, payload: Bytes, now: Instant) {
        self.insert_fenced(header, payload, now, None);
    }

    pub fn insert_fenced(
        &mut self,
        header: MediaPacketHeader,
        payload: Bytes,
        now: Instant,
        fence: Option<MediaSendFence>,
    ) {
        self.expire(now);
        if fence.as_ref().is_some_and(|fence| !fence.is_current()) {
            return;
        }
        self.packets.retain(|p| {
            p.header.stream_id != header.stream_id || p.header.packet_seq != header.packet_seq
        });
        if self.packets.len() == MAX_HISTORY_PACKETS {
            self.packets.pop_front();
        }
        self.packets.push_back(CachedMediaPacket {
            fence,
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
        self.packets.retain(|p| {
            now.saturating_duration_since(p.sent_at) < RETRANSMIT_HISTORY
                && p.fence.as_ref().is_none_or(MediaSendFence::is_current)
        });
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
    abandoned: u64,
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
            abandoned: 0,
        }
    }

    /// Track one video's 16-bit sequence window, including wrap/reorder. Stream 1
    /// is always excluded. Use MediaRecoveryChannel to also filter packet types.
    pub fn observe(&mut self, stream_id: u8, seq: u16, now: Instant) {
        self.observe_inner(stream_id, seq, now);
    }

    fn expire(&mut self, now: Instant) {
        for stream in self.streams.values_mut() {
            let before = stream.missing.len();
            stream.missing.retain(|_, missing| {
                now.saturating_duration_since(missing.since) < RETRANSMIT_HISTORY
            });
            self.abandoned += (before - stream.missing.len()) as u64;
        }
    }

    fn observe_inner(&mut self, stream_id: u8, seq: u16, now: Instant) -> bool {
        if stream_id == VOICE_STREAM_ID {
            return false;
        }
        self.expire(now);
        let Some(stream) = self.streams.get_mut(&stream_id) else {
            self.streams.insert(
                stream_id,
                ReceiveStream {
                    newest: seq,
                    missing: BTreeMap::new(),
                },
            );
            return false;
        };
        // Only a previously NACKed, still-live gap counts as recovery. Duplicates
        // and ordinary reordering before the first NACK never inflate telemetry.
        let recovered = stream
            .missing
            .remove(&seq)
            .is_some_and(|missing| missing.retries > 0);
        let advance = seq.wrapping_sub(stream.newest);
        if advance == 0 || advance >= 32768 {
            return recovered;
        }
        if advance > MAX_GAP {
            self.abandoned += stream.missing.len() as u64;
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
        let before = stream.missing.len();
        stream
            .missing
            .retain(|seq, _| stream.newest.wrapping_sub(*seq) <= MAX_GAP);
        self.abandoned += (before - stream.missing.len()) as u64;
        recovered
    }

    /// Deduplicated per-stream lists, with reorder grace, retry spacing, configured
    /// RTT ceiling and retry budget. Don't request a repair that cannot arrive
    /// within the receiver's remaining recovery window.
    pub fn nacks_due(&mut self, now: Instant, rtt: Duration) -> Vec<(u8, u16)> {
        self.expire(now);
        let due = self.nacks_due_preview(now, rtt);
        self.commit_nacks(&due, now);
        due
    }

    fn nacks_due_preview(&mut self, now: Instant, rtt: Duration) -> Vec<(u8, u16)> {
        self.expire(now);
        let mut due = Vec::new();
        if rtt > Duration::from_millis(u64::from(self.max_rtt_ms)) {
            return due;
        }
        for (&id, stream) in &mut self.streams {
            for (&seq, missing) in &mut stream.missing {
                let age = now.saturating_duration_since(missing.since);
                if missing.retries >= self.max_retries
                    || age < REORDER_GRACE
                    || age.saturating_add(rtt) >= RETRANSMIT_HISTORY
                    || missing
                        .last_nack
                        .is_some_and(|last| now.saturating_duration_since(last) < RETRY_INTERVAL)
                {
                    continue;
                }
                due.push((id, seq));
            }
        }
        due
    }

    fn commit_nacks(&mut self, nacks: &[(u8, u16)], now: Instant) -> usize {
        self.expire(now);
        let mut committed = 0;
        for &(stream_id, packet_seq) in nacks {
            let Some(stream) = self.streams.get_mut(&stream_id) else {
                continue;
            };
            let Some(missing) = stream.missing.get_mut(&packet_seq) else {
                continue;
            };
            if missing.retries >= self.max_retries
                || missing
                    .last_nack
                    .is_some_and(|last| now.saturating_duration_since(last) < RETRY_INTERVAL)
            {
                continue;
            }
            missing.retries += 1;
            missing.last_nack = Some(now);
            committed += 1;
        }
        committed
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryTelemetry {
    /// Number of sequence requests emitted, including bounded retries (not lists).
    pub nacks_sent: u64,
    /// Retransmissions actually accepted by the caller's send path, not lookups.
    pub retransmits_sent: u64,
    /// Previously NACKed gaps repaired before expiry, counted once per sequence.
    /// A late original is indistinguishable from a retransmission on this wire.
    pub retransmits_recovered: u64,
    /// Missing sequences abandoned by the receiver, plus unavailable NACK requests
    /// or retransmissions discarded by the sender. Normal cache eviction isn't loss.
    pub expired_drops: u64,
}

/// Composable per-peer recovery. Only video is cached/tracked; voice uses its own
/// playout/RED path, never NACK. Time is injected so deadlines are deterministic.
pub struct MediaRecoveryChannel {
    history: PacketHistory,
    nacks: NackTracker,
    telemetry: RecoveryTelemetry,
}

impl Default for MediaRecoveryChannel {
    fn default() -> Self {
        Self::new(&TransportConfig::default())
    }
}

impl MediaRecoveryChannel {
    pub fn new(config: &TransportConfig) -> Self {
        Self {
            history: PacketHistory::default(),
            nacks: NackTracker::new(config),
            telemetry: RecoveryTelemetry::default(),
        }
    }

    fn is_video(header: &MediaPacketHeader) -> bool {
        header.packet_type == MediaPacketType::Video && header.stream_id == VIDEO_STREAM_ID
    }

    /// Call only after the original packet is transmitted. Repeated sends of the
    /// same sequence do NOT extend the original 150ms retransmission deadline.
    pub fn record_sent(&mut self, header: MediaPacketHeader, payload: Bytes, now: Instant) {
        self.record_sent_fenced(header, payload, now, None);
    }

    pub fn record_sent_fenced(
        &mut self,
        header: MediaPacketHeader,
        payload: Bytes,
        now: Instant,
        fence: Option<MediaSendFence>,
    ) {
        if Self::is_video(&header)
            && self
                .history
                .get(header.stream_id, header.packet_seq, now)
                .is_none()
        {
            self.history.insert_fenced(header, payload, now, fence);
        }
    }

    /// True only when this arrival repairs an outstanding NACKed video gap.
    pub fn observe(&mut self, header: &MediaPacketHeader, now: Instant) -> bool {
        if !Self::is_video(header) {
            return false;
        }
        let recovered = self
            .nacks
            .observe_inner(header.stream_id, header.packet_seq, now);
        self.telemetry.retransmits_recovered += u64::from(recovered);
        recovered
    }

    pub fn nacks_due(&mut self, now: Instant, rtt: Duration) -> Vec<(u8, u16)> {
        let due = self.nacks.nacks_due(now, rtt);
        self.telemetry.nacks_sent += due.len() as u64;
        due
    }

    /// Preview due requests without consuming retry budget. The caller must
    /// invoke `commit_nacks` only after the feedback is admitted to transport.
    pub fn nacks_due_preview(&mut self, now: Instant, rtt: Duration) -> Vec<(u8, u16)> {
        self.nacks.nacks_due_preview(now, rtt)
    }

    /// Commit requests after successful feedback queue admission.
    pub fn commit_nacks(&mut self, nacks: &[(u8, u16)], now: Instant) -> usize {
        let committed = self.nacks.commit_nacks(nacks, now);
        self.telemetry.nacks_sent += committed as u64;
        committed
    }

    /// Selectively retrieve unique video requests; unknown/expired entries are
    /// ignored safely. Selection doesn't count as sending or refresh history.
    pub fn select_retransmissions(
        &mut self,
        nacks: &[(u8, u16)],
        now: Instant,
    ) -> Vec<CachedMediaPacket> {
        let mut seen = BTreeSet::new();
        let mut packets = Vec::new();
        for &(stream, seq) in nacks {
            if stream != VIDEO_STREAM_ID || !seen.insert((stream, seq)) {
                continue;
            }
            if let Some(packet) = self.history.get(stream, seq, now) {
                packets.push(packet);
            } else {
                self.record_expired_drop();
            }
        }
        packets
    }

    /// Call after the selected retransmission is accepted by the transport. The
    /// caller must still enforce packet.sent_at + RETRANSMIT_HISTORY when queued.
    pub fn record_retransmit_sent(&mut self) {
        self.telemetry.retransmits_sent += 1;
    }

    pub fn record_expired_drop(&mut self) {
        self.telemetry.expired_drops += 1;
    }

    pub fn telemetry(&self) -> RecoveryTelemetry {
        RecoveryTelemetry {
            expired_drops: self.telemetry.expired_drops + self.nacks.abandoned,
            ..self.telemetry
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanvox_proto::{media::MEDIA_PROTO_VERSION, MediaFlags};

    fn video(stream_id: u8, packet_seq: u16) -> MediaPacketHeader {
        MediaPacketHeader {
            version: MEDIA_PROTO_VERSION,
            packet_type: MediaPacketType::Video,
            flags: MediaFlags::new(MediaFlags::END_OF_FRAME),
            stream_id,
            packet_seq,
            frame_id: 9,
            timestamp: 90_000,
            frag_index: 0,
            frag_count: 1,
            payload_len: 4,
        }
    }

    #[test]
    fn repair_history_preserves_exact_child_and_never_recovers_retired_payload() {
        let root = crate::MediaSendAuthority::new();
        let old = root.child().unwrap();
        let next = root.child().unwrap();
        let now = Instant::now();
        let mut recovery = MediaRecoveryChannel::default();
        recovery.record_sent_fenced(
            video(2, 1),
            Bytes::from_static(b"old!"),
            now,
            Some(old.fence()),
        );
        recovery.record_sent_fenced(
            video(2, 2),
            Bytes::from_static(b"new!"),
            now,
            Some(next.fence()),
        );
        let selected = recovery.select_retransmissions(&[(2, 1)], now);
        assert_eq!(selected.len(), 1);
        assert!(selected[0]
            .fence
            .as_ref()
            .unwrap()
            .same_authority(&old.fence()));
        old.revoke();
        assert!(
            !selected[0].fence.as_ref().unwrap().is_current(),
            "already-selected repair retains the old authority"
        );
        let repairs = recovery.select_retransmissions(&[(2, 1), (2, 2)], now);
        assert_eq!(repairs.len(), 1);
        assert_eq!(repairs[0].payload, Bytes::from_static(b"new!"));
        root.revoke();
        assert!(recovery.select_retransmissions(&[(2, 2)], now).is_empty());
        recovery.record_sent_fenced(
            video(2, 3),
            Bytes::from_static(b"late"),
            now,
            Some(next.fence()),
        );
        assert!(recovery.select_retransmissions(&[(2, 3)], now).is_empty());
    }

    #[test]
    fn history_is_stream_specific_bounded_and_expires_at_150ms() {
        let now = Instant::now();
        let mut cache = PacketHistory::default();
        let mut header = video(2, 65535);
        cache.insert(header, Bytes::from_static(b"data"), now);
        assert!(cache.get(3, 65535, now).is_none());
        assert!(cache
            .get(2, 65535, now + Duration::from_millis(149))
            .is_some());
        assert!(cache.get(2, 65535, now + RETRANSMIT_HISTORY).is_none());
        for seq in 0..5000 {
            header.packet_seq = seq;
            cache.insert(header, Bytes::new(), now);
        }
        assert_eq!(cache.len(), MAX_HISTORY_PACKETS);
        assert!(cache.get(2, 0, now).is_none());
        assert!(cache.get(2, 4999, now).is_some());
    }

    #[test]
    fn gaps_wrap_reorder_duplicates_rtt_and_retry_budget() {
        let now = Instant::now();
        let mut tracker = NackTracker::default();
        tracker.observe(2, 65534, now);
        tracker.observe(2, 1, now);
        tracker.observe(3, 10, now);
        tracker.observe(3, 12, now);
        tracker.observe(2, 65535, now);
        tracker.observe(2, 1, now);
        assert!(tracker.nacks_due(now, Duration::ZERO).is_empty());
        let t = now + REORDER_GRACE;
        assert!(tracker.nacks_due(t, Duration::from_millis(61)).is_empty());
        assert_eq!(
            tracker.nacks_due(t, Duration::from_millis(20)),
            vec![(2, 0), (3, 11)]
        );
        assert!(tracker.nacks_due(t, Duration::ZERO).is_empty());
        assert_eq!(
            tracker.nacks_due(t + RETRY_INTERVAL, Duration::ZERO),
            vec![(2, 0), (3, 11)]
        );
        assert!(tracker
            .nacks_due(t + RETRY_INTERVAL * 2, Duration::ZERO)
            .is_empty());
        tracker.observe(2, 0, t);
        tracker.observe(2, 3, t);
        assert_eq!(
            tracker.nacks_due(t + REORDER_GRACE, Duration::ZERO),
            vec![(2, 2)]
        );
        assert!(tracker
            .nacks_due(now + RETRANSMIT_HISTORY, Duration::ZERO)
            .iter()
            .all(|(id, _)| *id == 2));
    }

    #[test]
    fn large_discontinuities_do_not_generate_nack_storms() {
        let now = Instant::now();
        let mut tracker = NackTracker::default();
        tracker.observe(2, 0, now);
        tracker.observe(2, 10000, now);
        assert!(tracker
            .nacks_due(now + REORDER_GRACE, Duration::ZERO)
            .is_empty());
        for seq in 0..10000 {
            tracker.observe(3, seq * 2, now);
        }
        assert!(
            tracker.nacks_due(now + REORDER_GRACE, Duration::ZERO).len() <= usize::from(MAX_GAP)
        );
    }

    #[test]
    fn channel_recovers_video_selectively_without_extending_original_deadline() {
        let now = Instant::now();
        let mut sender = MediaRecoveryChannel::default();
        let mut receiver = MediaRecoveryChannel::default();
        for seq in 0..4 {
            sender.record_sent(video(2, seq), Bytes::from_static(b"data"), now);
        }
        receiver.observe(&video(2, 0), now);
        receiver.observe(&video(2, 3), now);
        assert!(!receiver.observe(&video(2, 1), now)); // Ordinary reorder, no NACK yet.
        let t = now + REORDER_GRACE;
        let nacks = receiver.nacks_due(t, Duration::from_millis(10));
        assert_eq!(nacks, vec![(2, 2)]);
        assert!(receiver.nacks_due(t, Duration::ZERO).is_empty());
        let selected = sender.select_retransmissions(&[(2, 2), (2, 2), (3, 2), (2, 99)], t);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].header, video(2, 2));
        assert_eq!(selected[0].payload.as_ref(), b"data");
        assert_eq!(selected[0].sent_at, now);
        assert_eq!(sender.telemetry().retransmits_sent, 0);
        sender.record_retransmit_sent();
        sender.record_sent(selected[0].header, selected[0].payload.clone(), t);
        assert!(receiver.observe(&selected[0].header, t));
        assert!(!receiver.observe(&selected[0].header, t));
        assert!(receiver
            .nacks_due(t + RETRY_INTERVAL, Duration::ZERO)
            .is_empty());
        assert!(sender
            .select_retransmissions(&[(2, 2)], now + RETRANSMIT_HISTORY)
            .is_empty());
        assert_eq!(
            sender.telemetry(),
            RecoveryTelemetry {
                retransmits_sent: 1,
                expired_drops: 2,
                ..Default::default()
            }
        );
        assert_eq!(
            receiver.telemetry(),
            RecoveryTelemetry {
                nacks_sent: 1,
                retransmits_recovered: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn preview_does_not_consume_retry_until_commit() {
        let now = Instant::now();
        let mut channel = MediaRecoveryChannel::default();
        channel.observe(&video(VIDEO_STREAM_ID, 0), now);
        channel.observe(&video(VIDEO_STREAM_ID, 2), now);
        let due_at = now + REORDER_GRACE;
        let due = channel.nacks_due_preview(due_at, Duration::ZERO);
        assert_eq!(due, vec![(VIDEO_STREAM_ID, 1)]);
        assert_eq!(channel.nacks_due_preview(due_at, Duration::ZERO), due);
        assert_eq!(channel.commit_nacks(&due, due_at), 1);
        assert!(channel
            .nacks_due_preview(due_at + RETRY_INTERVAL / 2, Duration::ZERO)
            .is_empty());
        assert_eq!(channel.telemetry().nacks_sent, 1);
    }

    #[test]
    fn voice_reserved_stream_and_non_video_never_generate_nacks_or_retransmissions() {
        let now = Instant::now();
        let mut channel = MediaRecoveryChannel::default();
        for kind in [
            MediaPacketType::Voice,
            MediaPacketType::GameAudio,
            MediaPacketType::Feedback,
            MediaPacketType::Fec,
        ] {
            for seq in [0, 3] {
                let mut header = video(3, seq);
                header.packet_type = kind;
                channel.record_sent(header, Bytes::from_static(b"data"), now);
                channel.observe(&header, now);
            }
        }
        for seq in [0, 3] {
            let header = video(VOICE_STREAM_ID, seq);
            channel.observe(&header, now);
            channel.record_sent(header, Bytes::from_static(b"data"), now);
        }
        assert!(channel
            .nacks_due(now + REORDER_GRACE, Duration::ZERO)
            .is_empty());
        assert!(channel
            .select_retransmissions(&[(VOICE_STREAM_ID, 0), (3, 0)], now)
            .is_empty());
        assert!(channel.history.is_empty());
        assert_eq!(channel.telemetry().nacks_sent, 0);
        let mut tracker = NackTracker::default();
        tracker.observe(VOICE_STREAM_ID, 0, now);
        tracker.observe(VOICE_STREAM_ID, 3, now);
        assert!(tracker
            .nacks_due(now + REORDER_GRACE, Duration::ZERO)
            .is_empty());
    }

    #[test]
    fn expired_gaps_are_counted_once_and_late_packets_cannot_inflate_recovery() {
        let now = Instant::now();
        let mut channel = MediaRecoveryChannel::default();
        channel.observe(&video(2, 65534), now);
        channel.observe(&video(2, 0), now);
        assert_eq!(
            channel.nacks_due(now + REORDER_GRACE, Duration::ZERO),
            vec![(2, 65535)]
        );
        assert!(channel
            .nacks_due(now + RETRANSMIT_HISTORY, Duration::ZERO)
            .is_empty());
        assert!(!channel.observe(&video(2, 65535), now + RETRANSMIT_HISTORY));
        assert_eq!(channel.telemetry().expired_drops, 1);
        assert_eq!(channel.telemetry().retransmits_recovered, 0);
        channel.nacks_due(now + RETRANSMIT_HISTORY * 2, Duration::ZERO);
        assert_eq!(channel.telemetry().expired_drops, 1);
        let config = TransportConfig {
            max_nack_retries: 0,
            ..Default::default()
        };
        let mut disabled = MediaRecoveryChannel::new(&config);
        disabled.observe(&video(2, 0), now);
        disabled.observe(&video(2, 2), now);
        assert!(disabled
            .nacks_due(now + REORDER_GRACE, Duration::ZERO)
            .is_empty());
    }

    #[test]
    fn nack_feedback_is_bounded_video_only_and_roundtrips() {
        let nacks = vec![(VIDEO_STREAM_ID, 7), (VIDEO_STREAM_ID, 9)];
        let encoded = encode_nack_feedback(&nacks).unwrap();
        assert!(encoded.len() <= MAX_NACK_FEEDBACK_PAYLOAD);
        assert_eq!(decode_nack_feedback(&encoded).unwrap(), nacks);

        assert_eq!(encode_nack_feedback(&[]), Err(NackFeedbackError::Empty));
        assert_eq!(
            encode_nack_feedback(&[(VOICE_STREAM_ID, 7)]),
            Err(NackFeedbackError::InvalidStream)
        );
        let too_many = vec![(VIDEO_STREAM_ID, 1); MAX_NACK_FEEDBACK_ENTRIES + 1];
        assert_eq!(
            encode_nack_feedback(&too_many),
            Err(NackFeedbackError::TooManyEntries)
        );

        let mut trailing = encoded.to_vec();
        trailing.push(0);
        assert_eq!(
            decode_nack_feedback(&trailing),
            Err(NackFeedbackError::TrailingBytes)
        );
        let mut foreign = Vec::new();
        ciborium::into_writer(&vec![(VOICE_STREAM_ID, 7u16)], &mut foreign).unwrap();
        assert_eq!(
            decode_nack_feedback(&foreign),
            Err(NackFeedbackError::InvalidPayload)
        );
    }

    #[test]
    fn nack_feedback_decoder_does_not_trust_declared_array_length() {
        // A huge CBOR array with no entries must fail without reserving the
        // attacker-declared count or scanning beyond the bounded datagram.
        let mut payload = vec![0x9b]; // array(64-bit length)
        payload.extend_from_slice(&1_000_000_000u64.to_be_bytes());
        assert_eq!(
            decode_nack_feedback(&payload),
            Err(NackFeedbackError::InvalidPayload)
        );
    }
}
