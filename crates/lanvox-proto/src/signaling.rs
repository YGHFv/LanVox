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
        #[serde(default, skip_serializing_if = "is_false")]
        member_state_v2: bool,
        /// Supports the bounded mono/48 kHz/20 ms Opus profile; FEC is separate.
        #[serde(default, skip_serializing_if = "is_false")]
        opus_voice_v1: bool,
        /// Advertises that this sender is configured to emit Opus in-band FEC.
        /// This capability is valid only when `opus_voice_v1` is also true.
        #[serde(default, skip_serializing_if = "is_false")]
        opus_voice_fec_v1: bool,
        /// Stereo game audio is independent of microphone codec negotiation.
        /// It requires authenticated v2 member state on this connection.
        #[serde(default, skip_serializing_if = "is_false")]
        game_audio_stereo_v1: bool,
    },
    MemberStateUpdate(PeerMemberState),
    /// Authenticated member-state envelope. Send only after this connection's
    /// remote Hello explicitly advertises member_state_v2 support.
    /// Do not log this variant or its signed payload.
    MemberStateUpdateV2(Vec<u8>),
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

fn is_false(value: &bool) -> bool {
    !*value
}

#[cfg(test)]
mod tests {
    use super::*;

    // Deliberately mirrors the pre-capability wire type, rather than decoding
    // into a generic CBOR value that could hide serde compatibility failures.
    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    enum LegacySignalingMessage {
        Hello {
            peer_id: String,
            display_name: String,
            protocol_version: u8,
        },
    }

    fn encode<T: Serialize>(value: &T) -> Vec<u8> {
        let mut bytes = Vec::new();
        ciborium::into_writer(value, &mut bytes).unwrap();
        bytes
    }

    #[test]
    fn hello_capability_is_backward_compatible_in_real_cbor() {
        let legacy = LegacySignalingMessage::Hello {
            peer_id: "peer".into(),
            display_name: "member".into(),
            protocol_version: 1,
        };
        let hello = SignalingMessage::Hello {
            peer_id: "peer".into(),
            display_name: "member".into(),
            protocol_version: 1,
            member_state_v2: true,
            opus_voice_v1: true,
            opus_voice_fec_v1: true,
            game_audio_stereo_v1: true,
        };
        let decoded: LegacySignalingMessage =
            ciborium::from_reader(encode(&hello).as_slice()).unwrap();
        assert_eq!(decoded, legacy);

        let without_capability = SignalingMessage::Hello {
            peer_id: "peer".into(),
            display_name: "member".into(),
            protocol_version: 1,
            member_state_v2: false,
            opus_voice_v1: false,
            opus_voice_fec_v1: false,
            game_audio_stereo_v1: false,
        };
        let decoded: SignalingMessage = ciborium::from_reader(encode(&legacy).as_slice()).unwrap();
        assert_eq!(decoded, without_capability);
        assert_eq!(encode(&without_capability), encode(&legacy));

        // Each capability is independent and survives a real wire round trip.
        for (member_state_v2, opus_voice_v1, opus_voice_fec_v1) in [
            (false, true, false),
            (true, false, false),
            (true, true, false),
            (false, true, true),
            (true, true, true),
        ] {
            assert!(!opus_voice_fec_v1 || opus_voice_v1);
            let hello = SignalingMessage::Hello {
                peer_id: "peer".into(),
                display_name: "member".into(),
                protocol_version: 1,
                member_state_v2,
                opus_voice_v1,
                opus_voice_fec_v1,
                game_audio_stereo_v1: member_state_v2,
            };
            let decoded: SignalingMessage =
                ciborium::from_reader(encode(&hello).as_slice()).unwrap();
            assert_eq!(decoded, hello);
            let decoded: LegacySignalingMessage =
                ciborium::from_reader(encode(&hello).as_slice()).unwrap();
            assert_eq!(decoded, legacy);
        }
    }

    #[test]
    fn member_state_v2_roundtrips_and_requires_remote_capability() {
        let update = SignalingMessage::MemberStateUpdateV2(vec![0, 1, 128, 255]);
        let bytes = encode(&update);
        let decoded: SignalingMessage = ciborium::from_reader(bytes.as_slice()).unwrap();
        assert_eq!(decoded, update);
        // A legacy receiver rejects the new enum variant: Hello negotiation is
        // required before sending it, even though Hello itself is compatible.
        assert!(ciborium::from_reader::<LegacySignalingMessage, _>(bytes.as_slice()).is_err());
    }
}
