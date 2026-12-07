mod quic;
mod recovery;
mod socket;
mod tls;

pub use quic::{QuicMediaEndpoint, QuicPeerSession, TransportError};
pub use recovery::{CachedMediaPacket, NackTracker, PacketRetransmitCache, RETRANSMIT_HISTORY};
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

/// Strict QoS selection among queued packets. Packets already submitted to QUIC
/// or the network cannot be preempted; this is not a zero-latency guarantee.
#[derive(Default)]
pub struct PrioritySendQueue {
    voice: VecDeque<(MediaPacketHeader, Bytes)>,
    control: VecDeque<(MediaPacketHeader, Bytes)>,
    game_audio: VecDeque<(MediaPacketHeader, Bytes)>,
    video: VecDeque<(MediaPacketHeader, Bytes)>,
}

impl PrioritySendQueue {
    pub fn push(&mut self, header: MediaPacketHeader, payload: Bytes) {
        match QosPriority::from(header.packet_type) {
            QosPriority::Voice => self.voice.push_back((header, payload)),
            QosPriority::ControlFeedback => self.control.push_back((header, payload)),
            QosPriority::GameAudio => self.game_audio.push_back((header, payload)),
            QosPriority::Video => self.video.push_back((header, payload)),
        }
    }

    // Restore an unsent packet when congestion and a new enqueue require QoS
    // reselection. Preserve FIFO order within the packet's own priority class.
    pub(crate) fn push_front(&mut self, header: MediaPacketHeader, payload: Bytes) {
        match QosPriority::from(header.packet_type) {
            QosPriority::Voice => self.voice.push_front((header, payload)),
            QosPriority::ControlFeedback => self.control.push_front((header, payload)),
            QosPriority::GameAudio => self.game_audio.push_front((header, payload)),
            QosPriority::Video => self.video.push_front((header, payload)),
        }
    }

    pub fn pop_next(&mut self) -> Option<(MediaPacketHeader, Bytes)> {
        self.voice
            .pop_front()
            .or_else(|| self.control.pop_front())
            .or_else(|| self.game_audio.pop_front())
            .or_else(|| self.video.pop_front())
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
        q.push_front(blocked, payload);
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
