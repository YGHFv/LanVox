use crate::ProtoError;

/// 紧凑媒体包头长度：固定 16 字节
pub const MEDIA_HEADER_LEN: usize = 16;
/// 规避虚拟网二次封装分片的安全 MTU 上限
pub const SAFE_MEDIA_MTU: usize = 1200;
pub const MEDIA_PROTO_VERSION: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MediaPacketType {
    Voice = 0,
    GameAudio = 1,
    Video = 2,
    Fec = 3,
    Feedback = 4,
}

impl TryFrom<u8> for MediaPacketType {
    type Error = ProtoError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Voice),
            1 => Ok(Self::GameAudio),
            2 => Ok(Self::Video),
            3 => Ok(Self::Fec),
            4 => Ok(Self::Feedback),
            other => Err(ProtoError::InvalidPacketType(other)),
        }
    }
}

/// 媒体包头 3-bit 标志位
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MediaFlags(u8);

impl MediaFlags {
    pub const KEY_FRAME: u8 = 0b001;
    pub const END_OF_FRAME: u8 = 0b010;
    pub const E2EE_ENABLED: u8 = 0b100;

    pub const fn new(bits: u8) -> Self {
        Self(bits & 0b111)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn is_key_frame(self) -> bool {
        (self.0 & Self::KEY_FRAME) != 0
    }

    pub const fn is_end_of_frame(self) -> bool {
        (self.0 & Self::END_OF_FRAME) != 0
    }

    pub const fn is_e2ee(self) -> bool {
        (self.0 & Self::E2EE_ENABLED) != 0
    }
}

/// 位于 QUIC Datagram 内部的 16 字节固定媒体包头：
/// - byte 0: [Ver: 2bit | Type: 3bit | Flags: 3bit]
/// - byte 1: Stream ID
/// - byte 2..4: Packet Seq (u16 BE)
/// - byte 4..8: Frame ID (u32 BE)
/// - byte 8..12: Timestamp 90kHz/48kHz (u32 BE)
/// - byte 12: Frag Index
/// - byte 13: Frag Count
/// - byte 14..16: Payload Length (u16 BE)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaPacketHeader {
    pub version: u8,
    pub packet_type: MediaPacketType,
    pub flags: MediaFlags,
    pub stream_id: u8,
    pub packet_seq: u16,
    pub frame_id: u32,
    pub timestamp: u32,
    pub frag_index: u8,
    pub frag_count: u8,
    pub payload_len: u16,
}

impl MediaPacketHeader {
    pub fn encode(&self) -> [u8; MEDIA_HEADER_LEN] {
        let mut out = [0u8; MEDIA_HEADER_LEN];
        let b0 = ((self.version & 0b11) << 6)
            | (((self.packet_type as u8) & 0b111) << 3)
            | (self.flags.bits() & 0b111);
        out[0] = b0;
        out[1] = self.stream_id;
        out[2..4].copy_from_slice(&self.packet_seq.to_be_bytes());
        out[4..8].copy_from_slice(&self.frame_id.to_be_bytes());
        out[8..12].copy_from_slice(&self.timestamp.to_be_bytes());
        out[12] = self.frag_index;
        out[13] = self.frag_count;
        out[14..16].copy_from_slice(&self.payload_len.to_be_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() < MEDIA_HEADER_LEN {
            return Err(ProtoError::BufferTooShort {
                expected: MEDIA_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        let b0 = bytes[0];
        let version = (b0 >> 6) & 0b11;
        if version != MEDIA_PROTO_VERSION {
            return Err(ProtoError::UnsupportedVersion(version));
        }
        let packet_type = MediaPacketType::try_from((b0 >> 3) & 0b111)?;
        let flags = MediaFlags::new(b0 & 0b111);

        Ok(Self {
            version,
            packet_type,
            flags,
            stream_id: bytes[1],
            packet_seq: u16::from_be_bytes([bytes[2], bytes[3]]),
            frame_id: u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            timestamp: u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            frag_index: bytes[12],
            frag_count: bytes[13],
            payload_len: u16::from_be_bytes([bytes[14], bytes[15]]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_header_roundtrip() {
        let hdr = MediaPacketHeader {
            version: MEDIA_PROTO_VERSION,
            packet_type: MediaPacketType::Video,
            flags: MediaFlags::new(MediaFlags::KEY_FRAME | MediaFlags::E2EE_ENABLED),
            stream_id: 7,
            packet_seq: 4096,
            frame_id: 123_456,
            timestamp: 90_000 * 12,
            frag_index: 2,
            frag_count: 5,
            payload_len: 1120,
        };

        let raw = hdr.encode();
        assert_eq!(raw.len(), MEDIA_HEADER_LEN);

        let parsed = MediaPacketHeader::decode(&raw).expect("decode header");
        assert_eq!(hdr, parsed);
        assert!(parsed.flags.is_key_frame());
        assert!(parsed.flags.is_e2ee());
        assert!(!parsed.flags.is_end_of_frame());
    }
}
