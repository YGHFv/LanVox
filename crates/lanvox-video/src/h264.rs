//! H.264 in a self-describing LanVox Screen envelope. Legacy LVSC tiles remain
//! decodable; LVH4 identifies an Annex-B H.264 frame and its capture metadata.
use crate::{
    CapturedFrame, EncodedVideoFrame, VideoCodec, VideoDecoder, VideoEncoder, VideoEncoderConfig,
    VideoError,
};
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, RateControlMode, UsageType,
};
use openh264::formats::{RgbaSliceU8, YUVBuffer, YUVSource};
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};

pub struct H264ScreenEncoder {
    encoder: Encoder,
    yuv: Option<YUVBuffer>,
    next_id: Arc<AtomicU32>,
    timeline: Option<crate::FrameTimeline>,
    last_emitted_id: Option<u32>,
    config: VideoEncoderConfig,
}

fn failure(_: openh264::Error) -> VideoError {
    VideoError::InvalidEncodedFrame("H.264 codec failure")
}

impl H264ScreenEncoder {
    pub fn new(config: &VideoEncoderConfig) -> Result<Self, VideoError> {
        let settings = EncoderConfig::new()
            .bitrate(BitRate::from_bps(
                config.max_bitrate_kbps.max(1).saturating_mul(1000),
            ))
            .max_frame_rate(FrameRate::from_hz(f32::from(config.target_fps)))
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .complexity(Complexity::Low)
            // OpenH264 cannot enforce a bitrate budget without permission to
            // skip complex frames. Skip is handled before any transport state.
            .skip_frames(true)
            .num_threads(0)
            .adaptive_quantization(false)
            .background_detection(false);
        Ok(Self {
            encoder: Encoder::with_api_config(openh264::OpenH264API::from_source(), settings)
                .map_err(failure)?,
            yuv: None,
            next_id: Arc::new(AtomicU32::new(0)),
            timeline: None,
            last_emitted_id: None,
            config: config.clone(),
        })
    }
    /// Preserve transport ordering when replacing a stopped screen encoder.
    pub fn with_frame_counter(mut self, counter: Arc<AtomicU32>) -> Self {
        self.next_id = counter;
        self.timeline = None;
        self
    }
    pub fn with_frame_timeline(mut self, timeline: crate::FrameTimeline) -> Self {
        self.timeline = Some(timeline);
        self
    }
}

impl VideoEncoder for H264ScreenEncoder {
    fn codec(&self) -> VideoCodec {
        VideoCodec::LanVoxScreen
    }
    fn set_target_bitrate_kbps(&mut self, bitrate_kbps: u32) -> Result<(), VideoError> {
        if bitrate_kbps == self.config.max_bitrate_kbps {
            return Ok(());
        }
        // The safe wrapper has no hot bitrate setter. Recreate the encoder and
        // publish an IDR while retaining the stream's shared frame-ID counter.
        // Zero remains a disabled pipeline budget; the codec needs a positive
        // allocation even when that budget prevents it from being polled.
        let mut config = self.config.clone();
        config.max_bitrate_kbps = bitrate_kbps.max(1);
        let mut replacement = Self::new(&config)?;
        replacement.next_id = Arc::clone(&self.next_id);
        replacement.timeline = self.timeline.clone();
        replacement.config.max_bitrate_kbps = bitrate_kbps;
        *self = replacement;
        Ok(())
    }
    fn encode(
        &mut self,
        frame: &CapturedFrame,
        force_keyframe: bool,
    ) -> Result<EncodedVideoFrame, VideoError> {
        frame.validate()?;
        // I420 requires even dimensions. Crop at most one edge pixel, without
        // stretching a window or lowering the selected resolution under load.
        let width = frame.width & !1;
        let height = frame.height & !1;
        if width < 16 || height < 16 {
            return Err(VideoError::InvalidFrame(
                "H.264 needs at least 16x16 pixels",
            ));
        }
        let cropped;
        let rgba = if width != frame.width || height != frame.height {
            cropped = (0..height)
                .flat_map(|row| {
                    let start = (row * frame.width * 4) as usize;
                    frame.rgba[start..start + (width * 4) as usize]
                        .iter()
                        .copied()
                })
                .collect::<Vec<_>>();
            &cropped
        } else {
            &frame.rgba
        };
        let dimensions = (width as usize, height as usize);
        let yuv = self
            .yuv
            .get_or_insert_with(|| YUVBuffer::new(dimensions.0, dimensions.1));
        if yuv.dimensions() != dimensions {
            *yuv = YUVBuffer::new(dimensions.0, dimensions.1);
        }
        yuv.read_rgba8(RgbaSliceU8::new(rgba, dimensions));
        if force_keyframe {
            self.encoder.force_intra_frame();
        }
        let stream = self.encoder.encode(yuv).map_err(failure)?;
        if matches!(stream.frame_type(), FrameType::Skip) {
            return Err(VideoError::FrameSkipped);
        }
        let keyframe = matches!(stream.frame_type(), FrameType::IDR | FrameType::I);
        let mut payload = b"LVH4".to_vec();
        payload.extend_from_slice(&width.to_le_bytes());
        payload.extend_from_slice(&height.to_le_bytes());
        payload.extend_from_slice(&frame.timestamp_us.to_le_bytes());
        let frame_id = if let Some(timeline) = &self.timeline {
            timeline.reserve()?
        } else {
            self.next_id.fetch_add(1, Ordering::Relaxed)
        };
        if !keyframe
            && self
                .last_emitted_id
                .is_some_and(|last| last.wrapping_add(1) != frame_id)
        {
            // Another encoder using this timeline consumed an ID. The native
            // reference advanced, so discard this delta and force recovery.
            self.encoder.force_intra_frame();
            return Err(VideoError::KeyframeRequired);
        }
        payload.extend_from_slice(&frame_id.to_le_bytes());
        payload.push(u8::from(keyframe));
        stream.write_vec(&mut payload);
        if payload.len() == 25 {
            self.encoder.force_intra_frame();
            return Err(VideoError::EmptyFrame);
        }
        let output = EncodedVideoFrame {
            frame_id,
            timestamp: ((u128::from(frame.timestamp_us) * 90_000 / 1_000_000)
                & u128::from(u32::MAX)) as u32,
            codec: self.codec(),
            keyframe,
            payload,
        };
        self.last_emitted_id = Some(frame_id);
        Ok(output)
    }
}

