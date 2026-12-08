//! LanVox Screen v1: lossless 16x16 RGBA tiles, with pixel-run RLE or raw tiles.
//!
//! All integers are little endian. The 36-byte header is `LVSC`, version (1),
//! codec tag (1), flags (bit 0 = keyframe), tile log2 (4), width/height/frame ID/
//! reference ID (u32 each), capture timestamp (u64 microseconds), dirty count
//! (u32). Each sorted, unique dirty record is tile index (u32), mode (u8, 0 raw,
//! 1 RLE), data length (u16), data. RLE is (nonzero u8 count, RGBA pixel) runs.
//! Keyframes contain every tile and reference themselves; deltas reference the
//! immediately preceding encoded frame. There are no B-frames or decode delay.
//! Transport metadata is checked against this header, not blindly trusted.

use crate::frame_capture::rgba_len;
use crate::{CapturedFrame, EncodedVideoFrame, VideoCodec, VideoError};

const MAGIC: &[u8; 4] = b"LVSC";
const VERSION: u8 = 1;
const CODEC_TAG: u8 = 1;
const TILE: u32 = 16;
const HEADER_LEN: usize = 36;
const RECORD_HEADER_LEN: usize = 7;

/// Hard ceiling before parsing/allocation, including raw 4K tiles and headers.
/// The packetizer's smaller transport ceiling is enforced by the live pipeline.
pub const MAX_SCREEN_CODEC_PAYLOAD_BYTES: usize = 36 * 1024 * 1024;

pub trait VideoEncoder: Send {
    /// `FrameSkipped` is a normal rate-control decision, not an encoding failure.
    /// It must not consume a transport frame ID or advance decoder references.
    /// A pending `force_keyframe` request remains pending until a frame is emitted.
    fn encode(
        &mut self,
        frame: &CapturedFrame,
        force_keyframe: bool,
    ) -> Result<EncodedVideoFrame, VideoError>;

    fn codec(&self) -> VideoCodec;

    /// Hardware encoders can apply rate control here. The lossless software
    /// encoder uses pipeline admission/downscaling rather than changing pixels.
    /// Returning an error must leave the encoder configuration unchanged, so
    /// the pipeline can retain its previous controller and admission budget.
    fn set_target_bitrate_kbps(&mut self, _bitrate_kbps: u32) -> Result<(), VideoError> {
        Ok(())
    }
}

pub trait VideoDecoder: Send {
    fn decode(&mut self, frame: &EncodedVideoFrame) -> Result<CapturedFrame, VideoError>;
    fn codec(&self) -> VideoCodec;
}

#[derive(Debug)]
struct Reference {
    frame_id: u32,
    frame: CapturedFrame,
}

/// Encoder and decoder references are independent, so a single instance may be
/// used for loopback. The default counter advances only on success. A shared
/// timeline reserves unique IDs; failed reservations leave holes and the next
/// successful encode must be a keyframe rather than reference an unsent delta.
#[derive(Debug, Default)]
pub struct LanVoxScreenCodec {
    h264: crate::h264::H264ScreenDecoder,
    next_frame_id: u32,
    timeline: Option<crate::FrameTimeline>,
    encoded_reference: Option<Reference>,
    decoded_reference: Option<Reference>,
}

impl LanVoxScreenCodec {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_frame_timeline(mut self, timeline: crate::FrameTimeline) -> Self {
        self.timeline = Some(timeline);
        self.encoded_reference = None;
        self
    }

    /// Reset references only when starting a new negotiated stream. A PLI/FIR
    /// needs `force_keyframe`, not a frame-ID reset on an existing stream.
    pub fn reset(&mut self) {
        let timeline = self.timeline.clone();
        *self = Self::new();
        self.timeline = timeline;
    }
}

pub(crate) fn video_timestamp(timestamp_us: u64) -> u32 {
    // u128 avoids overflow even for a saturated/very long capturer timeline.
    (u128::from(timestamp_us) * 9 / 100) as u32
}

fn is_newer(id: u32, previous: u32) -> bool {
    let distance = id.wrapping_sub(previous);
    distance != 0 && distance < (1_u32 << 31)
}

