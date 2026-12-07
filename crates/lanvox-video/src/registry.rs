//! Bounded, receive-only screen decoding for independently authenticated peers.
//! One negotiated LanVox Screen stream is admitted per peer. Confirmed policies
//! survive decoder cleanup; only an actual overlay departure may forget them.

use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::session::StageTiming;

use crate::{
    CapturedFrame, LanVoxScreenCodec, VideoCodec, VideoDecoder, VideoDepacketizer, VideoError,
    VideoPacket,
};

pub const DEFAULT_MAX_REMOTE_STREAMS: usize = 8;
const MAX_PEER_ID_BYTES: usize = 256;
const KEYFRAME_REQUEST_COOLDOWN: Duration = Duration::from_secs(1);
const MAX_STREAM_POLICIES: usize = 64;

/// Authenticated stream declaration. Identity and revision ordering are checked
/// by the member-state owner before installing this receive policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoStreamFence {
    pub session_id: [u8; 16],
    pub stream_generation: u64,
    pub first_frame_id: u32,
}

/// Local queue lease, never serialized. A changed policy invalidates all old
/// leases even when the same numeric frame floor might later be observed.
#[derive(Debug, Clone)]
pub struct VideoReceiveFence(Option<Arc<()>>);

#[derive(Debug)]
struct StreamPolicy {
    active: Option<VideoStreamFence>,
    last_active: Option<VideoStreamFence>,
    lease: Arc<()>,
}

/// RFC1982 comparison including equality, excluding the ambiguous half-space.
pub fn frame_at_or_after(frame_id: u32, first_frame_id: u32) -> bool {
    frame_id.wrapping_sub(first_frame_id) < (1_u32 << 31)
}

/// Cumulative counters for one admitted peer, reset on removal/expiry/eviction.
/// Packets include duplicates and rejected datagrams offered to an existing peer.
/// Drops count lost partial assemblies and completed frames that fail decoding,
/// not individual malformed/late datagrams. Dimensions describe the last preview.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemotePeerVideoStats {
    pub peer_id: String,
    pub width: u32,
    pub height: u32,
    pub packets_received: u64,
    pub frames_decoded: u64,
    pub dropped_frames: u64,
    /// Recovery is still needed, even if a PLI has already been taken. Cleared by
    /// a successful decode; unanswered requests can be retried once per second.
    pub keyframe_requested: bool,
    /// Local decoder calls only; sender timestamps never enter this measurement.
    pub decode_timing: StageTiming,
    pub decoder_backend: String,
}

#[derive(Debug)]
struct RemotePeerVideo {
    stats: RemotePeerVideoStats,
    depacketizer: VideoDepacketizer,
    decoder: LanVoxScreenCodec,
    latest_frame: Option<CapturedFrame>,
    last_active: Instant,
    last_decoded_id: Option<u32>,
    observed_reassembly_drops: u64,
    last_keyframe_request: Option<Instant>,
}

impl RemotePeerVideo {
    fn new(peer_id: &str, stream_id: u8, now: Instant) -> Self {
        Self {
            stats: RemotePeerVideoStats {
                peer_id: peer_id.into(),
                decoder_backend: "software_lanvox_screen_h264".into(),
                ..RemotePeerVideoStats::default()
            },
            depacketizer: VideoDepacketizer::new(stream_id, VideoCodec::LanVoxScreen),
            decoder: LanVoxScreenCodec::new(),
            latest_frame: None,
            last_active: now,
            last_decoded_id: None,
            observed_reassembly_drops: 0,
            last_keyframe_request: None,
        }
    }

    fn account_reassembly_drops(&mut self) {
        let dropped = self.depacketizer.dropped_frames();
        let newly_dropped = dropped.saturating_sub(self.observed_reassembly_drops);
        self.observed_reassembly_drops = dropped;
        self.stats.dropped_frames = self.stats.dropped_frames.saturating_add(newly_dropped);
        if newly_dropped != 0 {
            self.stats.keyframe_requested = true;
        }
    }

    fn expire_assemblies(&mut self, now: Instant) {
        self.depacketizer.evict_stale(now);
        self.account_reassembly_drops();
    }

    fn receive_packet_at(&mut self, packet: VideoPacket, now: Instant) -> Result<bool, VideoError> {
        self.stats.packets_received = self.stats.packets_received.saturating_add(1);
        self.expire_assemblies(now);
        // Validate even late packets before ignoring them. Malformed datagrams
        // must neither keep a peer alive nor create unbounded stale assemblies.
        self.depacketizer
            .validate_packet(packet.header, &packet.payload)?;
        if self.last_decoded_id.is_some_and(|previous| {
            let distance = packet.header.frame_id.wrapping_sub(previous);
            distance == 0 || distance >= (1_u32 << 31)
        }) {
            self.last_active = self.last_active.max(now);
            return Ok(false);
        }
        let result = self
            .depacketizer
            .push_at(packet.header, &packet.payload, now);
        self.account_reassembly_drops();
        let encoded = result?;
        self.last_active = self.last_active.max(now);
        let Some(encoded) = encoded else {
            return Ok(false);
        };
        let decode_started = Instant::now();
        let decode_result = self.decoder.decode(&encoded);
        self.stats.decode_timing.observe(decode_started.elapsed());
        match decode_result {
            Ok(frame) => {
                self.last_decoded_id = Some(encoded.frame_id);
                // A recovery keyframe also supersedes old incomplete frames.
                // Account those losses now, then clear recovery: letting them
                // time out later would spuriously request another keyframe.
                self.depacketizer.discard_through(encoded.frame_id);
                self.account_reassembly_drops();
                self.stats.frames_decoded = self.stats.frames_decoded.saturating_add(1);
                self.stats.width = frame.width;
                self.stats.height = frame.height;
                self.stats.keyframe_requested = false;
                self.latest_frame = Some(frame);
                Ok(true)
            }
            Err(error) => {
                self.stats.dropped_frames = self.stats.dropped_frames.saturating_add(1);
                self.stats.keyframe_requested = true;
                Err(error)
            }
        }
    }
}