#[derive(Default)]
pub(crate) struct H264ScreenDecoder {
    decoder: Option<openh264::decoder::Decoder>,
    last_id: Option<u32>,
}
impl std::fmt::Debug for H264ScreenDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("H264ScreenDecoder")
            .field("last_id", &self.last_id)
            .finish()
    }
}
impl VideoDecoder for H264ScreenDecoder {
    fn codec(&self) -> VideoCodec {
        VideoCodec::LanVoxScreen
    }
    fn decode(&mut self, frame: &EncodedVideoFrame) -> Result<CapturedFrame, VideoError> {
        let p = &frame.payload;
        if p.len() <= 25
            || p.len() > crate::MAX_SCREEN_CODEC_PAYLOAD_BYTES
            || !p.starts_with(b"LVH4")
        {
            return Err(VideoError::InvalidEncodedFrame("invalid H.264 envelope"));
        }
        let width = u32::from_le_bytes(p[4..8].try_into().unwrap());
        let height = u32::from_le_bytes(p[8..12].try_into().unwrap());
        let timestamp_us = u64::from_le_bytes(p[12..20].try_into().unwrap());
        let id = u32::from_le_bytes(p[20..24].try_into().unwrap());
        let len = crate::frame_capture::rgba_len(width, height)?;
        if id != frame.frame_id
            || p[24] > 1
            || (p[24] == 1) != frame.keyframe
            || frame.timestamp
                != ((u128::from(timestamp_us) * 90_000 / 1_000_000) & u128::from(u32::MAX)) as u32
        {
            return Err(VideoError::InvalidEncodedFrame(
                "H.264 envelope and transport disagree",
            ));
        }
        if !frame.keyframe && self.last_id.map(|last| last.wrapping_add(1)) != Some(id) {
            return Err(VideoError::KeyframeRequired);
        }
        // Bound the bitstream's own SPS before entering the native decoder;
        // checking only the outer envelope would permit oversized allocations.
        let mut saw_sps = false;
        for nal in openh264::nal_units(&p[25..]) {
            let Some(start) = nal.iter().position(|byte| *byte == 1) else {
                continue;
            };
            let nal = &nal[start + 1..];
            if nal.first().is_some_and(|header| header & 31 == 7) {
                let rbsp = h264_reader::rbsp::decode_nal(nal)
                    .map_err(|_| VideoError::InvalidEncodedFrame("invalid H.264 SPS"))?;
                let sps = h264_reader::nal::sps::SeqParameterSet::from_bits(
                    h264_reader::rbsp::BitReader::new(rbsp.as_ref()),
                )
                .map_err(|_| VideoError::InvalidEncodedFrame("invalid H.264 SPS"))?;
                if sps.pixel_dimensions().ok() != Some((width, height))
                    || sps.pic_width_in_mbs_minus1 != width.div_ceil(16) - 1
                    || sps.pic_height_in_map_units_minus1 != height.div_ceil(16) - 1
                    || !matches!(
                        sps.frame_mbs_flags,
                        h264_reader::nal::sps::FrameMbsFlags::Frames
                    )
                {
                    return Err(VideoError::InvalidEncodedFrame(
                        "H.264 SPS dimensions disagree",
                    ));
                }
                saw_sps = true;
            }
        }
        if frame.keyframe && !saw_sps {
            return Err(VideoError::InvalidEncodedFrame("H.264 keyframe has no SPS"));
        }
        if frame.keyframe {
            self.decoder = Some(openh264::decoder::Decoder::new().map_err(failure)?);
        }
        let decoder = self.decoder.as_mut().ok_or(VideoError::KeyframeRequired)?;
        let yuv = decoder
            .decode(&p[25..])
            .map_err(failure)?
            .ok_or(VideoError::KeyframeRequired)?;
        if yuv.dimensions() != (width as usize, height as usize) {
            return Err(VideoError::InvalidEncodedFrame("H.264 dimensions disagree"));
        }
        let mut rgba = vec![0; len];
        yuv.write_rgba8(&mut rgba);
        self.last_id = Some(id);
        CapturedFrame::new(width, height, timestamp_us, rgba)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FrameCapturer, LanVoxScreenCodec, SyntheticCapturer};
    #[test]
    fn full_hd_h264_preserves_dimensions_and_decodes_after_packet_loss() {
        let mut encoder = H264ScreenEncoder::new(&VideoEncoderConfig::default()).unwrap();
        let mut decoder = LanVoxScreenCodec::new();
        let frame = SyntheticCapturer::new(1920, 1080)
            .unwrap()
            .capture_frame()
            .unwrap();
        let key = encoder.encode(&frame, true).unwrap();
        assert!(
            key.payload.len() < 255 * 1100,
            "1080p frame must fit QUIC fragmentation: {}",
            key.payload.len()
        );
        let decoded = decoder.decode(&key).unwrap();
        assert_eq!((decoded.width, decoded.height), (1920, 1080));
        let mut forged = key.clone();
        forged.payload[4..8].copy_from_slice(&16_u32.to_le_bytes());
        assert!(matches!(
            LanVoxScreenCodec::new().decode(&forged),
            Err(VideoError::InvalidEncodedFrame(
                "H.264 SPS dimensions disagree"
            ))
        ));
        let dropped = encoder.encode(&frame, false).unwrap();
        let after = encoder.encode(&frame, false).unwrap();
        assert!(!dropped.keyframe);
        assert_eq!(decoder.decode(&after), Err(VideoError::KeyframeRequired));
        assert_eq!(
            decoder
                .decode(&encoder.encode(&frame, true).unwrap())
                .unwrap()
                .width,
            1920
        );
    }