struct TileBounds {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

fn tile_bounds(index: u32, width: u32, height: u32) -> TileBounds {
    let across = width.div_ceil(TILE);
    let x = index % across * TILE;
    let y = index / across * TILE;
    TileBounds {
        x: x as usize,
        y: y as usize,
        width: TILE.min(width - x) as usize,
        height: TILE.min(height - y) as usize,
    }
}

fn copy_tile(frame: &CapturedFrame, bounds: &TileBounds, output: &mut Vec<u8>) {
    output.clear();
    for y in bounds.y..bounds.y + bounds.height {
        let offset = (y * frame.width as usize + bounds.x) * 4;
        output.extend_from_slice(&frame.rgba[offset..offset + bounds.width * 4]);
    }
}

fn tile_changed(frame: &CapturedFrame, previous: &CapturedFrame, bounds: &TileBounds) -> bool {
    (bounds.y..bounds.y + bounds.height).any(|y| {
        let offset = (y * frame.width as usize + bounds.x) * 4;
        frame.rgba[offset..offset + bounds.width * 4]
            != previous.rgba[offset..offset + bounds.width * 4]
    })
}

fn rle_encode(raw: &[u8], output: &mut Vec<u8>) {
    output.clear();
    let mut pixels = raw.chunks_exact(4).peekable();
    while let Some(pixel) = pixels.next() {
        let mut count = 1_u8;
        while count < u8::MAX && pixels.peek().is_some_and(|next| *next == pixel) {
            pixels.next();
            count += 1;
        }
        output.push(count);
        output.extend_from_slice(pixel);
    }
}

impl VideoEncoder for LanVoxScreenCodec {
    fn codec(&self) -> VideoCodec {
        VideoCodec::LanVoxScreen
    }

    fn encode(
        &mut self,
        frame: &CapturedFrame,
        force_keyframe: bool,
    ) -> Result<EncodedVideoFrame, VideoError> {
        frame.validate()?;
        if let Some(timeline) = &self.timeline {
            self.next_frame_id = timeline.reserve()?;
            if self
                .encoded_reference
                .as_ref()
                .is_some_and(|previous| previous.frame_id.wrapping_add(1) != self.next_frame_id)
            {
                self.encoded_reference = None;
            }
        }
        let previous = self.encoded_reference.as_ref().filter(|reference| {
            reference.frame.width == frame.width && reference.frame.height == frame.height
        });
        let keyframe = force_keyframe || previous.is_none();
        let reference_id = if keyframe {
            self.next_frame_id
        } else {
            previous.expect("a delta has a reference").frame_id
        };
        let mut payload = Vec::with_capacity(HEADER_LEN);
        payload.extend_from_slice(MAGIC);
        payload.extend_from_slice(&[VERSION, CODEC_TAG, u8::from(keyframe), 4]);
        for value in [frame.width, frame.height, self.next_frame_id, reference_id] {
            payload.extend_from_slice(&value.to_le_bytes());
        }
        payload.extend_from_slice(&frame.timestamp_us.to_le_bytes());
        payload.extend_from_slice(&0_u32.to_le_bytes()); // Patched dirty count.
        let tile_count = frame.width.div_ceil(TILE) * frame.height.div_ceil(TILE);
        let mut dirty_count = 0_u32;
        let mut raw = Vec::with_capacity(TILE as usize * TILE as usize * 4);
        let mut rle = Vec::with_capacity(TILE as usize * TILE as usize * 5);
        for index in 0..tile_count {
            let bounds = tile_bounds(index, frame.width, frame.height);
            if !keyframe
                && !tile_changed(
                    frame,
                    &previous.expect("a delta has a reference").frame,
                    &bounds,
                )
            {
                continue;
            }
            copy_tile(frame, &bounds, &mut raw);
            rle_encode(&raw, &mut rle);
            let compressed = rle.len() < raw.len();
            let data = if compressed { &rle } else { &raw };
            if payload.len() + RECORD_HEADER_LEN + data.len() > MAX_SCREEN_CODEC_PAYLOAD_BYTES {
                if self.timeline.is_some() {
                    self.encoded_reference = None;
                }
                return Err(VideoError::InvalidEncodedFrame(
                    "encoded payload exceeds size limit",
                ));
            }
            payload.extend_from_slice(&index.to_le_bytes());
            payload.push(u8::from(compressed));
            payload.extend_from_slice(&(data.len() as u16).to_le_bytes());
            payload.extend_from_slice(data);
            dirty_count += 1;
        }
        payload[32..36].copy_from_slice(&dirty_count.to_le_bytes());
        let encoded = EncodedVideoFrame {
            frame_id: self.next_frame_id,
            timestamp: video_timestamp(frame.timestamp_us),
            codec: VideoCodec::LanVoxScreen,
            keyframe,
            payload,
        };
        self.encoded_reference = Some(Reference {
            frame_id: self.next_frame_id,
            frame: frame.clone(),
        });
        self.next_frame_id = self.next_frame_id.wrapping_add(1);
        Ok(encoded)
    }
}

struct Reader<'a> {
    remaining: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], VideoError> {
        if count > self.remaining.len() {
            return Err(VideoError::InvalidEncodedFrame(
                "truncated screen codec payload",
            ));
        }
        let (value, remaining) = self.remaining.split_at(count);
        self.remaining = remaining;
        Ok(value)
    }

    fn u8(&mut self) -> Result<u8, VideoError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, VideoError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, VideoError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn u64(&mut self) -> Result<u64, VideoError> {
        let bytes = self.take(8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }
}

