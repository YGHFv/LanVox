pub mod media;
pub mod member_state;
pub mod signaling;
pub mod ticket;

pub use media::{MediaFlags, MediaPacketHeader, MediaPacketType, MEDIA_HEADER_LEN, SAFE_MEDIA_MTU};
pub use member_state::{
    is_v2_packet, LocalMemberState, MemberChallenge, MemberCodecError, MemberIdentity,
    MemberMessage, MemberPacket, MemberStateEnvelope, MemberStreamState, MAX_MEMBER_DATAGRAM_BYTES,
    MEMBER_STATE_VERSION,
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