    #[test]
    fn replacing_an_encoder_preserves_frame_order_for_existing_receivers() {
        let config = VideoEncoderConfig::default();
        let counter = Arc::new(AtomicU32::new(100));
        let frame = SyntheticCapturer::new(320, 180)
            .unwrap()
            .capture_frame()
            .unwrap();
        let mut first = H264ScreenEncoder::new(&config)
            .unwrap()
            .with_frame_counter(counter.clone());
        let original = first.encode(&frame, true).unwrap();
        let mut decoder = LanVoxScreenCodec::new();
        decoder.decode(&original).unwrap();
        drop(first);
        let mut replacement = H264ScreenEncoder::new(&config)
            .unwrap()
            .with_frame_counter(counter);
        let next = replacement.encode(&frame, true).unwrap();
        assert_eq!(next.frame_id, original.frame_id + 1);
        assert_eq!(decoder.decode(&next).unwrap().width, 320);
    }

    #[test]
    fn shared_timeline_detects_interleaved_encoder_holes_and_recovers_with_idr() {
        let config = VideoEncoderConfig::default();
        let timeline = crate::FrameTimeline::new();
        let mut first = H264ScreenEncoder::new(&config)
            .unwrap()
            .with_frame_timeline(timeline.clone());
        let mut second = H264ScreenEncoder::new(&config)
            .unwrap()
            .with_frame_timeline(timeline);
        let frame = SyntheticCapturer::new(64, 32)
            .unwrap()
            .capture_frame()
            .unwrap();
        let mut decoder = LanVoxScreenCodec::new();
        let initial = first.encode(&frame, true).unwrap();
        assert_eq!(initial.frame_id, 0);
        decoder.decode(&initial).unwrap();
        assert_eq!(second.encode(&frame, true).unwrap().frame_id, 1);
        assert_eq!(
            first.encode(&frame, false),
            Err(VideoError::KeyframeRequired)
        );
        let recovery = first.encode(&frame, false).unwrap();
        assert_eq!(recovery.frame_id, 3);
        assert!(recovery.keyframe);
        assert_eq!(decoder.decode(&recovery).unwrap().width, 64);
    }

