//! Versioned stereo game-audio framing. Authentication and native Opus parsing
//! are separate admission checks performed by the room and audio owners.
use crate::media::MEDIA_PROTO_VERSION;
use crate::{MediaFlags, MediaPacketHeader, MediaPacketType};

pub const GAME_AUDIO_STREAM_ID: u8 = 3;
pub const GAME_AUDIO_PROFILE_VERSION: u8 = 1;
pub const GAME_AUDIO_PREFIX_LEN: usize = 25;
pub const GAME_AUDIO_MAX_OPUS_BYTES: usize = 999;
pub const GAME_AUDIO_MAX_BODY_BYTES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid stereo game-audio framing")]
pub struct GameAudioPacketError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameAudioPayloadRef<'a> {
    pub member_session_id: [u8; 16],
    pub share_generation: u64,
    pub opus: &'a [u8],
}

impl<'a> GameAudioPayloadRef<'a> {
    pub fn parse(header: &MediaPacketHeader, body: &'a [u8]) -> Result<Self, GameAudioPacketError> {
        if header.version != MEDIA_PROTO_VERSION
            || header.packet_type != MediaPacketType::GameAudio
            || header.flags.bits() != 0
            || header.stream_id != GAME_AUDIO_STREAM_ID
            || header.frag_index != 0
            || header.frag_count != 1
            || header.packet_seq != header.frame_id as u16
            || usize::from(header.payload_len) != body.len()
            || !(GAME_AUDIO_PREFIX_LEN + 1..=GAME_AUDIO_MAX_BODY_BYTES).contains(&body.len())
            || body[0] != GAME_AUDIO_PROFILE_VERSION
        {
            return Err(GameAudioPacketError);
        }
        let member_session_id = body[1..17].try_into().map_err(|_| GameAudioPacketError)?;
        let share_generation =
            u64::from_be_bytes(body[17..25].try_into().map_err(|_| GameAudioPacketError)?);
        if share_generation == 0 {
            return Err(GameAudioPacketError);
        }
        Ok(Self {
            member_session_id,
            share_generation,
            opus: &body[GAME_AUDIO_PREFIX_LEN..],
        })
    }

    /// Does not confer authority: the receiver compares both identities against
    /// authenticated fresh member state before admitting the original packet.
    pub fn encode(
        &self,
        frame_id: u32,
        timestamp: u32,
    ) -> Result<(MediaPacketHeader, Vec<u8>), GameAudioPacketError> {
        if self.share_generation == 0
            || self.opus.is_empty()
            || self.opus.len() > GAME_AUDIO_MAX_OPUS_BYTES
        {
            return Err(GameAudioPacketError);
        }
        let mut body = Vec::with_capacity(GAME_AUDIO_PREFIX_LEN + self.opus.len());
        body.push(GAME_AUDIO_PROFILE_VERSION);
        body.extend_from_slice(&self.member_session_id);
        body.extend_from_slice(&self.share_generation.to_be_bytes());
        body.extend_from_slice(self.opus);
        Ok((
            MediaPacketHeader {
                version: MEDIA_PROTO_VERSION,
                packet_type: MediaPacketType::GameAudio,
                flags: MediaFlags::default(),
                stream_id: GAME_AUDIO_STREAM_ID,
                packet_seq: frame_id as u16,
                frame_id,
                timestamp,
                frag_index: 0,
                frag_count: 1,
                payload_len: body.len() as u16,
            },
            body,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_game_audio_body_preserves_session_generation_and_wrapping_clock() {
        for size in [1, GAME_AUDIO_MAX_OPUS_BYTES] {
            let opus = vec![0x55; size];
            let packet = GameAudioPayloadRef {
                member_session_id: [0xab; 16],
                share_generation: u64::MAX,
                opus: &opus,
            };
            for frame_id in [0, 65_536, u32::MAX] {
                let (header, body) = packet.encode(frame_id, u32::MAX).unwrap();
                assert_eq!(body.len(), GAME_AUDIO_PREFIX_LEN + size);
                assert_eq!(header.packet_seq, frame_id as u16);
                assert_eq!(header.timestamp, u32::MAX);
                assert_eq!(GameAudioPayloadRef::parse(&header, &body).unwrap(), packet);
            }
        }
    }

    #[test]
    fn game_audio_rejects_oversize_truncated_and_noncanonical_headers() {
        let packet = GameAudioPayloadRef {
            member_session_id: [1; 16],
            share_generation: 1,
            opus: &[0x55],
        };
        let (header, body) = packet.encode(7, 960).unwrap();
        for len in 0..body.len() {
            assert!(GameAudioPayloadRef::parse(&header, &body[..len]).is_err());
        }
        let mut variants = [header; 9];
        variants[0].version = 0;
        variants[1].packet_type = MediaPacketType::Voice;
        variants[2].flags = MediaFlags::new(MediaFlags::KEY_FRAME);
        variants[3].stream_id = 1;
        variants[4].frag_index = 1;
        variants[5].frag_count = 2;
        variants[6].packet_seq = 8;
        variants[7].payload_len += 1;
        variants[8].frame_id = 8;
        for invalid in variants {
            assert!(GameAudioPayloadRef::parse(&invalid, &body).is_err());
        }
        let mut invalid = body.clone();
        invalid[0] = 2;
        assert!(GameAudioPayloadRef::parse(&header, &invalid).is_err());
        invalid = body;
        invalid[17..25].fill(0);
        assert!(GameAudioPayloadRef::parse(&header, &invalid).is_err());
        for size in [0, 1000] {
            let opus = vec![0; size];
            assert!(GameAudioPayloadRef {
                opus: &opus,
                ..packet
            }
            .encode(0, 0)
            .is_err());
            let mut body = vec![0; GAME_AUDIO_PREFIX_LEN + size];
            body[0] = 1;
            body[24] = 1;
            let mut header = header;
            header.payload_len = body.len() as u16;
            assert!(GameAudioPayloadRef::parse(&header, &body).is_err());
        }
    }
}