fn decode_tile(mode: u8, data: &[u8], expected: usize) -> Result<Vec<u8>, VideoError> {
    match mode {
        0 if data.len() == expected => Ok(data.to_vec()),
        1 if !data.is_empty() && data.len().is_multiple_of(5) => {
            let mut raw = Vec::with_capacity(expected);
            for run in data.chunks_exact(5) {
                let count = usize::from(run[0]);
                if count == 0 || raw.len() + count * 4 > expected {
                    return Err(VideoError::InvalidEncodedFrame("invalid tile RLE run"));
                }
                for _ in 0..count {
                    raw.extend_from_slice(&run[1..5]);
                }
            }
            if raw.len() != expected {
                return Err(VideoError::InvalidEncodedFrame("incomplete tile RLE"));
            }
            Ok(raw)
        }
        _ => Err(VideoError::InvalidEncodedFrame("invalid tile mode/length")),
    }
}

impl VideoDecoder for LanVoxScreenCodec {
    fn codec(&self) -> VideoCodec {
        VideoCodec::LanVoxScreen
    }

    fn decode(&mut self, encoded: &EncodedVideoFrame) -> Result<CapturedFrame, VideoError> {
        if encoded.codec != VideoCodec::LanVoxScreen {
            return Err(VideoError::InvalidEncodedFrame("wrong negotiated codec"));
        }
        if encoded.payload.starts_with(b"LVH4") {
            return self.h264.decode(encoded);
        }
        if !(HEADER_LEN..=MAX_SCREEN_CODEC_PAYLOAD_BYTES).contains(&encoded.payload.len()) {
            return Err(VideoError::InvalidEncodedFrame(
                "invalid screen payload size",
            ));
        }
        let mut reader = Reader {
            remaining: &encoded.payload,
        };
        if reader.take(4)? != MAGIC || reader.u8()? != VERSION || reader.u8()? != CODEC_TAG {
            return Err(VideoError::InvalidEncodedFrame(
                "unsupported screen codec magic/version/tag",
            ));
        }
        let flags = reader.u8()?;
        if flags > 1 || reader.u8()? != 4 {
            return Err(VideoError::InvalidEncodedFrame(
                "unsupported flags or tile size",
            ));
        }
        let keyframe = flags == 1;
        let width = reader.u32()?;
        let height = reader.u32()?;
        let len = rgba_len(width, height)
            .map_err(|_| VideoError::InvalidEncodedFrame("invalid screen dimensions"))?;
        let frame_id = reader.u32()?;
        let reference_id = reader.u32()?;
        let timestamp_us = reader.u64()?;
        let dirty_count = reader.u32()?;
        if encoded.frame_id != frame_id
            || encoded.keyframe != keyframe
            || encoded.timestamp != video_timestamp(timestamp_us)
        {
            return Err(VideoError::InvalidEncodedFrame(
                "transport and codec metadata disagree",
            ));
        }
        let tile_count = width.div_ceil(TILE) * height.div_ceil(TILE);
        if dirty_count > tile_count
            || (keyframe && dirty_count != tile_count)
            || dirty_count as usize > reader.remaining.len() / RECORD_HEADER_LEN
        {
            return Err(VideoError::InvalidEncodedFrame("invalid dirty tile count"));
        }
        if let Some(previous) = &self.decoded_reference {
            if !is_newer(frame_id, previous.frame_id) {
                return Err(VideoError::InvalidEncodedFrame(
                    "stale or duplicate encoded frame",
                ));
            }
        }
        let mut rgba = if keyframe {
            if reference_id != frame_id {
                return Err(VideoError::InvalidEncodedFrame(
                    "keyframe must reference itself",
                ));
            }
            vec![0; len]
        } else {
            let previous = self
                .decoded_reference
                .as_ref()
                .ok_or(VideoError::KeyframeRequired)?;
            if previous.frame_id != reference_id
                || frame_id != reference_id.wrapping_add(1)
                || previous.frame.width != width
                || previous.frame.height != height
            {
                return Err(VideoError::KeyframeRequired);
            }
            previous.frame.rgba.clone()
        };
        let mut last_index = None;
        for record in 0..dirty_count {
            let index = reader.u32()?;
            if index >= tile_count
                || last_index.is_some_and(|last| index <= last)
                || (keyframe && index != record)
            {
                return Err(VideoError::InvalidEncodedFrame(
                    "invalid/duplicate/unsorted tile index",
                ));
            }
            last_index = Some(index);
            let mode = reader.u8()?;
            let data_len = usize::from(reader.u16()?);
            let bounds = tile_bounds(index, width, height);
            // Raw and RLE records are never permitted to grow beyond one tile.
            if data_len > bounds.width * bounds.height * 5 {
                return Err(VideoError::InvalidEncodedFrame("tile exceeds bounded size"));
            }
            let raw = decode_tile(
                mode,
                reader.take(data_len)?,
                bounds.width * bounds.height * 4,
            )?;
            for row in 0..bounds.height {
                let target = ((bounds.y + row) * width as usize + bounds.x) * 4;
                let source = row * bounds.width * 4;
                rgba[target..target + bounds.width * 4]
                    .copy_from_slice(&raw[source..source + bounds.width * 4]);
            }
        }
        if !reader.remaining.is_empty() {
            return Err(VideoError::InvalidEncodedFrame(
                "trailing screen codec bytes",
            ));
        }
        let frame = CapturedFrame::new(width, height, timestamp_us, rgba)?;
        self.decoded_reference = Some(Reference {
            frame_id,
            frame: frame.clone(),
        });
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FrameCapturer, SyntheticCapturer, VideoDepacketizer, VideoPacketizer};

