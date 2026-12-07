use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamMetadata {
    pub stream_id: u8,
    pub codec: String,
    pub width: u16,
    pub height: u16,
    pub fps: u8,
    pub max_bitrate_kbps: u32,
    pub has_game_audio: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PeerLinkMetrics {
    pub rtt_ms: f32,
    pub packet_loss_ratio: f32,
    pub estimated_uplink_kbps: u32,
    pub is_direct_p2p: bool,
}

impl Default for PeerLinkMetrics {
    fn default() -> Self {
        Self {
            rtt_ms: 0.0,
            packet_loss_ratio: 0.0,
            estimated_uplink_kbps: 20_000,
            is_direct_p2p: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerMemberState {
    pub peer_id: String,
    pub display_name: String,
    pub is_muted: bool,
    pub is_deafened: bool,
    pub is_speaking: bool,
    pub active_stream: Option<StreamMetadata>,
    pub metrics: PeerLinkMetrics,
    /// LWW 逻辑时钟，用于去中心化 Gossip 状态去重合并
    pub state_version: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SignalingMessage {
    Hello {
        peer_id: String,
        display_name: String,
        protocol_version: u8,
    },
    MemberStateUpdate(PeerMemberState),
    StartScreenShare(StreamMetadata),
    StopScreenShare {
        stream_id: u8,
    },
    /// 请求编码器发送关键帧（IDR / LTR）
    RequestKeyFrame {
        stream_id: u8,
    },
    /// 协调节点下发当前 SuperNode 转发拓扑指示
    AssignRelayNode {
        relay_peer_id: Option<String>,
    },
    /// Application-level RTT probe; the receiver echoes the timestamp unchanged.
    Ping {
        seq: u64,
        sent_at_ms: u64,
    },
    Pong {
        seq: u64,
        echoed_at_ms: u64,
    },
}
