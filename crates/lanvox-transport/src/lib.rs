mod quic;
mod recovery;
mod send_fence;
mod socket;
mod tls;

pub use quic::{
    MediaConnectionToken, MediaSendObservation, QuicMediaEndpoint, QuicPeerSession, TransportError,
};
pub use recovery::{
    decode_nack_feedback, encode_nack_feedback, CachedMediaPacket, MediaRecoveryChannel,
    NackFeedbackError, NackTracker, PacketHistory, PacketRetransmitCache, RecoveryTelemetry,
    MAX_NACK_FEEDBACK_ENTRIES, MAX_NACK_FEEDBACK_PAYLOAD, RETRANSMIT_HISTORY, VIDEO_STREAM_ID,
    VOICE_STREAM_ID,
};
pub use send_fence::{MediaSendAuthority, MediaSendFence};
pub use tls::{CertificateFingerprint, QuicIdentity};

use std::collections::VecDeque;

use bytes::Bytes;
use lanvox_proto::{MediaPacketHeader, MediaPacketType, SAFE_MEDIA_MTU};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum QosPriority {
    /// 最高优先级：玩家语音，永不被视频流量饿死
    Voice = 3,
    /// 次高优先级：NACK / PLI 控制反馈与信令
    ControlFeedback = 2,
    /// 游戏伴音
    GameAudio = 1,
    /// 视频屏幕共享分片
    Video = 0,
}

impl From<MediaPacketType> for QosPriority {
    fn from(value: MediaPacketType) -> Self {
        match value {
            MediaPacketType::Voice => Self::Voice,
            MediaPacketType::Feedback => Self::ControlFeedback,
            MediaPacketType::GameAudio => Self::GameAudio,
            MediaPacketType::Video | MediaPacketType::Fec => Self::Video,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransportConfig {
    pub mtu: usize,
    pub enable_voice_red: bool,
    pub voice_red_loss_threshold: f32,
    pub max_nack_retries: u8,
    pub nack_max_rtt_ms: u32,
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            mtu: SAFE_MEDIA_MTU,
            enable_voice_red: true,
            voice_red_loss_threshold: 0.03,
            max_nack_retries: 2,
            nack_max_rtt_ms: 60,
        }
    }
}

#[derive(Clone)]
pub(crate) struct QueuedMediaPacket {
    pub fence: Option<MediaSendFence>,
    pub header: MediaPacketHeader,
    pub payload: Bytes,
    // Preserve the original deadline even after congestion/reselection.
    pub retransmit_of: Option<std::time::Instant>,
    // Time of this queue admission, preserved across priority reselection.
    pub enqueued_at: std::time::Instant,
}

/// Strict QoS selection among queued packets. Packets already submitted to QUIC
/// or the network cannot be preempted; this is not a zero-latency guarantee.
#[derive(Default)]
pub struct PrioritySendQueue {
    voice: VecDeque<QueuedMediaPacket>,
    control: VecDeque<QueuedMediaPacket>,
    game_audio: VecDeque<QueuedMediaPacket>,
    video: VecDeque<QueuedMediaPacket>,
}

impl PrioritySendQueue {
    pub fn push(&mut self, header: MediaPacketHeader, payload: Bytes) {
        self.push_packet(QueuedMediaPacket {
            fence: None,
            header,
            payload,
            retransmit_of: None,
            enqueued_at: std::time::Instant::now(),
        });
    }

    fn class(&mut self, kind: MediaPacketType) -> &mut VecDeque<QueuedMediaPacket> {
        match QosPriority::from(kind) {
            QosPriority::Voice => &mut self.voice,
            QosPriority::ControlFeedback => &mut self.control,
            QosPriority::GameAudio => &mut self.game_audio,
            QosPriority::Video => &mut self.video,
        }
    }

    pub(crate) fn push_packet(&mut self, packet: QueuedMediaPacket) {
        self.class(packet.header.packet_type).push_back(packet);
    }

    // Restore an unsent packet when congestion/new enqueue requires reselection.
    pub(crate) fn push_packet_front(&mut self, packet: QueuedMediaPacket) {
        self.class(packet.header.packet_type).push_front(packet);
    }

    pub(crate) fn pop_packet(&mut self) -> Option<QueuedMediaPacket> {
        self.voice
            .pop_front()
            .or_else(|| self.control.pop_front())
            .or_else(|| self.game_audio.pop_front())
            .or_else(|| self.video.pop_front())
    }

    // Each priority class is FIFO; an interrupted packet returns to its front.
    pub(crate) fn oldest_enqueued_at(&self) -> Option<std::time::Instant> {
        [&self.voice, &self.control, &self.game_audio, &self.video]
            .into_iter()
            .filter_map(|class| class.front().map(|packet| packet.enqueued_at))
            .min()
    }

    pub fn pop_next(&mut self) -> Option<(MediaPacketHeader, Bytes)> {
        self.pop_packet()
            .map(|packet| (packet.header, packet.payload))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanvox_proto::{media::MEDIA_PROTO_VERSION, MediaFlags};

    fn dummy_hdr(packet_type: MediaPacketType, seq: u16) -> MediaPacketHeader {
        MediaPacketHeader {
            version: MEDIA_PROTO_VERSION,
            packet_type,
            flags: MediaFlags::default(),
            stream_id: 1,
            packet_seq: seq,
            frame_id: 1,
            timestamp: 0,
            frag_index: 0,
            frag_count: 1,
            payload_len: 4,
        }
    }

    #[test]
    fn voice_always_preempts_video_in_send_queue() {
        let mut q = PrioritySendQueue::default();
        q.push(
            dummy_hdr(MediaPacketType::Video, 1),
            Bytes::from_static(b"vid1"),
        );
        q.push(
            dummy_hdr(MediaPacketType::Voice, 2),
            Bytes::from_static(b"vox1"),
        );
        q.push(
            dummy_hdr(MediaPacketType::Feedback, 3),
            Bytes::from_static(b"nack"),
        );
        q.push(
            dummy_hdr(MediaPacketType::GameAudio, 4),
            Bytes::from_static(b"game"),
        );
        q.push(
            dummy_hdr(MediaPacketType::Fec, 5),
            Bytes::from_static(b"fec1"),
        );

        assert_eq!(q.pop_next().unwrap().0.packet_type, MediaPacketType::Voice);
        assert_eq!(
            q.pop_next().unwrap().0.packet_type,
            MediaPacketType::Feedback
        );
        assert_eq!(
            q.pop_next().unwrap().0.packet_type,
            MediaPacketType::GameAudio
        );
        let (blocked, payload) = q.pop_next().unwrap();
        assert_eq!(blocked.packet_type, MediaPacketType::Video);
        q.push_packet_front(QueuedMediaPacket {
            fence: None,
            header: blocked,
            payload,
            retransmit_of: None,
            enqueued_at: std::time::Instant::now(),
        });
        q.push(
            dummy_hdr(MediaPacketType::Voice, 6),
            Bytes::from_static(b"vox2"),
        );
        assert_eq!(q.pop_next().unwrap().0.packet_seq, 6);
        assert_eq!(q.pop_next().unwrap().0.packet_seq, 1);
        assert_eq!(q.pop_next().unwrap().0.packet_type, MediaPacketType::Fec);
        assert!(q.pop_next().is_none());
    }
}