    #[test]
    fn bitrate_update_restarts_with_decodable_idr_and_keeps_frame_order() {
        let frame = SyntheticCapturer::new(320, 180)
            .unwrap()
            .capture_frame()
            .unwrap();
        let mut encoder = H264ScreenEncoder::new(&VideoEncoderConfig::default()).unwrap();
        let mut decoder = LanVoxScreenCodec::new();
        let first = encoder.encode(&frame, true).unwrap();
        decoder.decode(&first).unwrap();
        encoder.set_target_bitrate_kbps(1500).unwrap();
        assert_eq!(encoder.config.max_bitrate_kbps, 1500);
        let next = encoder.encode(&frame, false).unwrap();
        assert!(next.keyframe);
        assert_eq!(next.frame_id, first.frame_id.wrapping_add(1));
        assert_eq!(decoder.decode(&next).unwrap().width, 320);
        encoder.set_target_bitrate_kbps(1500).unwrap();
        assert!(
            encoder.yuv.is_some(),
            "unchanged target must not reset the encoder"
        );
        assert!(!encoder.encode(&frame, false).unwrap().keyframe);
    }

    #[test]
    fn low_bitrate_skips_preserve_ids_and_references_then_recover_at_higher_bitrate() {
        let config = VideoEncoderConfig {
            width: 160,
            height: 96,
            target_fps: 30,
            max_bitrate_kbps: 16,
            ..VideoEncoderConfig::default()
        };
        let mut encoder = H264ScreenEncoder::new(&config).unwrap();
        let mut decoder = LanVoxScreenCodec::new();
        let mut frame = SyntheticCapturer::new(160, 96)
            .unwrap()
            .capture_frame()
            .unwrap();
        let mut random = 79_u32;
        let mut emitted = 0_u32;
        let mut skipped = 0;
        let mut resumed_after_skip = false;
        // Four seconds of unrelated, high-entropy captures overwhelm 16 kbps.
        // No sleeps or wall-clock dependence: OpenH264's nominal 30 fps advances
        // for every submitted frame, including frames it declines to encode.
        for capture in 0..120_u64 {
            for pixel in frame.rgba.chunks_exact_mut(4) {
                for channel in &mut pixel[..3] {
                    random ^= random << 13;
                    random ^= random >> 17;
                    random ^= random << 5;
                    *channel = random as u8;
                }
                pixel[3] = 255;
            }
            frame.timestamp_us = capture * 1_000_000 / 30;
            let counter_before = encoder.next_id.load(Ordering::Relaxed);
            match encoder.encode(&frame, false) {
                Ok(encoded) => {
                    assert_eq!(encoded.frame_id, emitted);
                    assert_eq!(decoder.decode(&encoded).unwrap().width, 160);
                    resumed_after_skip |= skipped != 0;
                    emitted += 1;
                }
                Err(VideoError::FrameSkipped) => {
                    assert_eq!(encoder.next_id.load(Ordering::Relaxed), counter_before);
                    skipped += 1;
                }
                Err(error) => panic!("unexpected rate-control failure: {error}"),
            }
        }
        assert!(skipped > 0, "real bitrate control must be allowed to skip");
        assert!(
            resumed_after_skip,
            "low-rate output must remain decodable after a skip"
        );
        encoder.set_target_bitrate_kbps(10_000).unwrap();
        let recovered = encoder.encode(&frame, false).unwrap();
        assert!(recovered.keyframe);
        assert_eq!(recovered.frame_id, emitted);
        assert_eq!(decoder.decode(&recovered).unwrap().width, 160);
        encoder.set_target_bitrate_kbps(10_000).unwrap();
        assert!(encoder.yuv.is_some());
        let delta = encoder.encode(&frame, false).unwrap();
        assert!(
            !delta.keyframe,
            "unchanged target must preserve reference state"
        );
        assert_eq!(delta.frame_id, recovered.frame_id.wrapping_add(1));
        assert_eq!(decoder.decode(&delta).unwrap().width, 160);
    }

    #[test]
    fn unchanged_zero_budget_does_not_reinitialize_the_codec() {
        let config = VideoEncoderConfig {
            max_bitrate_kbps: 0,
            ..VideoEncoderConfig::default()
        };
        let mut encoder = H264ScreenEncoder::new(&config).unwrap();
        let frame = SyntheticCapturer::new(32, 32)
            .unwrap()
            .capture_frame()
            .unwrap();
        encoder.encode(&frame, true).unwrap();
        encoder.set_target_bitrate_kbps(0).unwrap();
        assert_eq!(encoder.config.max_bitrate_kbps, 0);
        assert!(
            encoder.yuv.is_some(),
            "same disabled budget must not rebuild"
        );
    }
}