    fn capture(width: u32, height: u32) -> CapturedFrame {
        SyntheticCapturer::new(width, height)
            .unwrap()
            .capture_frame()
            .unwrap()
    }

    #[test]
    fn lossless_keys_deltas_and_unchanged_frames_cover_partial_tiles_and_alpha() {
        for (width, height) in [(1, 1), (16, 16), (65, 33), (640, 360)] {
            let mut encoder = LanVoxScreenCodec::new();
            let mut decoder = LanVoxScreenCodec::new();
            let mut frame = capture(width, height);
            let key = encoder.encode(&frame, false).unwrap();
            assert!(key.keyframe);
            assert_eq!(decoder.decode(&key).unwrap(), frame);
            frame.timestamp_us = 33_333;
            let still = encoder.encode(&frame, false).unwrap();
            assert!(!still.keyframe);
            assert_eq!(still.payload.len(), HEADER_LEN);
            assert_eq!(decoder.decode(&still).unwrap(), frame);
            frame.rgba[0..4].copy_from_slice(&[7, 9, 11, 13]);
            let last = frame.rgba.len() - 4;
            frame.rgba[last..].copy_from_slice(&[17, 19, 23, 29]);
            frame.timestamp_us += 33_333;
            let changed = encoder.encode(&frame, false).unwrap();
            assert!(!changed.keyframe);
            assert_eq!(decoder.decode(&changed).unwrap(), frame);
            let forced = encoder.encode(&frame, true).unwrap();
            assert!(forced.keyframe);
            assert_eq!(decoder.decode(&forced).unwrap(), frame);
        }
    }