/// Each peer owns an independent depacketizer, codec reference and last preview.
/// No capture hardware, sockets, background workers or outbound encoders exist
/// here. Authenticate transport peer IDs before ingestion (1..=256 UTF-8 bytes).
///
/// Storage is bounded by the configured stream count: each stream retains at
/// most the depacketizer's bounded partial/history buffers, one codec reference
/// and one preview (each subject to the frame pixel ceiling). No frame queue is
/// retained. Least-recently-active peers are dropped synchronously at capacity;
/// equally timed activity is ordered by the last accepted receive call.
#[derive(Debug)]
pub struct RemoteVideoRegistry {
    max_streams: usize,
    // Small bounded collection, kept in receive order to break equal-time LRU
    // ties without a sequence counter that could wrap or grow a history queue.
    peers: Vec<RemotePeerVideo>,
    policies: BTreeMap<String, StreamPolicy>,
}

impl Default for RemoteVideoRegistry {
    fn default() -> Self {
        Self {
            max_streams: DEFAULT_MAX_REMOTE_STREAMS,
            peers: Vec::new(),
            policies: BTreeMap::new(),
        }
    }
}

impl RemoteVideoRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(max_streams: usize) -> Result<Self, VideoError> {
        if max_streams == 0 {
            return Err(VideoError::InvalidConfig(
                "remote stream capacity must be nonzero",
            ));
        }
        Ok(Self {
            max_streams,
            peers: Vec::new(),
            policies: BTreeMap::new(),
        })
    }

    /// None is an explicit confirmed stop, never a return to legacy admission.
    /// Repeating the same state is harmless. A stopped generation cannot be
    /// reused within its presence session; a new session is independently valid.
    pub fn set_stream_policy(
        &mut self,
        peer_id: &str,
        active: Option<VideoStreamFence>,
    ) -> Result<bool, VideoError> {
        validate_peer_id(peer_id)?;
        if active.is_some_and(|fence| fence.stream_generation == 0) {
            return Err(VideoError::InvalidConfig(
                "stream generation must be nonzero",
            ));
        }
        if let Some(policy) = self.policies.get(peer_id) {
            if policy.active == active {
                return Ok(false);
            }
            if let (Some(last), Some(next)) = (policy.last_active, active) {
                if last.session_id == next.session_id
                    && (next.stream_generation <= last.stream_generation
                        || next.first_frame_id == last.first_frame_id
                        || !frame_at_or_after(next.first_frame_id, last.first_frame_id))
                {
                    return Err(VideoError::InvalidConfig(
                        "stream generation or frame timeline regressed",
                    ));
                }
            }
        } else if self.policies.len() >= MAX_STREAM_POLICIES {
            return Err(VideoError::InvalidConfig(
                "remote stream policy capacity reached",
            ));
        }
        let last_active = active.or_else(|| self.policies.get(peer_id).and_then(|p| p.last_active));
        self.policies.insert(
            peer_id.to_owned(),
            StreamPolicy {
                active,
                last_active,
                lease: Arc::new(()),
            },
        );
        self.remove_peer(peer_id);
        Ok(true)
    }

    pub fn is_receive_fence_current(&self, peer_id: &str, fence: &VideoReceiveFence) -> bool {
        match (self.policies.get(peer_id), &fence.0) {
            (None, None) => true,
            (Some(policy), Some(lease)) => {
                policy.active.is_some() && Arc::ptr_eq(&policy.lease, lease)
            }
            _ => false,
        }
    }

    pub fn capture_receive_fence(
        &self,
        peer_id: &str,
        packet: &VideoPacket,
    ) -> Option<VideoReceiveFence> {
        if validate_peer_id(peer_id).is_err() {
            return None;
        }
        match self.policies.get(peer_id) {
            None => Some(VideoReceiveFence(None)),
            Some(policy) => {
                let active = policy.active?;
                (packet.header.stream_id == 2
                    && frame_at_or_after(packet.header.frame_id, active.first_frame_id))
                .then(|| VideoReceiveFence(Some(policy.lease.clone())))
            }
        }
    }

    pub fn receive_packet_fenced(
        &mut self,
        peer_id: &str,
        packet: VideoPacket,
        fence: &VideoReceiveFence,
    ) -> Result<bool, VideoError> {
        if !self.is_receive_fence_current(peer_id, fence) {
            return Ok(false);
        }
        self.receive_packet(peer_id, packet)
    }

    /// Releases codec state while preserving room-lifetime policies/tombstones.
    pub fn clear_decoders(&mut self) {
        self.peers.clear();
    }

    /// Only for actual overlay departure, after retiring its transport/queues.
    pub fn forget_peer(&mut self, peer_id: &str) {
        self.remove_peer(peer_id);
        self.policies.remove(peer_id);
    }

    /// Returns true only when a new preview was decoded for this peer. A malformed
    /// new peer's datagram cannot evict an existing stream. Decoder failures are
    /// returned to the caller and independently schedule recovery for that peer.
    pub fn receive_packet(
        &mut self,
        peer_id: &str,
        packet: VideoPacket,
    ) -> Result<bool, VideoError> {
        self.receive_packet_at(peer_id, packet, Instant::now())
    }

    /// Deterministic-clock variant. Supply a monotonic clock shared with the
    /// other `_at` methods; capture timestamps and packet sequence IDs are not
    /// used to measure activity or keyframe-request cooldowns.
    pub fn receive_packet_at(
        &mut self,
        peer_id: &str,
        packet: VideoPacket,
        now: Instant,
    ) -> Result<bool, VideoError> {
        validate_peer_id(peer_id)?;
        if self.capture_receive_fence(peer_id, &packet).is_none() {
            return Ok(false);
        }
        if let Some(index) = self
            .peers
            .iter()
            .position(|peer| peer.stats.peer_id == peer_id)
        {
            let result = self.peers[index].receive_packet_at(packet, now);
            if !matches!(result, Err(VideoError::InvalidPacket(_))) {
                let peer = self.peers.remove(index);
                self.peers.push(peer);
            }
            return result;
        }

        // Validate before admission so an invalid datagram does not evict a
        // healthy decoder. Evict BEFORE decoding/allocating another reference or
        // preview to respect the configured bound even during admission. Valid
        // streams that need a keyframe are admitted so PLI can reach their sender.
        let mut peer = RemotePeerVideo::new(peer_id, packet.header.stream_id, now);
        peer.depacketizer
            .validate_packet(packet.header, &packet.payload)?;
        if self.peers.len() == self.max_streams {
            let oldest = self
                .peers
                .iter()
                .enumerate()
                .min_by_key(|(index, peer)| (peer.last_active, *index))
                .map(|(index, _)| index)
                .expect("nonzero capacity contains a peer");
            self.peers.remove(oldest);
        }
        let result = peer.receive_packet_at(packet, now);
        self.peers.push(peer);
        result
    }

    /// Also expires incomplete assemblies for idle receive-only streams. Requests
    /// remain eligible until decoding recovers, but each peer can emit at most
    /// one PLI per second, regardless of other peers' cooldowns.
    pub fn take_keyframe_requests(&mut self) -> Vec<String> {
        self.take_keyframe_requests_at(Instant::now())
    }

    pub fn take_keyframe_requests_fenced(&mut self) -> Vec<(String, VideoReceiveFence)> {
        self.take_keyframe_requests()
            .into_iter()
            .filter_map(|peer| {
                let lease = match self.policies.get(&peer) {
                    Some(policy) if policy.active.is_some() => {
                        VideoReceiveFence(Some(policy.lease.clone()))
                    }
                    Some(_) => return None,
                    None => VideoReceiveFence(None),
                };
                Some((peer, lease))
            })
            .collect()
    }

    pub fn take_keyframe_requests_at(&mut self, now: Instant) -> Vec<String> {
        let mut requests = Vec::new();
        for peer in &mut self.peers {
            peer.expire_assemblies(now);
            if peer.stats.keyframe_requested
                && !peer.last_keyframe_request.is_some_and(|previous| {
                    now.saturating_duration_since(previous) < KEYFRAME_REQUEST_COOLDOWN
                })
            {
                peer.last_keyframe_request = Some(now);
                requests.push(peer.stats.peer_id.clone());
            }
        }
        requests.sort_unstable();
        requests
    }

    pub fn latest_frame(&self, peer_id: &str) -> Option<&CapturedFrame> {
        self.peers
            .iter()
            .find(|peer| peer.stats.peer_id == peer_id)
            .and_then(|peer| peer.latest_frame.as_ref())
    }

    /// Stable peer-ID order, independent of the eviction/activity order.
    pub fn peer_stats(&self) -> Vec<RemotePeerVideoStats> {
        let mut stats: Vec<_> = self.peers.iter().map(|peer| peer.stats.clone()).collect();
        stats.sort_unstable_by(|a, b| a.peer_id.cmp(&b.peer_id));
        stats
    }

    /// Releases this peer's partial assemblies, codec reference, preview, counters
    /// and cooldown immediately. Removing an unknown peer is harmless.
    pub fn remove_peer(&mut self, peer_id: &str) {
        self.peers.retain(|peer| peer.stats.peer_id != peer_id);
    }

    pub fn expire_idle_peers(&mut self, max_idle: Duration) {
        self.expire_idle_peers_at(max_idle, Instant::now());
    }

    /// Peers at the exact idle boundary are expired. PLI polling and preview/stats
    /// reads do not refresh activity; only accepted packets do.
    pub fn expire_idle_peers_at(&mut self, max_idle: Duration, now: Instant) {
        self.peers.retain_mut(|peer| {
            if now.saturating_duration_since(peer.last_active) >= max_idle {
                return false;
            }
            peer.expire_assemblies(now);
            true
        });
    }
}

