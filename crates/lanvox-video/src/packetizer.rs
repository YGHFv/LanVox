//! MTU-bounded video fragmentation and per-stream, bounded reassembly.
//!
//! The media header does not carry a codec: negotiate it in stream metadata and
//! construct one depacketizer per (peer, stream, codec). Recreate it when the codec
//! changes. Authentication/decryption belongs to the transport, before reassembly.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use lanvox_proto::{
    media::MEDIA_PROTO_VERSION, MediaFlags, MediaPacketHeader, MediaPacketType, MEDIA_HEADER_LEN,
    SAFE_MEDIA_MTU,
};

use crate::{VideoCodec, VideoError};

pub const DEFAULT_VIDEO_MAX_PAYLOAD_BYTES: usize = 1160;
pub const MAX_IN_FLIGHT_VIDEO_FRAMES: usize = 16;
const MAX_PAYLOAD_BYTES: usize = SAFE_MEDIA_MTU - MEDIA_HEADER_LEN;
const MAX_FRAGMENTS: usize = u8::MAX as usize;
const COMPLETED_FRAME_HISTORY: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedVideoFrame {
    pub frame_id: u32,
    /// Video clock timestamp (90 kHz), passed through without modification.
    pub timestamp: u32,
    pub codec: VideoCodec,
    pub keyframe: bool,
    pub payload: Vec<u8>,
}

/// Header and payload kept separate for the existing media transport API.
/// `header.encode()` followed by `payload` is the media datagram wire format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoPacket {
    pub header: MediaPacketHeader,
    pub payload: Vec<u8>,
}

#[derive(Debug)]
pub struct VideoPacketizer {
    stream_id: u8,
    max_payload_bytes: usize,
    next_packet_seq: u16,
}

impl Default for VideoPacketizer {
    fn default() -> Self {
        Self::new(0)
    }
}

impl VideoPacketizer {
    pub fn new(stream_id: u8) -> Self {
        Self {
            stream_id,
            max_payload_bytes: DEFAULT_VIDEO_MAX_PAYLOAD_BYTES,
            next_packet_seq: 0,
        }
    }

    /// The payload limit excludes the fixed media header and must still fit in
    /// `SAFE_MEDIA_MTU` with that header. Encryption overhead must be budgeted by
    /// the caller by choosing a correspondingly smaller payload limit.
    pub fn with_max_payload_bytes(
        stream_id: u8,
        max_payload_bytes: usize,
    ) -> Result<Self, VideoError> {
        validate_payload_limit(max_payload_bytes)?;
        Ok(Self {
            max_payload_bytes,
            ..Self::new(stream_id)
        })
    }

    pub fn max_payload_bytes(&self) -> usize {
        self.max_payload_bytes
    }

    pub fn set_max_payload_bytes(&mut self, limit: usize) -> Result<(), VideoError> {
        validate_payload_limit(limit)?;
        self.max_payload_bytes = limit;
        Ok(())
    }

    /// `frame.codec` must match the codec negotiated for this stream; it is not
    /// encoded into the media header. Failed calls do not consume sequence IDs.
    pub fn packetize(&mut self, frame: &EncodedVideoFrame) -> Result<Vec<VideoPacket>, VideoError> {
        if frame.payload.is_empty() {
            return Err(VideoError::EmptyFrame);
        }
        let fragment_count = frame.payload.len().div_ceil(self.max_payload_bytes);
        if fragment_count > MAX_FRAGMENTS {
            return Err(VideoError::TooManyFragments {
                fragments: fragment_count,
            });
        }

        let mut packets = Vec::with_capacity(fragment_count);
        for (index, payload) in frame.payload.chunks(self.max_payload_bytes).enumerate() {
            let mut flags = if frame.keyframe {
                MediaFlags::KEY_FRAME
            } else {
                0
            };
            if index + 1 == fragment_count {
                flags |= MediaFlags::END_OF_FRAME;
            }
            packets.push(VideoPacket {
                header: MediaPacketHeader {
                    version: MEDIA_PROTO_VERSION,
                    packet_type: MediaPacketType::Video,
                    flags: MediaFlags::new(flags),
                    stream_id: self.stream_id,
                    packet_seq: self.next_packet_seq,
                    frame_id: frame.frame_id,
                    timestamp: frame.timestamp,
                    frag_index: index as u8,
                    frag_count: fragment_count as u8,
                    payload_len: payload.len() as u16,
                },
                payload: payload.to_vec(),
            });
            self.next_packet_seq = self.next_packet_seq.wrapping_add(1);
        }
        Ok(packets)
    }
}