    #[test]
    fn noisy_raw_tiles_and_resolution_changes_roundtrip_without_loss() {
        let mut codec = LanVoxScreenCodec::new();
        for (width, height) in [(32, 32), (17, 19), (1, 127)] {
            let mut frame = capture(width, height);
            let mut state = 17_u32;
            for byte in &mut frame.rgba {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *byte = state as u8;
            }
            frame.timestamp_us = u64::MAX;
            let encoded = codec.encode(&frame, false).unwrap();
            assert!(encoded.keyframe);
            assert_eq!(codec.decode(&encoded).unwrap(), frame);
        }
    }

    #[test]
    fn packet_loopback_reorders_fragments_detects_a_dropped_delta_and_recovers_via_pli() {
        let mut capturer = SyntheticCapturer::new(320, 180).unwrap();
        let mut encoder = LanVoxScreenCodec::new();
        let mut decoder = LanVoxScreenCodec::new();
        let mut packetizer = VideoPacketizer::with_max_payload_bytes(3, 80).unwrap();
        let mut receiver = VideoDepacketizer::new(3, VideoCodec::LanVoxScreen);
        for index in 0..5 {
            let frame = capturer.capture_frame().unwrap();
            let encoded = encoder.encode(&frame, index == 4).unwrap();
            let packets = packetizer.packetize(&encoded).unwrap();
            let mut assembled = None;
            for (fragment, packet) in packets.iter().rev().enumerate() {
                if index == 2 && fragment == 0 {
                    continue;
                }
                if let Some(frame) = receiver.push(packet.header, &packet.payload).unwrap() {
                    assembled = Some(frame);
                }
                assert!(receiver
                    .push(packet.header, &packet.payload)
                    .unwrap()
                    .is_none());
            }
            if index == 2 {
                assert!(assembled.is_none());
            } else if index == 3 {
                assert_eq!(
                    decoder.decode(&assembled.unwrap()),
                    Err(VideoError::KeyframeRequired)
                );
            } else {
                assert_eq!(decoder.decode(&assembled.unwrap()).unwrap(), frame);
            }
        }
    }

    #[test]
    fn malformed_keyframes_are_transactional_and_every_truncation_is_rejected() {
        let mut encoder = LanVoxScreenCodec::new();
        let frame = capture(17, 19);
        let key = encoder.encode(&frame, true).unwrap();
        for end in 0..key.payload.len() {
            let mut truncated = key.clone();
            truncated.payload.truncate(end);
            assert!(
                LanVoxScreenCodec::new().decode(&truncated).is_err(),
                "end={end}"
            );
        }
        let mut corruptions = Vec::new();
        for offset in [0, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 36, 40, 41] {
            let mut bad = key.clone();
            assert_ne!(bad.payload[offset], 0xff, "offset={offset}");
            bad.payload[offset] = 0xff;
            corruptions.push(bad);
        }
        let mut zero_run = key.clone();
        // A uniform 16x16 tile starts with a valid 255-pixel run, so 0xff
        // would leave the payload unchanged. A zero-length run is invalid.
        assert_eq!(zero_run.payload[43], 0xff);
        zero_run.payload[43] = 0;
        corruptions.push(zero_run);
        let mut trailing = key.clone();
        trailing.payload.push(0);
        corruptions.push(trailing);
        let mut wrong_codec = key.clone();
        wrong_codec.codec = VideoCodec::H264;
        corruptions.push(wrong_codec);
        for bad in corruptions {
            let mut decoder = LanVoxScreenCodec::new();
            assert!(decoder.decode(&bad).is_err());
            assert_eq!(decoder.decode(&key).unwrap(), frame);
        }
        let mut decoder = LanVoxScreenCodec::new();
        decoder.decode(&key).unwrap();
        let mut changed = frame.clone();
        changed.rgba[0] ^= 42;
        let delta = encoder.encode(&changed, false).unwrap();
        let mut bad = delta.clone();
        bad.payload.push(0); // Rejected after reconstructing tiles into scratch.
        assert!(decoder.decode(&bad).is_err());
        assert_eq!(decoder.decode(&delta).unwrap(), changed);
    }

