pub mod game_audio;
pub mod media;
pub mod member_state;
pub mod relay;
pub mod signaling;
pub mod ticket;

pub use game_audio::{
    GameAudioPacketError, GameAudioPayloadRef, GAME_AUDIO_MAX_BODY_BYTES,
    GAME_AUDIO_MAX_OPUS_BYTES, GAME_AUDIO_PREFIX_LEN, GAME_AUDIO_PROFILE_VERSION,
    GAME_AUDIO_STREAM_ID,
};
pub use media::{MediaFlags, MediaPacketHeader, MediaPacketType, MEDIA_HEADER_LEN, SAFE_MEDIA_MTU};
pub use member_state::{
    is_v2_packet, LocalMemberState, MemberChallenge, MemberCodecError, MemberIdentity,
    MemberMessage, MemberPacket, MemberStateEnvelope, MemberStreamState, MAX_MEMBER_DATAGRAM_BYTES,
    MEMBER_STATE_VERSION,
};
pub use relay::{
    peek_relay_header, relay_peer_id, validate_relay_timestamp, RelayBody, RelayClientId,
    RelayData, RelayDirection, RelayEpoch, RelayError, RelayHeader, RelayKeys, RelayKind,
    RelayPacket, RelayPeer, RelayRejectCode, RelayReplayWindow, RelaySequenceSpace,
    RELAY_FRAGMENT_BYTES, RELAY_HEADER_BYTES, RELAY_MAC_BYTES, RELAY_MAX_INNER_BYTES,
    RELAY_MAX_OUTER_BYTES, RELAY_MAX_PEERS, RELAY_REPLAY_BITS, RELAY_VERSION,
};
pub use signaling::{PeerLinkMetrics, PeerMemberState, SignalingMessage, StreamMetadata};
pub use ticket::{DerivedRoomKeys, NetworkMode, RoomTicket, TICKET_URI_PREFIX};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProtoError {
    #[error("invalid room ticket prefix, expected `{TICKET_URI_PREFIX}`")]
    InvalidTicketPrefix,
    #[error("failed to decode base58 ticket: {0}")]
    InvalidBase58(#[from] bs58::decode::Error),
    #[error("failed to encode/decode CBOR payload: {0}")]
    Cbor(String),
    #[error("unsupported protocol version: {0}")]
    UnsupportedVersion(u8),
    #[error("packet buffer too short: expected at least {expected} bytes, got {actual}")]
    BufferTooShort { expected: usize, actual: usize },
    #[error("invalid media packet type: {0}")]
    InvalidPacketType(u8),
    #[error("key derivation failed")]
    KeyDerivation,
}
