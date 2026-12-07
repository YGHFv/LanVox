//! Bounded, canonical member-owned state protocol. No link metrics or authority.
use crate::StreamMetadata;
use serde::{Deserialize, Serialize};

pub const MAX_MEMBER_DATAGRAM_BYTES: usize = 1200;
pub const MEMBER_STATE_VERSION: u8 = 2;
const MAGIC: &[u8; 4] = b"LVMS";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberIdentity {
    pub peer_id: String,
    pub session_id: [u8; 16],
    pub fingerprint: [u8; 32],
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberStreamState {
    pub metadata: StreamMetadata,
    pub stream_generation: u64,
    pub first_frame_id: u32,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalMemberState {
    pub display_name: String,
    pub is_muted: bool,
    pub is_deafened: bool,
    pub active_stream: Option<MemberStreamState>,
}
#[derive(Clone, PartialEq, Eq)]
pub struct MemberStateEnvelope {
    pub room_id: [u8; 16],
    pub identity: MemberIdentity,
    pub sequence: u64,
    pub state_revision: u64,
    pub issued_at_ms: u64,
    pub state: LocalMemberState,
}
#[derive(Clone, PartialEq, Eq)]
pub struct MemberChallenge {
    pub room_id: [u8; 16],
    pub sender: MemberIdentity,
    pub target: MemberIdentity,
    pub nonce: [u8; 32],
    pub issued_at_ms: u64,
}
#[derive(Clone, PartialEq, Eq)]
pub enum MemberMessage {
    State(MemberStateEnvelope),
    Challenge(MemberChallenge),
    // Pending challenge supplies all other bindings; do not duplicate long IDs.
    Response {
        receiver_session_id: [u8; 16],
        nonce: [u8; 32],
        state: MemberStateEnvelope,
    },
}
#[derive(Clone, PartialEq, Eq)]
pub struct MemberPacket {
    pub message: MemberMessage,
    pub mac: [u8; 32],
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid or oversized member-state datagram")]
pub struct MemberCodecError;

/// Magic recognition deliberately ignores version, length, and authentication:
/// a malformed v2 packet must never be reinterpreted as legacy presence.
pub fn is_v2_packet(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}
fn text_ok(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control)
}
impl MemberIdentity {
    pub fn validate(&self) -> Result<(), MemberCodecError> {
        if text_ok(&self.peer_id, 256) {
            Ok(())
        } else {
            Err(MemberCodecError)
        }
    }
}
impl LocalMemberState {
    pub fn validate(&self) -> Result<(), MemberCodecError> {
        if !text_ok(&self.display_name, 256) {
            return Err(MemberCodecError);
        }
        if let Some(stream) = &self.active_stream {
            let m = &stream.metadata;
            if !text_ok(&m.codec, 32)
                || m.stream_id != 2
                || m.width == 0
                || m.height == 0
                || m.width > 8192
                || m.height > 8192
                || m.fps == 0
                || m.fps > 240
                || m.max_bitrate_kbps == 0
                || m.max_bitrate_kbps > 1_000_000
                || stream.stream_generation == 0
            {
                return Err(MemberCodecError);
            }
        }
        Ok(())
    }
}
fn string(out: &mut Vec<u8>, s: &str, max: usize) -> Result<(), MemberCodecError> {
    if !text_ok(s, max) {
        return Err(MemberCodecError);
    }
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}
fn identity(out: &mut Vec<u8>, id: &MemberIdentity) -> Result<(), MemberCodecError> {
    string(out, &id.peer_id, 256)?;
    out.extend_from_slice(&id.session_id);
    out.extend_from_slice(&id.fingerprint);
    Ok(())
}
fn envelope(out: &mut Vec<u8>, e: &MemberStateEnvelope) -> Result<(), MemberCodecError> {
    e.state.validate()?;
    if e.sequence == 0 || e.state_revision == 0 {
        return Err(MemberCodecError);
    }
    out.extend_from_slice(&e.room_id);
    identity(out, &e.identity)?;
    for n in [e.sequence, e.state_revision, e.issued_at_ms] {
        out.extend_from_slice(&n.to_be_bytes());
    }
    string(out, &e.state.display_name, 256)?;
    out.push(u8::from(e.state.is_muted) | (u8::from(e.state.is_deafened) << 1));
    out.push(u8::from(e.state.active_stream.is_some()));
    if let Some(s) = &e.state.active_stream {
        let m = &s.metadata;
        out.push(m.stream_id);
        string(out, &m.codec, 32)?;
        out.extend_from_slice(&m.width.to_be_bytes());
        out.extend_from_slice(&m.height.to_be_bytes());
        out.push(m.fps);
        out.extend_from_slice(&m.max_bitrate_kbps.to_be_bytes());
        out.push(u8::from(m.has_game_audio));
        out.extend_from_slice(&s.stream_generation.to_be_bytes());
        out.extend_from_slice(&s.first_frame_id.to_be_bytes());
    }
    Ok(())
}
impl MemberPacket {
    /// Exact MAC input following the domain. All tags, version, fields and lengths
    /// have a unique representation; the final MAC itself is excluded.
    pub fn unsigned_bytes(&self) -> Result<Vec<u8>, MemberCodecError> {
        let mut out = Vec::with_capacity(900);
        out.extend_from_slice(MAGIC);
        out.push(MEMBER_STATE_VERSION);
        match &self.message {
            MemberMessage::State(e) => {
                out.push(1);
                envelope(&mut out, e)?;
            }
            MemberMessage::Challenge(c) => {
                out.push(2);
                out.extend_from_slice(&c.room_id);
                identity(&mut out, &c.sender)?;
                identity(&mut out, &c.target)?;
                out.extend_from_slice(&c.nonce);
                out.extend_from_slice(&c.issued_at_ms.to_be_bytes());
            }
            MemberMessage::Response {
                receiver_session_id,
                nonce,
                state,
            } => {
                out.push(3);
                out.extend_from_slice(receiver_session_id);
                out.extend_from_slice(nonce);
                envelope(&mut out, state)?;
            }
        }
        if out.len() + 32 > MAX_MEMBER_DATAGRAM_BYTES {
            return Err(MemberCodecError);
        }
        Ok(out)
    }
    pub fn encode(&self) -> Result<Vec<u8>, MemberCodecError> {
        let mut out = self.unsigned_bytes()?;
        out.extend_from_slice(&self.mac);
        Ok(out)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, MemberCodecError> {
        if bytes.len() > MAX_MEMBER_DATAGRAM_BYTES
            || bytes.len() < 38
            || !is_v2_packet(bytes)
            || bytes[4] != MEMBER_STATE_VERSION
        {
            return Err(MemberCodecError);
        }
        let mut r = Reader {
            bytes: &bytes[6..bytes.len() - 32],
        };
        let message = match bytes[5] {
            1 => MemberMessage::State(r.envelope()?),
            2 => MemberMessage::Challenge(MemberChallenge {
                room_id: r.array()?,
                sender: r.identity()?,
                target: r.identity()?,
                nonce: r.array()?,
                issued_at_ms: r.u64()?,
            }),
            3 => MemberMessage::Response {
                receiver_session_id: r.array()?,
                nonce: r.array()?,
                state: r.envelope()?,
            },
            _ => return Err(MemberCodecError),
        };
        if !r.bytes.is_empty() {
            return Err(MemberCodecError);
        }
        let packet = Self {
            message,
            mac: bytes[bytes.len() - 32..]
                .try_into()
                .map_err(|_| MemberCodecError)?,
        };
        // Enforce field bounds as well as the canonical representation.
        if packet.encode()? != bytes {
            return Err(MemberCodecError);
        }
        Ok(packet)
    }
}
struct Reader<'a> {
    bytes: &'a [u8],
}
impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], MemberCodecError> {
        if self.bytes.len() < n {
            return Err(MemberCodecError);
        }
        let (a, b) = self.bytes.split_at(n);
        self.bytes = b;
        Ok(a)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], MemberCodecError> {
        self.take(N)?.try_into().map_err(|_| MemberCodecError)
    }
    fn byte(&mut self) -> Result<u8, MemberCodecError> {
        Ok(self.array::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16, MemberCodecError> {
        Ok(u16::from_be_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32, MemberCodecError> {
        Ok(u32::from_be_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64, MemberCodecError> {
        Ok(u64::from_be_bytes(self.array()?))
    }
    fn text(&mut self, max: usize) -> Result<String, MemberCodecError> {
        let n = self.u16()? as usize;
        if n > max {
            return Err(MemberCodecError);
        }
        let s = std::str::from_utf8(self.take(n)?)
            .map_err(|_| MemberCodecError)?
            .to_owned();
        if !text_ok(&s, max) {
            return Err(MemberCodecError);
        }
        Ok(s)
    }
    fn boolean(&mut self) -> Result<bool, MemberCodecError> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(MemberCodecError),
        }
    }
    fn identity(&mut self) -> Result<MemberIdentity, MemberCodecError> {
        Ok(MemberIdentity {
            peer_id: self.text(256)?,
            session_id: self.array()?,
            fingerprint: self.array()?,
        })
    }
    fn envelope(&mut self) -> Result<MemberStateEnvelope, MemberCodecError> {
        let room_id = self.array()?;
        let identity = self.identity()?;
        let sequence = self.u64()?;
        let state_revision = self.u64()?;
        let issued_at_ms = self.u64()?;
        let display_name = self.text(256)?;
        let flags = self.byte()?;
        if flags > 3 {
            return Err(MemberCodecError);
        }
        let active_stream = if self.boolean()? {
            Some(MemberStreamState {
                metadata: StreamMetadata {
                    stream_id: self.byte()?,
                    codec: self.text(32)?,
                    width: self.u16()?,
                    height: self.u16()?,
                    fps: self.byte()?,
                    max_bitrate_kbps: self.u32()?,
                    has_game_audio: self.boolean()?,
                },
                stream_generation: self.u64()?,
                first_frame_id: self.u32()?,
            })
        } else {
            None
        };
        Ok(MemberStateEnvelope {
            room_id,
            identity,
            sequence,
            state_revision,
            issued_at_ms,
            state: LocalMemberState {
                display_name,
                is_muted: flags & 1 != 0,
                is_deafened: flags & 2 != 0,
                active_stream,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id(n: u8) -> MemberIdentity {
        MemberIdentity {
            peer_id: "p".repeat(256),
            session_id: [n; 16],
            fingerprint: [n; 32],
        }
    }
    fn worst() -> MemberStateEnvelope {
        MemberStateEnvelope {
            room_id: [1; 16],
            identity: id(1),
            sequence: u64::MAX,
            state_revision: u64::MAX,
            issued_at_ms: u64::MAX,
            state: LocalMemberState {
                display_name: "n".repeat(256),
                is_muted: true,
                is_deafened: true,
                active_stream: Some(MemberStreamState {
                    metadata: StreamMetadata {
                        stream_id: 2,
                        codec: "c".repeat(32),
                        width: 8192,
                        height: 8192,
                        fps: 240,
                        max_bitrate_kbps: 1_000_000,
                        has_game_audio: true,
                    },
                    stream_generation: u64::MAX,
                    first_frame_id: u32::MAX,
                }),
            },
        }
    }
    #[test]
    fn worst_case_all_packet_variants_fit_mtu_and_roundtrip() {
        for message in [
            MemberMessage::State(worst()),
            MemberMessage::Challenge(MemberChallenge {
                room_id: [1; 16],
                sender: id(1),
                target: id(2),
                nonce: [3; 32],
                issued_at_ms: u64::MAX,
            }),
            MemberMessage::Response {
                receiver_session_id: [2; 16],
                nonce: [3; 32],
                state: worst(),
            },
        ] {
            let packet = MemberPacket {
                message,
                mac: [5; 32],
            };
            let bytes = packet.encode().unwrap();
            let expected_size = match &packet.message {
                // Header6 + room16 + identity(2+256+16+32) + counters24
                // + name(2+256) + flags/tags2 + stream57 + MAC32 = 701.
                MemberMessage::State(_) => 701,
                MemberMessage::Challenge(_) => 706,
                // The response adds receiver session16 + nonce32, exactly48.
                MemberMessage::Response { .. } => 749,
            };
            assert_eq!(bytes.len(), expected_size);
            assert!(bytes.len() <= MAX_MEMBER_DATAGRAM_BYTES);
            assert!(MemberPacket::decode(&bytes).unwrap() == packet);
            for end in 0..bytes.len() {
                assert!(MemberPacket::decode(&bytes[..end]).is_err());
            }
            let mut trailing = bytes.clone();
            trailing.push(0);
            assert!(MemberPacket::decode(&trailing).is_err());
        }
    }
    #[test]
    fn strict_field_and_version_bounds() {
        let mut e = worst();
        e.identity.peer_id.push('p');
        assert!(MemberPacket {
            message: MemberMessage::State(e),
            mac: [0; 32]
        }
        .encode()
        .is_err());
        let mut e = worst();
        e.state.display_name = "bad\nname".into();
        assert!(e.state.validate().is_err());
        let mut e = worst();
        e.state
            .active_stream
            .as_mut()
            .unwrap()
            .metadata
            .codec
            .push('c');
        assert!(e.state.validate().is_err());
        let mut bytes = MemberPacket {
            message: MemberMessage::State(worst()),
            mac: [0; 32],
        }
        .encode()
        .unwrap();
        bytes[4] = 1;
        assert!(is_v2_packet(&bytes));
        assert!(MemberPacket::decode(&bytes).is_err());
        assert!(MemberPacket::decode(&vec![0; 1201]).is_err());
    }
}