    #[test]
    fn rejects_oversized_tiles_duplicate_indices_and_rle_expansion_bombs() {
        let mut encoder = LanVoxScreenCodec::new();
        let key = encoder.encode(&capture(32, 16), false).unwrap();
        let first_len = u16::from_le_bytes([key.payload[41], key.payload[42]]) as usize;
        let second_record = HEADER_LEN + RECORD_HEADER_LEN + first_len;
        let mut duplicate = key.clone();
        duplicate.payload[second_record..second_record + 4].copy_from_slice(&0_u32.to_le_bytes());
        assert!(LanVoxScreenCodec::new().decode(&duplicate).is_err());
        for (offset, value) in [(41, 255), (42, 255), (43, 0), (48, 255)] {
            let mut bad = key.clone();
            bad.payload[offset] = value;
            assert!(LanVoxScreenCodec::new().decode(&bad).is_err());
        }
        let mut oversized = key.clone();
        oversized.payload = vec![0; MAX_SCREEN_CODEC_PAYLOAD_BYTES + 1];
        assert!(LanVoxScreenCodec::new().decode(&oversized).is_err());
        drop(oversized);
        let mut state = 73_u32;
        for len in 0..2048 {
            let mut bad = key.clone();
            bad.payload = (0..len)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state >> 24) as u8
                })
                .collect();
            assert!(LanVoxScreenCodec::new().decode(&bad).is_err());
        }
    }

    #[test]
    fn frame_id_wrap_and_failed_encode_do_not_break_references() {
        let mut codec = LanVoxScreenCodec::new();
        codec.next_frame_id = u32::MAX;
        let frame = capture(16, 16);
        let key = codec.encode(&frame, false).unwrap();
        assert_eq!(key.frame_id, u32::MAX);
        codec.decode(&key).unwrap();
        let mut invalid = frame.clone();
        invalid.rgba.pop();
        assert!(codec.encode(&invalid, false).is_err());
        let delta = codec.encode(&frame, false).unwrap();
        assert_eq!(delta.frame_id, 0);
        assert_eq!(codec.decode(&delta).unwrap(), frame);
        assert!(codec.decode(&key).is_err()); // A late old key cannot roll back state.
        assert!(LanVoxScreenCodec::new().decode(&delta).is_err());
        codec.reset();
        assert!(codec.encode(&frame, false).unwrap().keyframe);
    }

    #[test]
    fn shared_timeline_replacement_and_reservation_holes_require_real_keys() {
        let timeline = crate::FrameTimeline::with_start(u32::MAX);
        let mut first = LanVoxScreenCodec::new().with_frame_timeline(timeline.clone());
        let mut decoder = LanVoxScreenCodec::new();
        let frame = capture(32, 32);
        let key = first.encode(&frame, false).unwrap();
        assert_eq!(key.frame_id, u32::MAX);
        decoder.decode(&key).unwrap();
        assert_eq!(timeline.reserve().unwrap(), 0); // failed/concurrent producer
        let recovery = first.encode(&frame, false).unwrap();
        assert_eq!(recovery.frame_id, 1);
        assert!(recovery.keyframe);
        assert_eq!(decoder.decode(&recovery).unwrap(), frame);
        let mut replacement = LanVoxScreenCodec::new().with_frame_timeline(timeline);
        let next = replacement.encode(&frame, false).unwrap();
        assert_eq!(next.frame_id, 2);
        assert!(next.keyframe);
        decoder.decode(&next).unwrap();
        replacement.reset();
        let reset = replacement.encode(&frame, false).unwrap();
        assert_eq!(reset.frame_id, 3);
        assert!(reset.keyframe);
    }
}
