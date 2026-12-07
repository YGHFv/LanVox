//! Canonical, bounded LVSF v2 routing envelopes. Authentication is separate from
//! caller-owned provision/source checks, wall-clock checks and replay admission.
//! Never log packets, keys or their encoded bytes. Data payloads stay borrowed.
use std::net::{Ipv4Addr, SocketAddrV4};

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::{ticket::TICKET_VERSION, NetworkMode, RoomTicket};

pub const RELAY_VERSION: u8 = 2;
pub const RELAY_HEADER_BYTES: usize = 88;
pub const RELAY_MAC_BYTES: usize = 32;
pub const RELAY_MAX_INNER_BYTES: usize = 1200;
pub const RELAY_MAX_OUTER_BYTES: usize = 1232;
pub const RELAY_FRAGMENT_BYTES: usize = 1088;
pub const RELAY_MAX_PEERS: usize = 64;
pub const RELAY_REPLAY_BITS: usize = 4096;
pub type RelayClientId = [u8; 16];
pub type RelayEpoch = [u8; 16];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RelayError {
    #[error("invalid relay encoding or field")]
    Encoding,
    #[error("invalid relay authentication or key context")]
    Authentication,
    /// Duplicate, zero or too-old sequence: drop without resetting the session.
    #[error("relay packet duplicate or outside replay window")]
    Replay,
    /// Forward jump exceeds the bounded continuity window: rejoin required.
    #[error("relay forward sequence gap requires rejoin")]
    SequenceGap,
    #[error("relay packet outside wall-clock validity window")]
    Clock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RelayKind {
    Join = 1,
    Cookie = 2,
    JoinConfirm = 3,
    JoinAck = 4,
    JoinReject = 5,
    SnapshotPage = 6,
    Data = 7,
    Keepalive = 8,
    KeepaliveAck = 9,
    Leave = 10,
}
impl RelayKind {
    pub fn sequence_space(self) -> Option<RelaySequenceSpace> {
        match self {
            Self::Join | Self::Cookie | Self::JoinConfirm | Self::JoinAck | Self::JoinReject => {
                None
            }
            Self::Data => Some(RelaySequenceSpace::Data),
            _ => Some(RelaySequenceSpace::Control),
        }
    }
    fn allows(self, direction: RelayDirection) -> bool {
        match self {
            Self::Data => true,
            Self::Join | Self::JoinConfirm | Self::Keepalive | Self::Leave => {
                direction == RelayDirection::Client
            }
            _ => direction == RelayDirection::Server,
        }
    }
}
impl TryFrom<u8> for RelayKind {
    type Error = RelayError;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Ok(match value {
            1 => Self::Join,
            2 => Self::Cookie,
            3 => Self::JoinConfirm,
            4 => Self::JoinAck,
            5 => Self::JoinReject,
            6 => Self::SnapshotPage,
            7 => Self::Data,
            8 => Self::Keepalive,
            9 => Self::KeepaliveAck,
            10 => Self::Leave,
            _ => return Err(RelayError::Encoding),
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RelaySequenceSpace {
    Control = 0,
    Data = 1,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayDirection {
    Client,
    Server,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RelayRejectCode {
    Full = 1,
    ProvisionChanged = 2,
    Conflict = 3,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RelayHeader {
    pub room_id: [u8; 16],
    pub epoch: RelayEpoch,
    pub client_nonce: [u8; 32],
    pub sequence: u64,
    pub issued_at_ms: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayPeer {
    pub client_id: RelayClientId,
    pub virtual_ip: Ipv4Addr,
}
#[derive(Clone, PartialEq, Eq)]
pub struct RelayData<'a> {
    pub source: SocketAddrV4,
    pub target: SocketAddrV4,
    pub datagram_id: u64,
    pub fragment_index: u8,
    pub fragment_count: u8,
    pub total_len: u16,
    pub payload: &'a [u8],
}
#[derive(Clone, PartialEq, Eq)]
pub enum RelayBody<'a> {
    Join {
        client_id: RelayClientId,
    },
    Cookie {
        client_id: RelayClientId,
        expires_at_ms: u64,
        cookie: [u8; 32],
    },
    JoinConfirm {
        client_id: RelayClientId,
        expires_at_ms: u64,
        cookie: [u8; 32],
    },
    JoinAck {
        client_id: RelayClientId,
        virtual_ip: Ipv4Addr,
        revision: u64,
    },
    JoinReject(RelayRejectCode),
    SnapshotPage {
        revision: u64,
        index: u8,
        count: u8,
        peers: Vec<RelayPeer>,
    },
    Data(RelayData<'a>),
    Keepalive {
        installed_revision: u64,
    },
    KeepaliveAck {
        request_sequence: u64,
    },
    Leave,
}
impl RelayBody<'_> {
    pub fn kind(&self) -> RelayKind {
        match self {
            Self::Join { .. } => RelayKind::Join,
            Self::Cookie { .. } => RelayKind::Cookie,
            Self::JoinConfirm { .. } => RelayKind::JoinConfirm,
            Self::JoinAck { .. } => RelayKind::JoinAck,
            Self::JoinReject(_) => RelayKind::JoinReject,
            Self::SnapshotPage { .. } => RelayKind::SnapshotPage,
            Self::Data(_) => RelayKind::Data,
            Self::Keepalive { .. } => RelayKind::Keepalive,
            Self::KeepaliveAck { .. } => RelayKind::KeepaliveAck,
            Self::Leave => RelayKind::Leave,
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
pub struct RelayPacket<'a> {
    pub header: RelayHeader,
    pub body: RelayBody<'a>,
}

/// Root is relay-domain-only, not the room master key. No Debug or serde.
#[derive(Clone)]
pub struct RelayKeys {
    room_id: [u8; 16],
    root: [u8; 32],
    session: Option<(RelayEpoch, [u8; 32])>,
}
impl RelayKeys {
    pub fn bootstrap(ticket: &RoomTicket) -> Result<Self, RelayError> {
        if ticket.mode != NetworkMode::Docker || ticket.version != TICKET_VERSION {
            return Err(RelayError::Authentication);
        }
        let mut root = [0; 32];
        Hkdf::<Sha256>::new(Some(&ticket.room_id), &ticket.master_secret)
            .expand(b"lanvox/relay/v2/root", &mut root)
            .map_err(|_| RelayError::Authentication)?;
        Ok(Self::from_relay_root(ticket.room_id, root))
    }
    pub fn from_relay_root(room_id: [u8; 16], root: [u8; 32]) -> Self {
        Self {
            room_id,
            root,
            session: None,
        }
    }
    pub fn relay_root(&self) -> [u8; 32] {
        self.root
    }
    pub fn session(&self, epoch: RelayEpoch, nonce: [u8; 32]) -> Result<Self, RelayError> {
        if epoch == [0; 16] || nonce == [0; 32] {
            return Err(RelayError::Authentication);
        }
        Ok(Self {
            room_id: self.room_id,
            root: self.root,
            session: Some((epoch, nonce)),
        })
    }
    fn authenticator(
        &self,
        header: &RelayHeader,
        kind: RelayKind,
        dir: RelayDirection,
    ) -> Result<Hmac<Sha256>, RelayError> {
        if header.room_id != self.room_id || !kind.allows(dir) {
            return Err(RelayError::Authentication);
        }
        let mut domain = Vec::with_capacity(80);
        if let Some(space) = kind.sequence_space() {
            if self.session != Some((header.epoch, header.client_nonce)) {
                return Err(RelayError::Authentication);
            }
            domain.extend_from_slice(match dir {
                RelayDirection::Client => b"lanvox/relay/v2/client",
                RelayDirection::Server => b"lanvox/relay/v2/server",
            });
            domain.extend_from_slice(&header.epoch);
            domain.extend_from_slice(&header.client_nonce);
            domain.push(space as u8);
        } else {
            if self.session.is_some() {
                return Err(RelayError::Authentication);
            }
            domain.extend_from_slice(match dir {
                RelayDirection::Client => b"lanvox/relay/v2/join".as_slice(),
                RelayDirection::Server => b"lanvox/relay/v2/join-reply".as_slice(),
            });
        }
        let mut key = [0; 32];
        Hkdf::<Sha256>::new(Some(&self.room_id), &self.root)
            .expand(&domain, &mut key)
            .map_err(|_| RelayError::Authentication)?;
        let mut mac =
            Hmac::<Sha256>::new_from_slice(&key).map_err(|_| RelayError::Authentication)?;
        mac.update(&domain);
        Ok(mac)
    }
}

pub fn relay_peer_id(client_id: RelayClientId) -> String {
    let mut value = String::with_capacity(35);
    value.push_str("dk-");
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in client_id {
        value.push(HEX[(byte >> 4) as usize] as char);
        value.push(HEX[(byte & 15) as usize] as char);
    }
    value
}
pub fn validate_relay_timestamp(issued_at_ms: u64, now_ms: u64) -> Result<(), RelayError> {
    if issued_at_ms.abs_diff(now_ms) <= 30_000 {
        Ok(())
    } else {
        Err(RelayError::Clock)
    }
}

fn valid_ip(ip: Ipv4Addr) -> bool {
    let value = u32::from(ip);
    (u32::from(Ipv4Addr::new(100, 64, 0, 1))..=u32::from(Ipv4Addr::new(100, 127, 255, 254)))
        .contains(&value)
}
fn valid_port(port: u16) -> bool {
    matches!(port, 19443 | 19444)
}
fn validate_header(header: &RelayHeader, kind: RelayKind) -> Result<(), RelayError> {
    if header.client_nonce == [0; 32]
        || (kind == RelayKind::Join && header.epoch != [0; 16])
        || (kind != RelayKind::Join && header.epoch == [0; 16])
        || (kind.sequence_space().is_none() && header.sequence != 0)
        || (kind.sequence_space().is_some() && header.sequence == 0)
    {
        return Err(RelayError::Encoding);
    }
    Ok(())
}

/// Unauthenticated fixed header for bounded provision/key lookup only. No trust,
/// wall-clock/replay update or allocation follows from a successful peek.
pub fn peek_relay_header(bytes: &[u8]) -> Result<(RelayHeader, RelayKind), RelayError> {
    if bytes.len() < RELAY_HEADER_BYTES + RELAY_MAC_BYTES
        || bytes.len() > RELAY_MAX_OUTER_BYTES
        || &bytes[..4] != b"LVSF"
        || bytes[4] != RELAY_VERSION
    {
        return Err(RelayError::Encoding);
    }
    let kind = RelayKind::try_from(bytes[5])?;
    let length = usize::from(u16::from_be_bytes([bytes[86], bytes[87]]));
    if bytes.len() != RELAY_HEADER_BYTES + length + RELAY_MAC_BYTES {
        return Err(RelayError::Encoding);
    }
    let header = RelayHeader {
        room_id: bytes[6..22].try_into().map_err(|_| RelayError::Encoding)?,
        epoch: bytes[22..38].try_into().map_err(|_| RelayError::Encoding)?,
        client_nonce: bytes[38..70].try_into().map_err(|_| RelayError::Encoding)?,
        sequence: u64::from_be_bytes(bytes[70..78].try_into().map_err(|_| RelayError::Encoding)?),
        issued_at_ms: u64::from_be_bytes(
            bytes[78..86].try_into().map_err(|_| RelayError::Encoding)?,
        ),
    };
    validate_header(&header, kind)?;
    Ok((header, kind))
}

impl<'a> RelayPacket<'a> {
    pub fn encode_authenticated(
        &self,
        keys: &RelayKeys,
        dir: RelayDirection,
    ) -> Result<Vec<u8>, RelayError> {
        let kind = self.body.kind();
        validate_header(&self.header, kind)?;
        let mut mac = keys.authenticator(&self.header, kind, dir)?;
        let mut bytes = Vec::with_capacity(RELAY_MAX_OUTER_BYTES);
        bytes.extend_from_slice(b"LVSF");
        bytes.push(RELAY_VERSION);
        bytes.push(kind as u8);
        bytes.extend_from_slice(&self.header.room_id);
        bytes.extend_from_slice(&self.header.epoch);
        bytes.extend_from_slice(&self.header.client_nonce);
        bytes.extend_from_slice(&self.header.sequence.to_be_bytes());
        bytes.extend_from_slice(&self.header.issued_at_ms.to_be_bytes());
        bytes.extend_from_slice(&[0; 2]);
        encode_body(&self.body, &mut bytes)?;
        let length = bytes.len() - RELAY_HEADER_BYTES;
        if bytes.len() + RELAY_MAC_BYTES > RELAY_MAX_OUTER_BYTES {
            return Err(RelayError::Encoding);
        }
        bytes[86..88].copy_from_slice(&(length as u16).to_be_bytes());
        mac.update(&bytes);
        bytes.extend_from_slice(&mac.finalize().into_bytes());
        Ok(bytes)
    }
    pub fn decode_authenticated(
        bytes: &'a [u8],
        keys: &RelayKeys,
        dir: RelayDirection,
    ) -> Result<Self, RelayError> {
        let (header, kind) = peek_relay_header(bytes)?;
        let end = bytes.len() - RELAY_MAC_BYTES;
        let mut mac = keys.authenticator(&header, kind, dir)?;
        mac.update(&bytes[..end]);
        mac.verify_slice(&bytes[end..])
            .map_err(|_| RelayError::Authentication)?;
        let body = decode_body(kind, &bytes[RELAY_HEADER_BYTES..end])?;
        Ok(Self { header, body })
    }
}

fn validate_data(data: &RelayData<'_>) -> Result<(), RelayError> {
    let total = usize::from(data.total_len);
    if total == 0
        || total > RELAY_MAX_INNER_BYTES
        || data.datagram_id == 0
        || !valid_ip(*data.source.ip())
        || !valid_ip(*data.target.ip())
        || data.source.ip() == data.target.ip()
        || !valid_port(data.source.port())
        || !valid_port(data.target.port())
        || usize::from(data.fragment_count) != total.div_ceil(RELAY_FRAGMENT_BYTES)
        || data.fragment_index >= data.fragment_count
    {
        return Err(RelayError::Encoding);
    }
    let offset = usize::from(data.fragment_index) * RELAY_FRAGMENT_BYTES;
    if data.payload.len() != (total - offset).min(RELAY_FRAGMENT_BYTES) {
        return Err(RelayError::Encoding);
    }
    Ok(())
}
fn validate_page(
    revision: u64,
    index: u8,
    count: u8,
    peers: &[RelayPeer],
) -> Result<(), RelayError> {
    if revision == 0
        || !(1..=2).contains(&count)
        || index >= count
        || peers.is_empty()
        || peers.len() > 32
        || (count == 2 && index == 0 && peers.len() != 32)
        || peers.iter().any(|p| !valid_ip(p.virtual_ip))
        || peers.windows(2).any(|p| p[0].client_id >= p[1].client_id)
        || peers.iter().enumerate().any(|(i, p)| {
            peers[..i]
                .iter()
                .any(|prev| prev.virtual_ip == p.virtual_ip)
        })
    {
        return Err(RelayError::Encoding);
    }
    Ok(())
}
fn encode_body(body: &RelayBody<'_>, bytes: &mut Vec<u8>) -> Result<(), RelayError> {
    match body {
        RelayBody::Join { client_id } => {
            bytes.extend_from_slice(client_id);
            bytes.extend_from_slice(&(RELAY_MAX_INNER_BYTES as u16).to_be_bytes());
            bytes.extend_from_slice(&[0; 38]);
        }
        RelayBody::Cookie {
            client_id,
            expires_at_ms,
            cookie,
        }
        | RelayBody::JoinConfirm {
            client_id,
            expires_at_ms,
            cookie,
        } => {
            bytes.extend_from_slice(client_id);
            bytes.extend_from_slice(&expires_at_ms.to_be_bytes());
            bytes.extend_from_slice(cookie);
        }
        RelayBody::JoinAck {
            client_id,
            virtual_ip,
            revision,
        } => {
            if !valid_ip(*virtual_ip) || *revision == 0 {
                return Err(RelayError::Encoding);
            }
            bytes.extend_from_slice(client_id);
            bytes.extend_from_slice(&virtual_ip.octets());
            bytes.extend_from_slice(&revision.to_be_bytes());
            bytes.extend_from_slice(&(RELAY_MAX_INNER_BYTES as u16).to_be_bytes());
        }
        RelayBody::JoinReject(code) => bytes.push(*code as u8),
        RelayBody::SnapshotPage {
            revision,
            index,
            count,
            peers,
        } => {
            validate_page(*revision, *index, *count, peers)?;
            bytes.extend_from_slice(&revision.to_be_bytes());
            bytes.extend_from_slice(&[*index, *count, peers.len() as u8]);
            for peer in peers {
                bytes.extend_from_slice(&peer.client_id);
                bytes.extend_from_slice(&peer.virtual_ip.octets());
            }
        }
        RelayBody::Data(data) => {
            validate_data(data)?;
            bytes.extend_from_slice(&data.source.ip().octets());
            bytes.extend_from_slice(&data.target.ip().octets());
            bytes.extend_from_slice(&data.source.port().to_be_bytes());
            bytes.extend_from_slice(&data.target.port().to_be_bytes());
            bytes.extend_from_slice(&data.datagram_id.to_be_bytes());
            bytes.extend_from_slice(&[data.fragment_index, data.fragment_count]);
            bytes.extend_from_slice(&data.total_len.to_be_bytes());
            bytes.extend_from_slice(data.payload);
        }
        RelayBody::Keepalive { installed_revision } => {
            bytes.extend_from_slice(&installed_revision.to_be_bytes())
        }
        RelayBody::KeepaliveAck { request_sequence } => {
            if *request_sequence == 0 {
                return Err(RelayError::Encoding);
            }
            bytes.extend_from_slice(&request_sequence.to_be_bytes());
        }
        RelayBody::Leave => (),
    }
    Ok(())
}
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], RelayError> {
        if self.0.len() < n {
            return Err(RelayError::Encoding);
        }
        let (part, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(part)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], RelayError> {
        self.take(N)?.try_into().map_err(|_| RelayError::Encoding)
    }
    fn u8(&mut self) -> Result<u8, RelayError> {
        Ok(self.array::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16, RelayError> {
        Ok(u16::from_be_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64, RelayError> {
        Ok(u64::from_be_bytes(self.array()?))
    }
    fn ip(&mut self) -> Result<Ipv4Addr, RelayError> {
        Ok(Ipv4Addr::from(self.array::<4>()?))
    }
}
fn decode_body(kind: RelayKind, bytes: &[u8]) -> Result<RelayBody<'_>, RelayError> {
    let mut reader = Reader(bytes);
    let body = match kind {
        RelayKind::Join => {
            let client_id = reader.array()?;
            if usize::from(reader.u16()?) != RELAY_MAX_INNER_BYTES || reader.take(38)? != [0; 38] {
                return Err(RelayError::Encoding);
            }
            RelayBody::Join { client_id }
        }
        RelayKind::Cookie | RelayKind::JoinConfirm => {
            let client_id = reader.array()?;
            let expires_at_ms = reader.u64()?;
            let cookie = reader.array()?;
            if kind == RelayKind::Cookie {
                RelayBody::Cookie {
                    client_id,
                    expires_at_ms,
                    cookie,
                }
            } else {
                RelayBody::JoinConfirm {
                    client_id,
                    expires_at_ms,
                    cookie,
                }
            }
        }
        RelayKind::JoinAck => {
            let client_id = reader.array()?;
            let virtual_ip = reader.ip()?;
            let revision = reader.u64()?;
            if !valid_ip(virtual_ip)
                || revision == 0
                || usize::from(reader.u16()?) != RELAY_MAX_INNER_BYTES
            {
                return Err(RelayError::Encoding);
            }
            RelayBody::JoinAck {
                client_id,
                virtual_ip,
                revision,
            }
        }
        RelayKind::JoinReject => RelayBody::JoinReject(match reader.u8()? {
            1 => RelayRejectCode::Full,
            2 => RelayRejectCode::ProvisionChanged,
            3 => RelayRejectCode::Conflict,
            _ => return Err(RelayError::Encoding),
        }),
        RelayKind::SnapshotPage => {
            let revision = reader.u64()?;
            let index = reader.u8()?;
            let count = reader.u8()?;
            let length = usize::from(reader.u8()?);
            if length == 0 || length > 32 || reader.0.len() != length * 20 {
                return Err(RelayError::Encoding);
            }
            let mut peers = Vec::with_capacity(length);
            for _ in 0..length {
                peers.push(RelayPeer {
                    client_id: reader.array()?,
                    virtual_ip: reader.ip()?,
                });
            }
            validate_page(revision, index, count, &peers)?;
            RelayBody::SnapshotPage {
                revision,
                index,
                count,
                peers,
            }
        }
        RelayKind::Data => {
            let source = reader.ip()?;
            let target = reader.ip()?;
            let source_port = reader.u16()?;
            let target_port = reader.u16()?;
            let datagram_id = reader.u64()?;
            let fragment_index = reader.u8()?;
            let fragment_count = reader.u8()?;
            let total_len = reader.u16()?;
            let payload = reader.take(reader.0.len())?;
            let data = RelayData {
                source: SocketAddrV4::new(source, source_port),
                target: SocketAddrV4::new(target, target_port),
                datagram_id,
                fragment_index,
                fragment_count,
                total_len,
                payload,
            };
            validate_data(&data)?;
            RelayBody::Data(data)
        }
        RelayKind::Keepalive => RelayBody::Keepalive {
            installed_revision: reader.u64()?,
        },
        RelayKind::KeepaliveAck => {
            let request_sequence = reader.u64()?;
            if request_sequence == 0 {
                return Err(RelayError::Encoding);
            }
            RelayBody::KeepaliveAck { request_sequence }
        }
        RelayKind::Leave => RelayBody::Leave,
    };
    if !reader.0.is_empty() {
        return Err(RelayError::Encoding);
    }
    Ok(body)
}

/// Separate one window per direction AND per Control/Data sequence space.
/// Authentication, timestamp, source/provision/body semantics precede accept.
#[derive(Clone)]
pub struct RelayReplayWindow {
    highest: u64,
    seen: [u64; RELAY_REPLAY_BITS / 64],
}
impl Default for RelayReplayWindow {
    fn default() -> Self {
        Self {
            highest: 0,
            seen: [0; RELAY_REPLAY_BITS / 64],
        }
    }
}
impl RelayReplayWindow {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn accept(&mut self, seq: u64) -> Result<(), RelayError> {
        if seq == 0 {
            return Err(RelayError::Replay);
        }
        if seq > self.highest {
            let distance = seq - self.highest;
            if distance > RELAY_REPLAY_BITS as u64 {
                return Err(RelayError::SequenceGap);
            }
            let shift = distance as usize;
            let words = shift / 64;
            let bits = shift % 64;
            let previous = self.seen;
            for index in 0..self.seen.len() {
                self.seen[index] = if index >= words {
                    previous[index - words] << bits
                } else {
                    0
                };
                if bits != 0 && index > words {
                    self.seen[index] |= previous[index - words - 1] >> (64 - bits);
                }
            }
            self.highest = seq;
            self.seen[0] |= 1;
            Ok(())
        } else {
            let distance = self.highest - seq;
            if distance >= RELAY_REPLAY_BITS as u64 {
                return Err(RelayError::Replay);
            }
            let word = distance as usize / 64;
            let bit = 1_u64 << (distance as usize % 64);
            if self.seen[word] & bit != 0 {
                return Err(RelayError::Replay);
            }
            self.seen[word] |= bit;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> RelayKeys {
        let mut ticket = RoomTicket::generate(NetworkMode::Docker, "relay test");
        ticket.room_id = [1; 16];
        ticket.master_secret = [2; 32];
        RelayKeys::bootstrap(&ticket).unwrap()
    }
    fn header(kind: RelayKind) -> RelayHeader {
        RelayHeader {
            room_id: [1; 16],
            epoch: if kind == RelayKind::Join {
                [0; 16]
            } else {
                [5; 16]
            },
            client_nonce: [4; 32],
            sequence: if kind.sequence_space().is_some() {
                1
            } else {
                0
            },
            issued_at_ms: 1000,
        }
    }
    fn ip(last: u8) -> Ipv4Addr {
        Ipv4Addr::new(100, 64, 0, last)
    }
    fn data(payload: &[u8], index: u8, total_len: u16) -> RelayBody<'_> {
        RelayBody::Data(RelayData {
            source: SocketAddrV4::new(ip(1), 19443),
            target: SocketAddrV4::new(ip(2), 19444),
            datagram_id: 1,
            fragment_index: index,
            fragment_count: usize::from(total_len).div_ceil(RELAY_FRAGMENT_BYTES) as u8,
            total_len,
            payload,
        })
    }
    fn page() -> Vec<RelayPeer> {
        (1..=32)
            .map(|n| RelayPeer {
                client_id: [n; 16],
                virtual_ip: ip(n),
            })
            .collect()
    }
    fn packet(body: RelayBody<'_>) -> RelayPacket<'_> {
        RelayPacket {
            header: header(body.kind()),
            body,
        }
    }
    fn packet_keys(body: &RelayBody<'_>) -> RelayKeys {
        if body.kind().sequence_space().is_some() {
            keys().session([5; 16], [4; 32]).unwrap()
        } else {
            keys()
        }
    }
    fn direction(kind: RelayKind) -> RelayDirection {
        if kind.allows(RelayDirection::Client) {
            RelayDirection::Client
        } else {
            RelayDirection::Server
        }
    }
    // Re-sign intentionally malformed encodings so body checks are exercised
    // independently of the MAC, without providing an unsafe production API.
    fn resign(bytes: &mut [u8], keys: &RelayKeys, dir: RelayDirection) {
        let (header, kind) = peek_relay_header(bytes).unwrap();
        let end = bytes.len() - RELAY_MAC_BYTES;
        let mut mac = keys.authenticator(&header, kind, dir).unwrap();
        mac.update(&bytes[..end]);
        bytes[end..].copy_from_slice(&mac.finalize().into_bytes());
    }
    #[test]
    fn independent_hkdf_hmac_vector_and_bootstrap_context() {
        let keys = keys();
        // Independent Python hashlib/HMAC RFC5869 extract+expand, fixed input:
        // room01/master02/client03/nonce04, Join timestamp1000, zero padding38.
        let hex = |bytes: &[u8]| bytes.iter().map(|v| format!("{v:02x}")).collect::<String>();
        assert_eq!(
            hex(&keys.relay_root()),
            "3eacf9fe7cd6057c23cd331a43da6164cc7e948f0eae2c0ce30a148fa2b197ea"
        );
        let join = packet(RelayBody::Join { client_id: [3; 16] });
        let bytes = join
            .encode_authenticated(&keys, RelayDirection::Client)
            .unwrap();
        assert_eq!(bytes.len(), 176);
        assert_eq!(
            hex(&bytes[144..]),
            "6ec272b5b753d5438fdaed146cb364c404de4d833425838a2caf74806d70317e"
        );
        assert_eq!(
            relay_peer_id([3; 16]),
            "dk-03030303030303030303030303030303"
        );
        let provision = RelayKeys::from_relay_root([1; 16], keys.relay_root());
        assert!(
            RelayPacket::decode_authenticated(&bytes, &provision, RelayDirection::Client).unwrap()
                == join
        );
        assert!(RelayPacket::decode_authenticated(&bytes, &keys, RelayDirection::Server).is_err());
        assert!(RelayPacket::decode_authenticated(
            &bytes,
            &keys.session([5; 16], [4; 32]).unwrap(),
            RelayDirection::Client
        )
        .is_err());
        let mut wrong = RoomTicket::generate(NetworkMode::EasyTier, "wrong");
        assert!(RelayKeys::bootstrap(&wrong).is_err());
        wrong.mode = NetworkMode::Docker;
        wrong.version = 2;
        assert!(RelayKeys::bootstrap(&wrong).is_err());
        assert!(keys.session([0; 16], [4; 32]).is_err());
        assert!(keys.session([5; 16], [0; 32]).is_err());
    }
    #[test]
    fn all_ten_kinds_have_exact_sizes_roundtrip_and_authenticated_every_byte() {
        let full = vec![0xa5; 1088];
        let tail = vec![0xb6; 112];
        let bodies = vec![
            (RelayBody::Join { client_id: [3; 16] }, 176),
            (
                RelayBody::Cookie {
                    client_id: [3; 16],
                    expires_at_ms: 6000,
                    cookie: [6; 32],
                },
                176,
            ),
            (
                RelayBody::JoinConfirm {
                    client_id: [3; 16],
                    expires_at_ms: 6000,
                    cookie: [6; 32],
                },
                176,
            ),
            (
                RelayBody::JoinAck {
                    client_id: [3; 16],
                    virtual_ip: ip(1),
                    revision: 1,
                },
                150,
            ),
            (RelayBody::JoinReject(RelayRejectCode::Full), 121),
            (
                RelayBody::SnapshotPage {
                    revision: 1,
                    index: 0,
                    count: 2,
                    peers: page(),
                },
                771,
            ),
            (data(&full, 0, 1200), 1232),
            (data(&tail, 1, 1200), 256),
            (
                RelayBody::Keepalive {
                    installed_revision: 0,
                },
                128,
            ),
            (
                RelayBody::KeepaliveAck {
                    request_sequence: 1,
                },
                128,
            ),
            (RelayBody::Leave, 120),
        ];
        for (body, expected) in bodies {
            let keys = packet_keys(&body);
            let dir = direction(body.kind());
            let packet = packet(body);
            let bytes = packet.encode_authenticated(&keys, dir).unwrap();
            assert_eq!(bytes.len(), expected);
            assert!(bytes.len() <= RELAY_MAX_OUTER_BYTES);
            let decoded = RelayPacket::decode_authenticated(&bytes, &keys, dir).unwrap();
            assert!(decoded == packet);
            if let RelayBody::Data(data) = decoded.body {
                assert_eq!(
                    data.payload.as_ptr(),
                    bytes[RELAY_HEADER_BYTES + 24..].as_ptr()
                );
            }
            for length in 0..bytes.len() {
                assert!(RelayPacket::decode_authenticated(&bytes[..length], &keys, dir).is_err());
            }
            for index in 0..bytes.len() {
                let mut bad = bytes.clone();
                bad[index] ^= 1;
                assert!(
                    RelayPacket::decode_authenticated(&bad, &keys, dir).is_err(),
                    "accepted byte {index} for kind {}",
                    packet.body.kind() as u8
                );
            }
            let mut trailing = bytes.clone();
            trailing.push(0);
            assert!(RelayPacket::decode_authenticated(&trailing, &keys, dir).is_err());
        }
        assert_eq!(
            RELAY_HEADER_BYTES + RELAY_MAC_BYTES + 24 + RELAY_FRAGMENT_BYTES,
            RELAY_MAX_OUTER_BYTES
        );
        assert_eq!(RELAY_MAX_INNER_BYTES.div_ceil(RELAY_FRAGMENT_BYTES), 2);
    }
    #[test]
    fn keys_bind_direction_sequence_space_room_epoch_and_nonce() {
        let session_keys = keys().session([5; 16], [4; 32]).unwrap();
        let payload = [9; 1];
        let data = packet(data(&payload, 0, 1));
        let bytes = data
            .encode_authenticated(&session_keys, RelayDirection::Client)
            .unwrap();
        assert!(
            RelayPacket::decode_authenticated(&bytes, &session_keys, RelayDirection::Server)
                .is_err()
        );
        for wrong in [
            keys().session([6; 16], [4; 32]).unwrap(),
            keys().session([5; 16], [6; 32]).unwrap(),
            RelayKeys::from_relay_root([2; 16], [2; 32])
                .session([5; 16], [4; 32])
                .unwrap(),
        ] {
            assert!(
                RelayPacket::decode_authenticated(&bytes, &wrong, RelayDirection::Client).is_err()
            );
        }
        assert!(data
            .encode_authenticated(&keys(), RelayDirection::Client)
            .is_err());
        let control = packet(RelayBody::Keepalive {
            installed_revision: 0,
        });
        let mut data_auth = session_keys
            .authenticator(&data.header, RelayKind::Data, RelayDirection::Client)
            .unwrap();
        let mut control_auth = session_keys
            .authenticator(
                &control.header,
                RelayKind::Keepalive,
                RelayDirection::Client,
            )
            .unwrap();
        data_auth.update(b"identical");
        control_auth.update(b"identical");
        assert_ne!(
            data_auth.finalize().into_bytes(),
            control_auth.finalize().into_bytes()
        );
        assert_eq!(
            RelayKind::Data.sequence_space(),
            Some(RelaySequenceSpace::Data)
        );
        assert_eq!(
            RelayKind::SnapshotPage.sequence_space(),
            Some(RelaySequenceSpace::Control)
        );
        assert_eq!(RelayKind::JoinAck.sequence_space(), None);
    }
    #[test]
    fn canonical_padding_ports_fragments_and_snapshot_bounds_reject_even_with_valid_mac() {
        let join = packet(RelayBody::Join { client_id: [3; 16] });
        let bootstrap = keys();
        let mut bytes = join
            .encode_authenticated(&bootstrap, RelayDirection::Client)
            .unwrap();
        bytes[RELAY_HEADER_BYTES + 18] = 1;
        resign(&mut bytes, &bootstrap, RelayDirection::Client);
        assert!(matches!(
            RelayPacket::decode_authenticated(&bytes, &bootstrap, RelayDirection::Client),
            Err(RelayError::Encoding)
        ));
        let keys = bootstrap.session([5; 16], [4; 32]).unwrap();
        let payload = [7; 1088];
        let valid = packet(data(&payload, 0, 1200))
            .encode_authenticated(&keys, RelayDirection::Client)
            .unwrap();
        for (offset, value) in [(8, 0), (9, 0), (20, 1), (21, 1), (22, 0), (23, 0)] {
            let mut bad = valid.clone();
            bad[RELAY_HEADER_BYTES + offset] = value;
            resign(&mut bad, &keys, RelayDirection::Client);
            assert!(
                RelayPacket::decode_authenticated(&bad, &keys, RelayDirection::Client).is_err()
            );
        }
        for total in [0, 1201, u16::MAX] {
            assert!(packet(data(&payload, 0, total))
                .encode_authenticated(&keys, RelayDirection::Client)
                .is_err());
        }
        for size in [1, 1087, 1089, 1200] {
            let wrong = vec![1; size];
            assert!(packet(data(&wrong, 0, 1200))
                .encode_authenticated(&keys, RelayDirection::Client)
                .is_err());
        }
        let snapshot = |peers, index, count| {
            packet(RelayBody::SnapshotPage {
                revision: 1,
                index,
                count,
                peers,
            })
        };
        let mut duplicate = page();
        duplicate[1].virtual_ip = duplicate[0].virtual_ip;
        let mut unsorted = page();
        unsorted.swap(0, 1);
        for peers in [
            vec![],
            vec![
                RelayPeer {
                    client_id: [1; 16],
                    virtual_ip: ip(1)
                };
                33
            ],
            duplicate,
            unsorted,
        ] {
            assert!(snapshot(peers, 0, 1)
                .encode_authenticated(&keys, RelayDirection::Server)
                .is_err());
        }
        assert!(snapshot(page(), 2, 2)
            .encode_authenticated(&keys, RelayDirection::Server)
            .is_err());
        assert!(snapshot(page()[..31].to_vec(), 0, 2)
            .encode_authenticated(&keys, RelayDirection::Server)
            .is_err());
        let valid = snapshot(page(), 0, 2)
            .encode_authenticated(&keys, RelayDirection::Server)
            .unwrap();
        let mut invalid = valid;
        invalid[RELAY_HEADER_BYTES + 10] = 255;
        resign(&mut invalid, &keys, RelayDirection::Server);
        assert!(
            RelayPacket::decode_authenticated(&invalid, &keys, RelayDirection::Server).is_err()
        );
    }
    #[test]
    fn replay_windows_preserve_reordered_fragments_and_distinguish_session_gaps() {
        let mut data = RelayReplayWindow::new();
        let mut control = RelayReplayWindow::new();
        assert_eq!(data.accept(0), Err(RelayError::Replay));
        assert_eq!(data.accept(4097), Err(RelayError::SequenceGap));
        assert_eq!(data.accept(2), Ok(()));
        assert_eq!(data.accept(1), Ok(()));
        assert_eq!(data.accept(1), Err(RelayError::Replay));
        // Shifts across word boundaries, bounded reordering and exact edge.
        for seq in [65, 64, 66, 4096, 4095, 3] {
            assert_eq!(data.accept(seq), Ok(()));
        }
        assert_eq!(data.accept(3), Err(RelayError::Replay));
        assert_eq!(data.accept(4097), Ok(()));
        assert_eq!(data.accept(1), Err(RelayError::Replay));
        assert_eq!(data.accept(8193), Ok(())); // maximum permitted forward jump
        assert_eq!(data.accept(12290), Err(RelayError::SequenceGap));
        assert_eq!(data.accept(8192), Ok(())); // failed jump did not mutate highwater
        assert_eq!(control.accept(1), Ok(())); // video cannot displace control
        let mut oracle = std::collections::BTreeSet::new();
        let mut window = RelayReplayWindow::new();
        for base in (1..10_000).step_by(127) {
            for seq in (base..base + 127).rev() {
                let expected = oracle.insert(seq);
                assert_eq!(window.accept(seq).is_ok(), expected);
                assert_eq!(window.accept(seq), Err(RelayError::Replay));
            }
        }
        assert_eq!(window.accept(u64::MAX), Err(RelayError::SequenceGap));
        assert_eq!(window.accept(1), Err(RelayError::Replay));
    }
    #[test]
    fn timestamp_checks_are_explicit_inclusive_and_do_not_overflow() {
        assert_eq!(validate_relay_timestamp(31_000, 1000), Ok(()));
        assert_eq!(validate_relay_timestamp(1000, 31_000), Ok(()));
        assert_eq!(
            validate_relay_timestamp(31_001, 1000),
            Err(RelayError::Clock)
        );
        assert_eq!(
            validate_relay_timestamp(0, u64::MAX),
            Err(RelayError::Clock)
        );
        let packet = packet(RelayBody::Join { client_id: [3; 16] });
        let bytes = packet
            .encode_authenticated(&keys(), RelayDirection::Client)
            .unwrap();
        assert!(RelayPacket::decode_authenticated(&bytes, &keys(), RelayDirection::Client).is_ok());
        // Caller must separately pass local wall clock; codec cannot infer it.
        assert_eq!(
            validate_relay_timestamp(packet.header.issued_at_ms, 31_001),
            Err(RelayError::Clock)
        );
    }
}