fn validate_peer_id(peer_id: &str) -> Result<(), VideoError> {
    if peer_id.is_empty() || peer_id.len() > MAX_PEER_ID_BYTES {
        return Err(VideoError::InvalidPacket(
            "peer ID must contain between 1 and 256 UTF-8 bytes",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        FrameCapturer, SyntheticCapturer, VideoEncoder, VideoPacketizer, MAX_IN_FLIGHT_VIDEO_FRAMES,
    };

    #[test]
    fn legacy_remote_stats_default_to_unmeasured_decode_time() {
        let legacy = serde::de::value::MapDeserializer::<_, serde::de::value::Error>::new(
            [("frames_decoded", 5_u64), ("packets_received", 19)].into_iter(),
        );
        let stats = RemotePeerVideoStats::deserialize(legacy).unwrap();
        assert_eq!(stats.frames_decoded, 5);
        assert_eq!(stats.packets_received, 19);
        assert_eq!(stats.decode_timing, StageTiming::default());
        assert!(stats.decoder_backend.is_empty());
    }

    struct Sender {
        capturer: SyntheticCapturer,
        encoder: LanVoxScreenCodec,
        packetizer: VideoPacketizer,
        tint: u8,
    }

    impl Sender {
        fn new(stream_id: u8, width: u32, height: u32, tint: u8) -> Self {
            Self {
                capturer: SyntheticCapturer::new(width, height).unwrap(),
                encoder: LanVoxScreenCodec::new(),
                packetizer: VideoPacketizer::with_max_payload_bytes(stream_id, 48).unwrap(),
                tint,
            }
        }

        fn next(&mut self, force_keyframe: bool) -> (CapturedFrame, Vec<VideoPacket>) {
            let mut frame = self.capturer.capture_frame().unwrap();
            frame.rgba[0] ^= self.tint;
            let encoded = self.encoder.encode(&frame, force_keyframe).unwrap();
            (frame, self.packetizer.packetize(&encoded).unwrap())
        }
    }

    fn deliver(
        registry: &mut RemoteVideoRegistry,
        peer_id: &str,
        packets: &[VideoPacket],
        now: Instant,
    ) -> u64 {
        let mut decoded = 0;
        for packet in packets.iter().rev() {
            decoded += u64::from(
                registry
                    .receive_packet_at(peer_id, packet.clone(), now)
                    .unwrap(),
            );
            assert!(!registry
                .receive_packet_at(peer_id, packet.clone(), now)
                .unwrap());
        }
        decoded
    }

    fn reject_frame(
        registry: &mut RemoteVideoRegistry,
        peer_id: &str,
        packets: &[VideoPacket],
        now: Instant,
    ) -> VideoError {
        let mut errors = Vec::new();
        for packet in packets.iter().rev() {
            match registry.receive_packet_at(peer_id, packet.clone(), now) {
                Ok(decoded) => assert!(!decoded),
                Err(error) => errors.push(error),
            }
        }
        assert_eq!(errors.len(), 1);
        errors.pop().unwrap()
    }

    fn stats(registry: &RemoteVideoRegistry, peer_id: &str) -> RemotePeerVideoStats {
        registry
            .peer_stats()
            .into_iter()
            .find(|stats| stats.peer_id == peer_id)
            .unwrap()
    }

    #[test]
    fn simultaneous_peers_decode_independent_interleaved_reordered_and_duplicate_packets() {
        fn assert_serde<T: Serialize + for<'de> Deserialize<'de>>() {}
        fn assert_send<T: Send>() {}
        assert_serde::<RemotePeerVideoStats>();
        assert_send::<RemoteVideoRegistry>();
        let mut registry = RemoteVideoRegistry::new();
        assert!(registry.latest_frame("unknown").is_none());
        assert!(registry.peer_stats().is_empty());
        // The same stream and frame IDs must not alias another sender's state.
        let mut alpha = Sender::new(7, 65, 33, 13);
        let mut beta = Sender::new(7, 48, 64, 29);
        let start = Instant::now();
        let mut packet_counts = [0_u64; 2];
        for index in 0..8 {
            let now = start + Duration::from_millis(index * 30);
            let (alpha_frame, alpha_packets) = alpha.next(false);
            let (beta_frame, beta_packets) = beta.next(false);
            let packets = [beta_packets, alpha_packets];
            let mut decoded = [0_u64; 2];
            for fragment in 0..packets[0].len().max(packets[1].len()) {
                for (peer, peer_id) in ["beta", "alpha"].into_iter().enumerate() {
                    let Some(packet) = packets[peer].iter().rev().nth(fragment) else {
                        continue;
                    };
                    decoded[peer] += u64::from(
                        registry
                            .receive_packet_at(peer_id, packet.clone(), now)
                            .unwrap(),
                    );
                    assert!(!registry
                        .receive_packet_at(peer_id, packet.clone(), now)
                        .unwrap());
                    packet_counts[peer] += 2;
                }
            }
            assert_eq!(decoded, [1, 1]);
            assert_eq!(registry.latest_frame("alpha"), Some(&alpha_frame));
            assert_eq!(registry.latest_frame("beta"), Some(&beta_frame));
            assert!(registry.take_keyframe_requests_at(now).is_empty());
            for (peer, peer_id) in ["beta", "alpha"].into_iter().enumerate() {
                let stats = stats(&registry, peer_id);
                assert_eq!(stats.packets_received, packet_counts[peer]);
                assert_eq!(stats.frames_decoded, index + 1);
                assert_eq!(stats.dropped_frames, 0);
                assert!(!stats.keyframe_requested);
            }
        }
        let stats = registry.peer_stats();
        assert_eq!(stats[0].peer_id, "alpha");
        assert_eq!((stats[0].width, stats[0].height), (65, 33));
        assert_eq!(stats[1].peer_id, "beta");
        assert_eq!((stats[1].width, stats[1].height), (48, 64));
    }

    #[test]
    fn newer_partial_frames_survive_decoding_an_older_frame_and_peers_resize_independently() {
        let start = Instant::now();
        let mut registry = RemoteVideoRegistry::new();
        let mut alpha = Sender::new(7, 65, 33, 13);
        let mut beta = Sender::new(7, 48, 64, 29);
        let (key_frame, key) = alpha.next(false);
        let (delta_frame, delta) = alpha.next(false);
        assert!(key.len() > 1 && delta.len() > 1);
        for packet in key[1..].iter().rev() {
            assert!(!registry
                .receive_packet_at("alpha", packet.clone(), start)
                .unwrap());
        }
        assert!(!registry
            .receive_packet_at("alpha", delta[0].clone(), start)
            .unwrap());
        let (beta_frame, beta_key) = beta.next(false);
        deliver(&mut registry, "beta", &beta_key, start);
        assert!(registry
            .receive_packet_at("alpha", key[0].clone(), start)
            .unwrap());
        assert_eq!(registry.latest_frame("alpha"), Some(&key_frame));
        assert_eq!(deliver(&mut registry, "alpha", &delta[1..], start), 1);
        assert_eq!(registry.latest_frame("alpha"), Some(&delta_frame));
        assert_eq!(registry.latest_frame("beta"), Some(&beta_frame));
        assert!(registry.take_keyframe_requests_at(start).is_empty());
        alpha.capturer = SyntheticCapturer::new(17, 19).unwrap();
        let (resized, packets) = alpha.next(false);
        assert!(packets[0].header.flags.is_key_frame());
        assert_eq!(deliver(&mut registry, "alpha", &packets, start), 1);
        assert_eq!(registry.latest_frame("alpha"), Some(&resized));
        assert_eq!(
            (
                stats(&registry, "alpha").width,
                stats(&registry, "alpha").height
            ),
            (17, 19)
        );
        assert_eq!(
            (
                stats(&registry, "beta").width,
                stats(&registry, "beta").height
            ),
            (48, 64)
        );
        assert_eq!(stats(&registry, "alpha").dropped_frames, 0);
        assert!(registry.take_keyframe_requests_at(start).is_empty());
    }

    #[test]
    fn packet_loss_only_requests_affected_peer_and_recovery_prevents_late_pli() {
        let start = Instant::now();
        let mut registry = RemoteVideoRegistry::default();
        let mut alpha = Sender::new(7, 65, 33, 13);
        let mut beta = Sender::new(7, 48, 64, 29);
        let (old_frame, old_key) = alpha.next(false);
        deliver(&mut registry, "alpha", &old_key, start);
        deliver(&mut registry, "beta", &beta.next(false).1, start);
        let (_, lost) = alpha.next(false);
        assert!(lost.len() > 1);
        registry
            .receive_packet_at("alpha", lost[0].clone(), start + Duration::from_millis(30))
            .unwrap();
        deliver(
            &mut registry,
            "beta",
            &beta.next(false).1,
            start + Duration::from_millis(30),
        );
        let failed = alpha.next(false).1;
        let failure_time = start + Duration::from_millis(60);
        assert_eq!(
            reject_frame(&mut registry, "alpha", &failed, failure_time),
            VideoError::KeyframeRequired
        );
        let (healthy_frame, healthy_packets) = beta.next(false);
        assert_eq!(
            deliver(&mut registry, "beta", &healthy_packets, failure_time),
            1
        );
        assert_eq!(registry.latest_frame("alpha"), Some(&old_frame));
        assert_eq!(registry.latest_frame("beta"), Some(&healthy_frame));
        assert_eq!(registry.take_keyframe_requests_at(failure_time), ["alpha"]);
        assert!(registry.take_keyframe_requests_at(failure_time).is_empty());
        assert!(!stats(&registry, "beta").keyframe_requested);
        assert_eq!(stats(&registry, "beta").dropped_frames, 0);
        let (recovered, recovery) = alpha.next(true);
        assert_eq!(
            deliver(
                &mut registry,
                "alpha",
                &recovery,
                start + Duration::from_millis(90)
            ),
            1
        );
        assert_eq!(registry.latest_frame("alpha"), Some(&recovered));
        // Recovery discarded the incomplete old delta, rather than retaining a
        // timeout that would request another keyframe after successful repair.
        assert_eq!(stats(&registry, "alpha").dropped_frames, 2);
        assert!(!stats(&registry, "alpha").keyframe_requested);
        let late = start + Duration::from_secs(2);
        assert!(registry.take_keyframe_requests_at(late).is_empty());
        assert_eq!(deliver(&mut registry, "alpha", &lost, late), 0);
        assert_eq!(deliver(&mut registry, "alpha", &old_key, late), 0);
        assert_eq!(registry.latest_frame("alpha"), Some(&recovered));
        assert_eq!(stats(&registry, "alpha").frames_decoded, 2);
        assert_eq!(stats(&registry, "alpha").dropped_frames, 2);
        assert!(registry.take_keyframe_requests_at(late).is_empty());
    }

    #[test]
    fn pli_cooldowns_are_independent_retry_unanswered_requests_and_survive_recovery() {
        let start = Instant::now();
        let mut registry = RemoteVideoRegistry::new();
        let mut alpha = Sender::new(3, 32, 32, 7);
        let mut beta = Sender::new(9, 32, 32, 11);
        // Join mid-stream: no keyframe/reference has reached either decoder.
        alpha.next(false);
        beta.next(false);
        assert_eq!(
            reject_frame(&mut registry, "alpha", &alpha.next(false).1, start),
            VideoError::KeyframeRequired
        );
        assert_eq!(registry.take_keyframe_requests_at(start), ["alpha"]);
        let half_second = start + Duration::from_millis(500);
        reject_frame(&mut registry, "beta", &beta.next(false).1, half_second);
        assert_eq!(registry.take_keyframe_requests_at(half_second), ["beta"]);
        assert!(registry
            .take_keyframe_requests_at(start + Duration::from_millis(999))
            .is_empty());
        assert_eq!(
            registry.take_keyframe_requests_at(start + Duration::from_secs(1)),
            ["alpha"]
        );
        assert!(registry
            .take_keyframe_requests_at(start + Duration::from_millis(1499))
            .is_empty());
        assert_eq!(
            registry.take_keyframe_requests_at(start + Duration::from_millis(1500)),
            ["beta"]
        );
        assert!(registry.take_keyframe_requests_at(start).is_empty());
        let recovery_time = start + Duration::from_millis(1600);
        deliver(&mut registry, "alpha", &alpha.next(true).1, recovery_time);
        assert!(!stats(&registry, "alpha").keyframe_requested);
        alpha.next(false); // Lose another delta after successful recovery.
        let failure_time = start + Duration::from_millis(1700);
        reject_frame(&mut registry, "alpha", &alpha.next(false).1, failure_time);
        assert!(registry.take_keyframe_requests_at(failure_time).is_empty());
        assert_eq!(
            registry.take_keyframe_requests_at(start + Duration::from_secs(2)),
            ["alpha"]
        );
        assert_eq!(
            registry.take_keyframe_requests_at(start + Duration::from_millis(2500)),
            ["beta"]
        );
    }

    #[test]
    fn idle_partial_timeout_is_counted_once_and_only_requests_its_sender() {
        let start = Instant::now();
        let mut registry = RemoteVideoRegistry::new();
        let mut alpha = Sender::new(7, 65, 33, 1);
        let mut beta = Sender::new(7, 48, 64, 2);
        let packets = alpha.next(false).1;
        assert!(packets.len() > 1);
        registry
            .receive_packet_at("alpha", packets[0].clone(), start)
            .unwrap();
        deliver(&mut registry, "beta", &beta.next(false).1, start);
        // Duplicates refresh peer activity, not the partial frame's first-arrival age.
        let before_timeout = start + Duration::from_millis(499);
        registry
            .receive_packet_at("alpha", packets[0].clone(), before_timeout)
            .unwrap();
        deliver(&mut registry, "beta", &beta.next(false).1, before_timeout);
        assert!(registry
            .take_keyframe_requests_at(before_timeout)
            .is_empty());
        let timeout = start + Duration::from_millis(500);
        assert_eq!(registry.take_keyframe_requests_at(timeout), ["alpha"]);
        assert_eq!(stats(&registry, "alpha").dropped_frames, 1);
        assert_eq!(stats(&registry, "beta").frames_decoded, 2);
        assert_eq!(stats(&registry, "beta").dropped_frames, 0);
        assert!(registry.take_keyframe_requests_at(timeout).is_empty());
        assert_eq!(stats(&registry, "alpha").dropped_frames, 1);
    }

    #[test]
    fn default_capacity_is_eight_and_custom_capacity_evicts_least_recent_activity() {
        assert!(RemoteVideoRegistry::with_capacity(0).is_err());
        let start = Instant::now();
        let packet = Sender::new(7, 1, 1, 1).next(false).1.remove(0);
        let mut registry = RemoteVideoRegistry::default();
        for index in 0..DEFAULT_MAX_REMOTE_STREAMS {
            registry
                .receive_packet_at(
                    &format!("peer-{index}"),
                    packet.clone(),
                    start + Duration::from_millis(index as u64),
                )
                .unwrap();
        }
        assert_eq!(registry.peer_stats().len(), 8);
        registry
            .receive_packet_at("peer-0", packet.clone(), start + Duration::from_millis(10))
            .unwrap();
        registry
            .receive_packet_at("new", packet.clone(), start + Duration::from_millis(11))
            .unwrap();
        assert_eq!(registry.peer_stats().len(), 8);
        assert!(registry.latest_frame("peer-0").is_some());
        assert!(registry.latest_frame("peer-1").is_none());
        assert!(registry.latest_frame("new").is_some());

        let mut registry = RemoteVideoRegistry::with_capacity(2).unwrap();
        // Equal timestamps still follow the order of accepted receive calls.
        for peer_id in ["alpha", "beta", "alpha", "gamma"] {
            registry
                .receive_packet_at(peer_id, packet.clone(), start)
                .unwrap();
        }
        assert_eq!(registry.peer_stats().len(), 2);
        assert!(registry.latest_frame("beta").is_none());
        assert!(registry.latest_frame("alpha").is_some());
        assert!(registry.latest_frame("gamma").is_some());
    }

    #[test]
    fn malformed_datagrams_cannot_evict_peers_poison_reassembly_or_force_pli() {
        let start = Instant::now();
        let mut registry = RemoteVideoRegistry::with_capacity(1).unwrap();
        let mut sender = Sender::new(7, 65, 33, 1);
        let (frame, packets) = sender.next(false);
        registry
            .receive_packet_at("alpha", packets[0].clone(), start)
            .unwrap();
        let mut conflict = packets[0].clone();
        conflict.payload[0] ^= 1;
        assert!(matches!(
            registry.receive_packet_at("alpha", conflict, start),
            Err(VideoError::InvalidPacket(_))
        ));
        let mut malformed = packets[0].clone();
        malformed.header.payload_len += 1;
        for peer_id in ["alpha", "new", "", &"x".repeat(MAX_PEER_ID_BYTES + 1)] {
            assert!(matches!(
                registry.receive_packet_at(peer_id, malformed.clone(), start),
                Err(VideoError::InvalidPacket(_))
            ));
        }
        let mut wrong_stream = packets[0].clone();
        wrong_stream.header.stream_id = 8;
        assert!(matches!(
            registry.receive_packet_at("alpha", wrong_stream, start),
            Err(VideoError::InvalidPacket(_))
        ));
        assert_eq!(registry.peer_stats().len(), 1);
        assert_eq!(deliver(&mut registry, "alpha", &packets, start), 1);
        assert_eq!(registry.latest_frame("alpha"), Some(&frame));
        assert_eq!(stats(&registry, "alpha").dropped_frames, 0);
        assert!(registry.take_keyframe_requests_at(start).is_empty());
        // The valid decoder reference remains usable after rejected datagrams.
        assert_eq!(
            deliver(&mut registry, "alpha", &sender.next(false).1, start),
            1
        );
    }

    #[test]
    fn malformed_completed_frame_preserves_preview_and_requests_recovery() {
        let start = Instant::now();
        let mut registry = RemoteVideoRegistry::new();
        let mut sender = Sender::new(7, 65, 33, 1);
        let (preview, key) = sender.next(false);
        deliver(&mut registry, "alpha", &key, start);
        assert_eq!(stats(&registry, "alpha").decode_timing.samples, 1);
        assert_eq!(
            stats(&registry, "alpha").decoder_backend,
            "software_lanvox_screen_h264"
        );
        let mut corrupt = sender.next(false).1;
        corrupt[0].payload[0] ^= 1; // Corrupt codec magic, not the media datagram.
        assert!(matches!(
            reject_frame(&mut registry, "alpha", &corrupt, start),
            VideoError::InvalidEncodedFrame(_)
        ));
        assert_eq!(registry.latest_frame("alpha"), Some(&preview));
        assert_eq!(stats(&registry, "alpha").frames_decoded, 1);
        assert_eq!(stats(&registry, "alpha").decode_timing.samples, 2);
        assert!(stats(&registry, "alpha")
            .decode_timing
            .last_ms
            .unwrap()
            .is_finite());
        assert_eq!(stats(&registry, "alpha").dropped_frames, 1);
        assert_eq!(registry.take_keyframe_requests_at(start), ["alpha"]);
        let (recovered, key) = sender.next(true);
        deliver(&mut registry, "alpha", &key, start);
        assert_eq!(stats(&registry, "alpha").decode_timing.samples, 3);
        assert_eq!(registry.latest_frame("alpha"), Some(&recovered));
        assert!(registry
            .take_keyframe_requests_at(start + Duration::from_secs(2))
            .is_empty());
    }

    #[test]
    fn partial_frame_flood_is_bounded_per_peer_and_does_not_interrupt_a_healthy_peer() {
        let start = Instant::now();
        let mut registry = RemoteVideoRegistry::with_capacity(2).unwrap();
        let mut alpha = Sender::new(7, 65, 33, 1);
        let mut beta = Sender::new(7, 48, 64, 2);
        let total = MAX_IN_FLIGHT_VIDEO_FRAMES + 5;
        for _ in 0..total {
            let packets = alpha.next(true).1;
            assert!(packets.len() > 1);
            registry
                .receive_packet_at("alpha", packets[0].clone(), start)
                .unwrap();
            assert_eq!(
                deliver(&mut registry, "beta", &beta.next(false).1, start),
                1
            );
            let alpha = registry
                .peers
                .iter()
                .find(|peer| peer.stats.peer_id == "alpha")
                .unwrap();
            assert!(alpha.depacketizer.in_flight_frame_count() <= MAX_IN_FLIGHT_VIDEO_FRAMES);
            assert_eq!(registry.peer_stats().len(), 2);
        }
        assert_eq!(stats(&registry, "alpha").dropped_frames, 5);
        assert_eq!(stats(&registry, "beta").frames_decoded, total as u64);
        assert_eq!(stats(&registry, "beta").dropped_frames, 0);
        assert_eq!(registry.take_keyframe_requests_at(start), ["alpha"]);
        registry.take_keyframe_requests_at(start + Duration::from_millis(500));
        assert_eq!(stats(&registry, "alpha").dropped_frames, total as u64);
        let alpha = registry
            .peers
            .iter()
            .find(|peer| peer.stats.peer_id == "alpha")
            .unwrap();
        assert_eq!(alpha.depacketizer.in_flight_frame_count(), 0);
    }

    #[test]
    fn remove_peer_releases_state_and_rejoining_resets_reference_stats_and_cooldown() {
        let start = Instant::now();
        let mut registry = RemoteVideoRegistry::new();
        let mut sender = Sender::new(7, 32, 32, 1);
        deliver(&mut registry, "alpha", &sender.next(false).1, start);
        sender.next(false); // Lost frame.
        reject_frame(&mut registry, "alpha", &sender.next(false).1, start);
        assert_eq!(registry.take_keyframe_requests_at(start), ["alpha"]);
        registry.remove_peer("unknown");
        assert_eq!(registry.peer_stats().len(), 1);
        registry.remove_peer("alpha");
        assert!(registry.latest_frame("alpha").is_none());
        assert!(registry.peer_stats().is_empty());
        assert!(registry.take_keyframe_requests_at(start).is_empty());
        let delta = sender.next(false).1;
        assert_eq!(
            reject_frame(&mut registry, "alpha", &delta, start),
            VideoError::KeyframeRequired
        );
        assert_eq!(stats(&registry, "alpha").frames_decoded, 0);
        assert_eq!(
            stats(&registry, "alpha").packets_received,
            delta.len() as u64
        );
        assert_eq!(stats(&registry, "alpha").dropped_frames, 1);
        // Removal reset the previous stream's PLI cooldown too.
        assert_eq!(registry.take_keyframe_requests_at(start), ["alpha"]);
        registry.remove_peer("alpha");
        let mut restarted = Sender::new(19, 17, 19, 99);
        let (frame, key) = restarted.next(false);
        deliver(&mut registry, "alpha", &key, start);
        assert_eq!(registry.latest_frame("alpha"), Some(&frame));
        assert_eq!(stats(&registry, "alpha").frames_decoded, 1);
        assert_eq!(stats(&registry, "alpha").dropped_frames, 0);
    }

    #[test]
    fn idle_expiry_uses_receive_activity_and_expires_at_the_exact_boundary() {
        let start = Instant::now();
        let mut registry = RemoteVideoRegistry::new();
        let mut sender = Sender::new(7, 65, 33, 1);
        let packet = sender.next(false).1.remove(0);
        registry
            .receive_packet_at("alpha", packet.clone(), start)
            .unwrap();
        deliver(
            &mut registry,
            "beta",
            &sender.next(true).1,
            start + Duration::from_secs(1),
        );
        assert_eq!(
            registry.take_keyframe_requests_at(start + Duration::from_millis(1900)),
            ["alpha"]
        );
        registry.expire_idle_peers_at(Duration::from_secs(2), start + Duration::from_secs(2));
        assert!(registry.latest_frame("alpha").is_none());
        assert_eq!(registry.peer_stats().len(), 1);
        assert!(registry.latest_frame("beta").is_some());
        let mut malformed = packet;
        malformed.header.payload_len += 1;
        assert!(registry
            .receive_packet_at("beta", malformed, start + Duration::from_millis(2900))
            .is_err());
        registry.expire_idle_peers_at(Duration::from_secs(2), start + Duration::from_secs(3));
        assert!(registry.peer_stats().is_empty());
        assert!(registry
            .take_keyframe_requests_at(start + Duration::from_secs(4))
            .is_empty());
        // Public real-clock wrappers work without any capture resources.
        let key = Sender::new(7, 1, 1, 1).next(false).1.remove(0);
        assert!(registry.receive_packet("fresh", key).unwrap());
        assert!(registry.take_keyframe_requests().is_empty());
        registry.expire_idle_peers(Duration::ZERO);
        assert!(registry.peer_stats().is_empty());
    }

    #[test]
    fn frame_id_wrap_and_late_duplicates_never_roll_the_preview_back_or_request_pli() {
        let start = Instant::now();
        let mut registry = RemoteVideoRegistry::new();
        let mut capturer = SyntheticCapturer::new(32, 32).unwrap();
        let mut encoder = LanVoxScreenCodec::new();
        let mut packetizer = VideoPacketizer::new(7);
        let mut old_key = Vec::new();
        for index in 0..3_u32 {
            let frame = capturer.capture_frame().unwrap();
            let mut encoded = encoder.encode(&frame, false).unwrap();
            encoded.frame_id = u32::MAX.wrapping_add(index);
            let reference_id = if encoded.keyframe {
                encoded.frame_id
            } else {
                encoded.frame_id.wrapping_sub(1)
            };
            encoded.payload[16..20].copy_from_slice(&encoded.frame_id.to_le_bytes());
            encoded.payload[20..24].copy_from_slice(&reference_id.to_le_bytes());
            let packets = packetizer.packetize(&encoded).unwrap();
            assert_eq!(deliver(&mut registry, "alpha", &packets, start), 1);
            assert_eq!(registry.latest_frame("alpha"), Some(&frame));
            if index == 0 {
                old_key = packets;
            }
        }
        assert_eq!(
            deliver(
                &mut registry,
                "alpha",
                &old_key,
                start + Duration::from_secs(2)
            ),
            0
        );
        assert_eq!(stats(&registry, "alpha").frames_decoded, 3);
        assert_eq!(stats(&registry, "alpha").dropped_frames, 0);
        assert!(registry
            .take_keyframe_requests_at(start + Duration::from_secs(2))
            .is_empty());
    }

    fn fence(generation: u64, first_frame_id: u32) -> VideoStreamFence {
        VideoStreamFence {
            session_id: [1; 16],
            stream_generation: generation,
            first_frame_id,
        }
    }

    #[test]
    fn authenticated_stream_stop_and_replacement_fence_real_packets_and_queued_leases() {
        let mut registry = RemoteVideoRegistry::new();
        let mut sender = Sender::new(2, 32, 32, 4);
        let (old_frame, old_key) = sender.next(true);
        let legacy = registry.capture_receive_fence("peer", &old_key[0]).unwrap();
        assert_eq!(deliver(&mut registry, "peer", &old_key, Instant::now()), 1);
        assert!(registry
            .set_stream_policy("peer", Some(fence(1, 0)))
            .unwrap());
        assert!(!registry.is_receive_fence_current("peer", &legacy));
        assert!(!registry
            .receive_packet_fenced("peer", old_key[0].clone(), &legacy)
            .unwrap());
        assert!(registry.latest_frame("peer").is_none());
        let first_lease = registry.capture_receive_fence("peer", &old_key[0]).unwrap();
        for packet in &old_key {
            registry
                .receive_packet_fenced("peer", packet.clone(), &first_lease)
                .unwrap();
        }
        assert_eq!(registry.latest_frame("peer"), Some(&old_frame));
        assert!(!registry
            .set_stream_policy("peer", Some(fence(1, 0)))
            .unwrap());
        assert!(registry.is_receive_fence_current("peer", &first_lease));
        assert_eq!(stats(&registry, "peer").frames_decoded, 1);
        let queued_delta = sender.next(false).1; // frame 1, queued before stop
        assert!(registry.set_stream_policy("peer", None).unwrap());
        assert!(registry.latest_frame("peer").is_none());
        assert!(registry.peer_stats().is_empty());
        for packet in old_key.iter().chain(&queued_delta) {
            assert!(registry.capture_receive_fence("peer", packet).is_none());
            assert!(!registry.receive_packet("peer", packet.clone()).unwrap());
            assert!(!registry
                .receive_packet_fenced("peer", packet.clone(), &first_lease)
                .unwrap());
        }
        registry.clear_decoders();
        assert!(registry
            .set_stream_policy("peer", Some(fence(1, 2)))
            .is_err());
        assert!(registry
            .set_stream_policy("peer", Some(fence(2, 1 << 31)))
            .is_err());
        let (new_frame, new_key) = sender.next(true); // frame 2
        assert!(registry
            .set_stream_policy("peer", Some(fence(2, 2)))
            .unwrap());
        let second_lease = registry.capture_receive_fence("peer", &new_key[0]).unwrap();
        assert!(!registry.is_receive_fence_current("peer", &first_lease));
        for packet in &old_key {
            assert!(!registry
                .receive_packet_fenced("peer", packet.clone(), &second_lease)
                .unwrap());
        }
        assert_eq!(deliver(&mut registry, "peer", &new_key, Instant::now()), 1);
        assert_eq!(registry.latest_frame("peer"), Some(&new_frame));
        assert_eq!(stats(&registry, "peer").frames_decoded, 1);
        registry.remove_peer("peer"); // e.g. media connection replacement
        assert!(registry.is_receive_fence_current("peer", &second_lease));
        assert!(registry
            .capture_receive_fence("peer", &old_key[0])
            .is_none());
        // Losing the new keyframe requests recovery with this exact lease.
        let delta = sender.next(false).1;
        assert_eq!(
            reject_frame(&mut registry, "peer", &delta, Instant::now()),
            VideoError::KeyframeRequired
        );
        let requests = registry.take_keyframe_requests_fenced();
        assert_eq!(requests.len(), 1);
        assert!(registry.is_receive_fence_current(&requests[0].0, &requests[0].1));
        registry.set_stream_policy("peer", None).unwrap();
        assert!(!registry.is_receive_fence_current(&requests[0].0, &requests[0].1));
        assert!(registry.take_keyframe_requests_fenced().is_empty());
        // Only a new confirmed presence session may restart its ID space.
        let restarted = VideoStreamFence {
            session_id: [2; 16],
            ..fence(1, 0)
        };
        registry.set_stream_policy("peer", Some(restarted)).unwrap();
        assert_eq!(deliver(&mut registry, "peer", &old_key, Instant::now()), 1);
        registry.forget_peer("peer");
        assert!(registry
            .capture_receive_fence("peer", &old_key[0])
            .is_some());
    }

    #[test]
    fn policy_tombstones_are_bounded_independent_of_decoder_lru_and_serial_wrap() {
        let mut registry = RemoteVideoRegistry::with_capacity(1).unwrap();
        let mut a = Sender::new(2, 16, 16, 0);
        let packets = a.next(true).1;
        registry.set_stream_policy("a", Some(fence(1, 0))).unwrap();
        registry.set_stream_policy("b", Some(fence(1, 0))).unwrap();
        deliver(&mut registry, "a", &packets, Instant::now());
        deliver(&mut registry, "b", &packets, Instant::now());
        assert_eq!(registry.peer_stats().len(), 1);
        assert!(registry.latest_frame("a").is_none());
        registry.set_stream_policy("a", None).unwrap();
        for n in 2..MAX_STREAM_POLICIES {
            registry.set_stream_policy(&format!("p{n}"), None).unwrap();
        }
        assert!(registry.set_stream_policy("extra", None).is_err());
        registry.clear_decoders();
        assert_eq!(registry.policies.len(), MAX_STREAM_POLICIES);
        assert!(registry.capture_receive_fence("a", &packets[0]).is_none());
        registry.forget_peer("a");
        registry.set_stream_policy("extra", None).unwrap();
        assert_eq!(registry.policies.len(), MAX_STREAM_POLICIES);
        assert!(frame_at_or_after(0, u32::MAX));
        assert!(frame_at_or_after(u32::MAX, u32::MAX));
        assert!(!frame_at_or_after(u32::MAX, 0));
        assert!(!frame_at_or_after(1 << 31, 0));
        registry.forget_peer("extra");
        registry
            .set_stream_policy("wrap", Some(fence(1, u32::MAX)))
            .unwrap();
        let mut packet = packets[0].clone();
        packet.header.frame_id = 0;
        assert!(registry.capture_receive_fence("wrap", &packet).is_some());
        packet.header.frame_id = u32::MAX - 1;
        assert!(registry.capture_receive_fence("wrap", &packet).is_none());
        packet.header.frame_id = u32::MAX.wrapping_add(1 << 31);
        assert!(registry.capture_receive_fence("wrap", &packet).is_none());
    }
}