#[derive(Debug, Clone)]
pub struct VideoDepacketizerConfig {
    /// Hard-capped at `MAX_IN_FLIGHT_VIDEO_FRAMES`, even for custom settings.
    pub max_in_flight_frames: usize,
    pub max_payload_bytes: usize,
    /// Maximum age measured from the first fragment, not the last duplicate.
    pub frame_timeout: Duration,
}

impl Default for VideoDepacketizerConfig {
    fn default() -> Self {
        Self {
            max_in_flight_frames: MAX_IN_FLIGHT_VIDEO_FRAMES,
            max_payload_bytes: DEFAULT_VIDEO_MAX_PAYLOAD_BYTES,
            frame_timeout: Duration::from_millis(500),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FrameMetadata {
    frame_id: u32,
    timestamp: u32,
    frag_count: u8,
    // END_OF_FRAME varies per fragment; all other flags must agree.
    flags: u8,
}

impl From<MediaPacketHeader> for FrameMetadata {
    fn from(header: MediaPacketHeader) -> Self {
        Self {
            frame_id: header.frame_id,
            timestamp: header.timestamp,
            frag_count: header.frag_count,
            flags: header.flags.bits() & !MediaFlags::END_OF_FRAME,
        }
    }
}

#[derive(Debug)]
struct PartialFrame {
    metadata: FrameMetadata,
    first_received: Instant,
    fragments: Vec<Option<Vec<u8>>>,
    received: usize,
    total_bytes: usize,
}

/// At most 16 * 255 * (SAFE_MEDIA_MTU - MEDIA_HEADER_LEN) payload bytes can be
/// retained, plus bounded fragment bookkeeping and completed-frame history.
#[derive(Debug)]
pub struct VideoDepacketizer {
    stream_id: u8,
    codec: VideoCodec,
    config: VideoDepacketizerConfig,
    // Ordered by first arrival, so capacity eviction is independent of frame-ID
    // wraparound, timestamp wraparound, and duplicate delivery.
    in_flight: Vec<PartialFrame>,
    completed: VecDeque<(FrameMetadata, Instant)>,
    dropped_frames: u64,
}

impl VideoDepacketizer {
    pub fn new(stream_id: u8, codec: VideoCodec) -> Self {
        Self {
            stream_id,
            codec,
            config: VideoDepacketizerConfig::default(),
            in_flight: Vec::new(),
            completed: VecDeque::new(),
            dropped_frames: 0,
        }
    }

    pub fn with_config(
        stream_id: u8,
        codec: VideoCodec,
        config: VideoDepacketizerConfig,
    ) -> Result<Self, VideoError> {
        validate_payload_limit(config.max_payload_bytes)?;
        if !(1..=MAX_IN_FLIGHT_VIDEO_FRAMES).contains(&config.max_in_flight_frames) {
            return Err(VideoError::InvalidConfig(
                "in-flight frame limit must be between 1 and 16",
            ));
        }
        if config.frame_timeout.is_zero() {
            return Err(VideoError::InvalidConfig("frame timeout must be nonzero"));
        }
        Ok(Self {
            config,
            ..Self::new(stream_id, codec)
        })
    }

    pub fn in_flight_frame_count(&self) -> usize {
        self.in_flight.len()
    }

    /// Incomplete frames lost to capacity or timeout, not rejected datagrams or
    /// duplicates. Enables session telemetry without guessing from packet counts.
    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }

    pub fn push(
        &mut self,
        header: MediaPacketHeader,
        payload: &[u8],
    ) -> Result<Option<EncodedVideoFrame>, VideoError> {
        self.push_at(header, payload, Instant::now())
    }

    /// Deterministic-clock variant; `now` should come from a monotonic clock.
    /// Exact duplicates are ignored, including recently completed frames.
    /// Conflicting duplicates or inconsistent frame metadata are rejected without
    /// replacing fragments that have already been accepted.
    pub fn push_at(
        &mut self,
        header: MediaPacketHeader,
        payload: &[u8],
        now: Instant,
    ) -> Result<Option<EncodedVideoFrame>, VideoError> {
        self.evict_stale(now);
        self.validate_packet(header, payload)?;
        let metadata = FrameMetadata::from(header);
        if let Some((previous, _)) = self
            .completed
            .iter()
            .find(|(previous, _)| previous.frame_id == header.frame_id)
        {
            if *previous != metadata {
                return Err(VideoError::InvalidPacket(
                    "completed frame metadata changed",
                ));
            }
            return Ok(None);
        }

        let index = match self
            .in_flight
            .iter()
            .position(|frame| frame.metadata.frame_id == header.frame_id)
        {
            Some(index) => {
                if self.in_flight[index].metadata != metadata {
                    return Err(VideoError::InvalidPacket("frame metadata changed"));
                }
                index
            }
            None => {
                if self.in_flight.len() == self.config.max_in_flight_frames {
                    self.in_flight.remove(0);
                    self.dropped_frames = self.dropped_frames.saturating_add(1);
                }
                self.in_flight.push(PartialFrame {
                    metadata,
                    first_received: now,
                    fragments: vec![None; usize::from(header.frag_count)],
                    received: 0,
                    total_bytes: 0,
                });
                self.in_flight.len() - 1
            }
        };

        let frame = &mut self.in_flight[index];
        let slot = &mut frame.fragments[usize::from(header.frag_index)];
        if let Some(previous) = slot {
            if previous != payload {
                return Err(VideoError::InvalidPacket(
                    "duplicate fragment payload changed",
                ));
            }
            return Ok(None);
        }
        *slot = Some(payload.to_vec());
        frame.received += 1;
        frame.total_bytes += payload.len();
        if frame.received != frame.fragments.len() {
            return Ok(None);
        }

        let frame = self.in_flight.remove(index);
        let mut payload = Vec::with_capacity(frame.total_bytes);
        for fragment in frame.fragments.into_iter().flatten() {
            payload.extend_from_slice(&fragment);
        }
        if self.completed.len() == COMPLETED_FRAME_HISTORY {
            self.completed.pop_front();
        }
        self.completed.push_back((metadata, now));
        Ok(Some(EncodedVideoFrame {
            frame_id: metadata.frame_id,
            timestamp: metadata.timestamp,
            codec: self.codec,
            keyframe: metadata.flags & MediaFlags::KEY_FRAME != 0,
            payload,
        }))
    }

    /// Call during idle periods to release expired frames even when no packets
    /// arrive. Ingestion also expires them automatically. Returns the number of
    /// incomplete frames removed; completed-frame history expires separately.
    pub fn evict_stale(&mut self, now: Instant) -> usize {
        let previous_len = self.in_flight.len();
        let timeout = self.config.frame_timeout;
        self.in_flight
            .retain(|frame| now.saturating_duration_since(frame.first_received) < timeout);
        self.completed
            .retain(|(_, completed_at)| now.saturating_duration_since(*completed_at) < timeout);
        let dropped = previous_len - self.in_flight.len();
        self.dropped_frames = self.dropped_frames.saturating_add(dropped as u64);
        dropped
    }

    /// A decoded frame supersedes incomplete assemblies at or behind its ID.
    /// Count their losses, but let the decoder owner decide whether recovery is
    /// still needed (a newly decoded keyframe has already repaired the reference).
    pub(crate) fn discard_through(&mut self, frame_id: u32) {
        let previous_len = self.in_flight.len();
        self.in_flight.retain(|frame| {
            let distance = frame.metadata.frame_id.wrapping_sub(frame_id);
            distance != 0 && distance < (1_u32 << 31)
        });
        self.dropped_frames = self
            .dropped_frames
            .saturating_add((previous_len - self.in_flight.len()) as u64);
    }

    pub(crate) fn validate_packet(
        &self,
        header: MediaPacketHeader,
        payload: &[u8],
    ) -> Result<(), VideoError> {
        let reason = if header.version != MEDIA_PROTO_VERSION {
            Some("unsupported media version")
        } else if header.packet_type != MediaPacketType::Video {
            Some("packet is not video")
        } else if header.stream_id != self.stream_id {
            Some("packet belongs to another stream")
        } else if header.frag_count == 0 || header.frag_index >= header.frag_count {
            Some("invalid fragment index/count")
        } else if payload.is_empty() {
            Some("fragment payload is empty")
        } else if payload.len() > self.config.max_payload_bytes {
            Some("fragment payload exceeds configured limit")
        } else if payload.len() != usize::from(header.payload_len) {
            Some("fragment payload length disagrees with header")
        } else if header.flags.is_end_of_frame() && header.frag_index + 1 != header.frag_count {
            Some("end-of-frame flag on a non-final fragment")
        } else {
            None
        };
        match reason {
            Some(reason) => Err(VideoError::InvalidPacket(reason)),
            None => Ok(()),
        }
    }
}

fn validate_payload_limit(max_payload_bytes: usize) -> Result<(), VideoError> {
    if max_payload_bytes == 0 || max_payload_bytes > MAX_PAYLOAD_BYTES {
        return Err(VideoError::InvalidConfig(
            "payload limit must be nonzero and fit SAFE_MEDIA_MTU minus the media header",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(frame_id: u32, size: usize) -> EncodedVideoFrame {
        EncodedVideoFrame {
            frame_id,
            timestamp: 90_000_u32.wrapping_mul(frame_id),
            codec: VideoCodec::H264,
            keyframe: false,
            payload: (0..size).map(|index| (index % 251) as u8).collect(),
        }
    }

    #[test]
    fn small_frames_roundtrip_for_every_negotiated_codec() {
        for codec in [VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264] {
            let mut input = frame(7, 17);
            input.codec = codec;
            let packet = VideoPacketizer::new(3).packetize(&input).unwrap().remove(0);
            assert_eq!(packet.header.frag_count, 1);
            assert_eq!(packet.header.payload_len, 17);
            assert!(packet.header.flags.is_end_of_frame());
            let header = MediaPacketHeader::decode(&packet.header.encode()).unwrap();
            assert_eq!(header, packet.header);
            let mut receiver = VideoDepacketizer::new(3, codec);
            assert_eq!(receiver.push(header, &packet.payload).unwrap(), Some(input));
            assert_eq!(receiver.in_flight_frame_count(), 0);
        }
    }

    #[test]
    fn fragmented_keyframe_handles_reordering_and_duplicates() {
        let mut input = frame(u32::MAX, DEFAULT_VIDEO_MAX_PAYLOAD_BYTES * 3 + 17);
        input.keyframe = true;
        let packets = VideoPacketizer::new(7).packetize(&input).unwrap();
        assert_eq!(packets.len(), 4);
        for (index, packet) in packets.iter().enumerate() {
            let header = packet.header;
            assert_eq!(header.version, MEDIA_PROTO_VERSION);
            assert_eq!(header.packet_type, MediaPacketType::Video);
            assert_eq!(header.stream_id, 7);
            assert_eq!(header.frame_id, input.frame_id);
            assert_eq!(header.timestamp, input.timestamp);
            assert_eq!(header.frag_index, index as u8);
            assert_eq!(header.frag_count, 4);
            assert_eq!(header.packet_seq, index as u16);
            assert_eq!(usize::from(header.payload_len), packet.payload.len());
            assert!(header.flags.is_key_frame());
            assert_eq!(header.flags.is_end_of_frame(), index == 3);
            assert!(MEDIA_HEADER_LEN + packet.payload.len() <= SAFE_MEDIA_MTU);
        }

        let now = Instant::now();
        let mut receiver = VideoDepacketizer::new(7, input.codec);
        for index in [2, 0, 2, 3] {
            let packet = &packets[index];
            assert_eq!(
                receiver
                    .push_at(packet.header, &packet.payload, now)
                    .unwrap(),
                None
            );
        }
        assert_eq!(
            receiver
                .push_at(packets[1].header, &packets[1].payload, now)
                .unwrap(),
            Some(input)
        );
        for packet in &packets {
            assert_eq!(
                receiver
                    .push_at(packet.header, &packet.payload, now)
                    .unwrap(),
                None
            );
        }
        assert_eq!(receiver.in_flight_frame_count(), 0);
    }

    #[test]
    fn empty_oversized_and_invalid_limits_are_rejected_without_consuming_sequences() {
        let mut sender = VideoPacketizer::with_max_payload_bytes(0, 1).unwrap();
        assert_eq!(sender.packetize(&frame(0, 0)), Err(VideoError::EmptyFrame));
        assert_eq!(
            sender.packetize(&frame(0, 256)),
            Err(VideoError::TooManyFragments { fragments: 256 })
        );
        let packets = sender.packetize(&frame(0, 255)).unwrap();
        assert_eq!(packets.len(), 255);
        assert_eq!(packets[0].header.packet_seq, 0);
        assert_eq!(packets[254].header.frag_index, 254);
        assert_eq!(packets[254].header.frag_count, 255);
        let mut receiver = VideoDepacketizer::new(0, VideoCodec::H264);
        let mut output = None;
        for packet in packets.iter().rev() {
            output = receiver.push(packet.header, &packet.payload).unwrap();
        }
        assert_eq!(output, Some(frame(0, 255)));
        assert!(VideoPacketizer::with_max_payload_bytes(0, 0).is_err());
        assert!(VideoPacketizer::with_max_payload_bytes(0, MAX_PAYLOAD_BYTES + 1).is_err());
        let max_packet = VideoPacketizer::with_max_payload_bytes(0, MAX_PAYLOAD_BYTES)
            .unwrap()
            .packetize(&frame(0, MAX_PAYLOAD_BYTES))
            .unwrap()
            .remove(0);
        assert_eq!(max_packet.payload.len() + MEDIA_HEADER_LEN, SAFE_MEDIA_MTU);
    }

    #[test]
    fn sequence_ids_wrap_across_packets_and_frames() {
        let mut sender = VideoPacketizer::with_max_payload_bytes(0, 2).unwrap();
        sender.next_packet_seq = u16::MAX;
        let packets = sender.packetize(&frame(1, 3)).unwrap();
        assert_eq!(packets[0].header.packet_seq, u16::MAX);
        assert_eq!(packets[1].header.packet_seq, 0);
        let next = sender.packetize(&frame(2, 1)).unwrap();
        assert_eq!(next[0].header.packet_seq, 1);
    }

    #[test]
    fn malformed_packets_are_rejected_before_allocating_frames() {
        let packet = VideoPacketizer::new(0)
            .packetize(&frame(1, 4))
            .unwrap()
            .remove(0);
        let mut bad_headers = Vec::new();
        let mut bad = packet.header;
        bad.version = 0;
        bad_headers.push(bad);
        for packet_type in [
            MediaPacketType::Voice,
            MediaPacketType::GameAudio,
            MediaPacketType::Fec,
            MediaPacketType::Feedback,
        ] {
            bad = packet.header;
            bad.packet_type = packet_type;
            bad_headers.push(bad);
        }
        bad = packet.header;
        bad.stream_id = 1;
        bad_headers.push(bad);
        bad = packet.header;
        bad.frag_count = 0;
        bad_headers.push(bad);
        bad = packet.header;
        bad.frag_index = 1;
        bad_headers.push(bad);
        bad = packet.header;
        bad.frag_index = u8::MAX;
        bad.frag_count = u8::MAX;
        bad_headers.push(bad);
        bad = packet.header;
        bad.payload_len += 1;
        bad_headers.push(bad);
        bad = packet.header;
        bad.frag_count = 2; // END_OF_FRAME is still set on index zero.
        bad_headers.push(bad);

        let mut receiver = VideoDepacketizer::new(0, VideoCodec::H264);
        for header in bad_headers {
            assert!(receiver.push(header, &packet.payload).is_err());
            assert_eq!(receiver.in_flight_frame_count(), 0);
        }
        assert!(receiver.push(packet.header, &[]).is_err());
        let oversized = vec![0; DEFAULT_VIDEO_MAX_PAYLOAD_BYTES + 1];
        bad = packet.header;
        bad.payload_len = oversized.len() as u16;
        assert!(receiver.push(bad, &oversized).is_err());
        assert_eq!(receiver.in_flight_frame_count(), 0);
    }

    #[test]
    fn conflicting_metadata_and_duplicate_data_do_not_corrupt_a_frame() {
        let input = frame(1, 6);
        let packets = VideoPacketizer::with_max_payload_bytes(0, 3)
            .unwrap()
            .packetize(&input)
            .unwrap();
        let first = &packets[0];
        let mut receiver = VideoDepacketizer::new(0, input.codec);
        receiver.push(first.header, &first.payload).unwrap();
        let mut bad_headers = Vec::new();
        let mut bad = first.header;
        bad.frag_count = 3;
        bad_headers.push(bad);
        bad = first.header;
        bad.timestamp += 1;
        bad_headers.push(bad);
        bad = first.header;
        bad.flags = MediaFlags::new(MediaFlags::KEY_FRAME);
        bad_headers.push(bad);
        bad = first.header;
        bad.flags = MediaFlags::new(MediaFlags::E2EE_ENABLED);
        bad_headers.push(bad);
        for header in bad_headers {
            assert!(receiver.push(header, &first.payload).is_err());
        }
        assert!(receiver.push(first.header, &[42, 42, 42]).is_err());
        assert_eq!(receiver.in_flight_frame_count(), 1);
        assert_eq!(
            receiver
                .push(packets[1].header, &packets[1].payload)
                .unwrap(),
            Some(input)
        );
        let mut bad = packets[1].header;
        bad.frag_count = 3;
        bad.flags = MediaFlags::default();
        assert!(receiver.push(bad, &packets[1].payload).is_err());
    }

    #[test]
    fn capacity_evicts_oldest_first_arrival_even_across_frame_id_wrap() {
        let now = Instant::now();
        let mut receiver = VideoDepacketizer::new(0, VideoCodec::H264);
        let mut oldest = None;
        let mut newest = None;
        for index in 0..=MAX_IN_FLIGHT_VIDEO_FRAMES {
            let input = frame(u32::MAX.wrapping_add(index as u32), 4);
            let packets = VideoPacketizer::with_max_payload_bytes(0, 2)
                .unwrap()
                .packetize(&input)
                .unwrap();
            receiver
                .push_at(packets[0].header, &packets[0].payload, now)
                .unwrap();
            assert!(receiver.in_flight_frame_count() <= MAX_IN_FLIGHT_VIDEO_FRAMES);
            if index == 0 {
                oldest = Some(input.frame_id);
            }
            newest = Some((input, packets));
        }
        assert!(!receiver
            .in_flight
            .iter()
            .any(|entry| Some(entry.metadata.frame_id) == oldest));
        let (input, packets) = newest.unwrap();
        assert_eq!(
            receiver
                .push_at(packets[1].header, &packets[1].payload, now)
                .unwrap(),
            Some(input)
        );
    }

    #[test]
    fn stale_frames_expire_on_ingestion_and_duplicates_do_not_refresh_age() {
        let now = Instant::now();
        let timeout = Duration::from_millis(20);
        let mut receiver = VideoDepacketizer::with_config(
            0,
            VideoCodec::H264,
            VideoDepacketizerConfig {
                frame_timeout: timeout,
                ..VideoDepacketizerConfig::default()
            },
        )
        .unwrap();
        let packets = VideoPacketizer::with_max_payload_bytes(0, 2)
            .unwrap()
            .packetize(&frame(1, 4))
            .unwrap();
        receiver
            .push_at(packets[0].header, &packets[0].payload, now)
            .unwrap();
        receiver
            .push_at(packets[0].header, &packets[0].payload, now + timeout / 2)
            .unwrap();
        // The second fragment cannot complete a frame whose first fragment expired.
        assert_eq!(
            receiver
                .push_at(packets[1].header, &packets[1].payload, now + timeout)
                .unwrap(),
            None
        );
        assert_eq!(receiver.in_flight_frame_count(), 1);
        assert_eq!(receiver.evict_stale(now + timeout * 2), 1);
        assert_eq!(receiver.in_flight_frame_count(), 0);
    }

    #[test]
    fn completed_history_is_bounded_and_expires_without_duplicate_refresh() {
        let now = Instant::now();
        let mut receiver = VideoDepacketizer::new(0, VideoCodec::H264);
        let mut sender = VideoPacketizer::default();
        for index in 0..COMPLETED_FRAME_HISTORY * 2 {
            let packet = sender.packetize(&frame(index as u32, 1)).unwrap().remove(0);
            assert!(receiver
                .push_at(packet.header, &packet.payload, now)
                .unwrap()
                .is_some());
            assert!(receiver.completed.len() <= COMPLETED_FRAME_HISTORY);
        }
        let packet = sender
            .packetize(&frame((COMPLETED_FRAME_HISTORY * 2 - 1) as u32, 1))
            .unwrap()
            .remove(0);
        let timeout = receiver.config.frame_timeout;
        assert_eq!(
            receiver
                .push_at(packet.header, &packet.payload, now + timeout / 2)
                .unwrap(),
            None
        );
        receiver.evict_stale(now + timeout);
        assert!(receiver.completed.is_empty());
        assert!(receiver
            .push_at(packet.header, &packet.payload, now + timeout)
            .unwrap()
            .is_some());
    }

    #[test]
    fn invalid_reassembly_configs_are_rejected() {
        for max_in_flight_frames in [0, MAX_IN_FLIGHT_VIDEO_FRAMES + 1] {
            assert!(VideoDepacketizer::with_config(
                0,
                VideoCodec::H264,
                VideoDepacketizerConfig {
                    max_in_flight_frames,
                    ..VideoDepacketizerConfig::default()
                }
            )
            .is_err());
        }
        for max_payload_bytes in [0, MAX_PAYLOAD_BYTES + 1] {
            assert!(VideoDepacketizer::with_config(
                0,
                VideoCodec::H264,
                VideoDepacketizerConfig {
                    max_payload_bytes,
                    ..VideoDepacketizerConfig::default()
                }
            )
            .is_err());
        }
        assert!(VideoDepacketizer::with_config(
            0,
            VideoCodec::H264,
            VideoDepacketizerConfig {
                frame_timeout: Duration::ZERO,
                ..VideoDepacketizerConfig::default()
            }
        )
        .is_err());
    }
}
