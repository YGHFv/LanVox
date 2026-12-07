//! Caller-driven, single-stream screen sharing: no implicit sockets, threads,
//! sleeping or hardware initialization. Drive `poll_outbound` on a capture worker,
//! send its packets through the existing transport, and feed received packets to
//! `receive_packet`. Transport authentication precedes this pipeline.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use lanvox_proto::MEDIA_HEADER_LEN;
use serde::{Deserialize, Serialize};

use crate::frame_capture::rgba_len;
use crate::{
    resize_rgba_to_fit, BitrateController, BitrateDecision, CaptureSourceDescriptor, CapturedFrame,
    FrameCapturer, FramePacer, LanVoxScreenCodec, VideoCodec, VideoDecoder, VideoDepacketizer,
    VideoEncoder, VideoEncoderConfig, VideoError, VideoPacket, VideoPacketizer,
};

const RATE_WINDOW: Duration = Duration::from_secs(1);
const KEYFRAME_REQUEST_INTERVAL: Duration = Duration::from_secs(1);
const MIN_WIRE_FRAME_BYTES: usize = 36 + 7 + 4 + MEDIA_HEADER_LEN;

/// Actual coded dimensions and identity of the last frame handed to the caller.
/// Present only for validated LVSC/LVH4 envelopes, never guessed from capture or
/// a requested encoder size. Both envelopes use the lanvox-screen wire codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutboundFrameInfo {
    pub frame_id: u32,
    pub width: u32,
    pub height: u32,
    pub codec: VideoCodec,
    pub keyframe: bool,
}

impl OutboundFrameInfo {
    fn from_encoded(encoded: &crate::EncodedVideoFrame) -> Option<Self> {
        let payload = &encoded.payload;
        if encoded.codec != VideoCodec::LanVoxScreen {
            return None;
        }
        let (width, height, id, keyframe) = if payload.len() >= 36
            && payload.starts_with(b"LVSC")
            && payload[4] == 1
            && payload[5] == 1
            && payload[6] <= 1
            && payload[7] == 4
        {
            let timestamp_us = u64::from_le_bytes(payload[24..32].try_into().ok()?);
            if encoded.timestamp != crate::codec::video_timestamp(timestamp_us) {
                return None;
            }
            (
                u32::from_le_bytes(payload[8..12].try_into().ok()?),
                u32::from_le_bytes(payload[12..16].try_into().ok()?),
                u32::from_le_bytes(payload[16..20].try_into().ok()?),
                payload[6] & 1 != 0,
            )
        } else if payload.len() > 25 && payload.starts_with(b"LVH4") && payload[24] <= 1 {
            let timestamp_us = u64::from_le_bytes(payload[12..20].try_into().ok()?);
            if encoded.timestamp != crate::codec::video_timestamp(timestamp_us) {
                return None;
            }
            (
                u32::from_le_bytes(payload[4..8].try_into().ok()?),
                u32::from_le_bytes(payload[8..12].try_into().ok()?),
                u32::from_le_bytes(payload[20..24].try_into().ok()?),
                payload[24] == 1,
            )
        } else {
            return None;
        };
        rgba_len(width, height).ok()?;
        if id != encoded.frame_id || keyframe != encoded.keyframe {
            return None;
        }
        Some(Self {
            frame_id: id,
            width,
            height,
            codec: encoded.codec,
            keyframe,
        })
    }
}

/// Local processing time, never an end-to-end/network latency estimate. Empty
/// measurements are `None`, distinguishable from a completed sub-millisecond
/// operation. The EWMA uses alpha=0.2 and retains constant memory.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StageTiming {
    pub samples: u64,
    pub last_ms: Option<f64>,
    pub ewma_ms: Option<f64>,
}

impl StageTiming {
    pub(crate) fn observe(&mut self, duration: Duration) {
        self.observe_ms(duration.as_secs_f64() * 1000.0);
    }

    fn observe_ms(&mut self, milliseconds: f64) {
        if !milliseconds.is_finite() || milliseconds < 0.0 {
            return;
        }
        let previous = self
            .ewma_ms
            .filter(|value| value.is_finite() && *value >= 0.0);
        let average = previous.map_or(milliseconds, |value| value + 0.2 * (milliseconds - value));
        self.samples = self.samples.saturating_add(1);
        self.last_ms = Some(milliseconds);
        self.ewma_ms = Some(if average.is_finite() {
            average
        } else {
            milliseconds
        });
    }
}

/// Counters are cumulative for this pipeline's lifetime, including stop/start.
/// `packets_sent` means handed to the caller for transport, not OS send receipts.
/// Receive packets count datagrams offered while active, including duplicates and
/// rejected packets. Drops count missed capture slots, codec rate-control skips, failed/budget-discarded
/// outbound frames, expired/capacity-evicted inbound assemblies and failed/stale
/// completed frames, never early polling or individual malformed datagrams.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoTelemetry {
    pub active: bool,
    pub source_id: Option<String>,
    pub source_title: Option<String>,
    /// Dimensions of the latest published local or remote preview.
    pub width: u32,
    pub height: u32,
    pub target_fps: u8,
    /// Outbound frames/sec over the trailing second (elapsed time during startup).
    pub actual_fps: f32,
    /// Measured outgoing header + payload kbps, not the congestion target.
    pub bitrate_kbps: u32,
    /// Outbound encoded frames handed to the caller; internal resize retries are
    /// not additional published frames.
    pub encoded_frames: u64,
    pub dropped_frames: u64,
    pub keyframes_sent: u64,
    pub packets_sent: u64,
    pub packets_received: u64,
    pub frames_decoded: u64,
    /// Capture, RGBA validation and any pre-encode resize, measured together.
    pub capture_timing: StageTiming,
    /// Each encoder invocation, including failed calls and internal resize retries.
    pub encode_timing: StageTiming,
    /// Each completed encoded frame offered to the local decoder, including failures.
    pub decode_timing: StageTiming,
    /// Caller-supplied components remain unknown until explicitly identified.
    pub encoder_backend: String,
    pub decoder_backend: String,
    /// Last failure, retained until `clear_error` or `start`.
    pub last_error: Option<String>,
}

#[derive(Default)]
struct SendBudget {
    tokens: f64,
    last_refill: Option<Instant>,
}

impl SendBudget {
    fn capacity(bitrate_kbps: u32, max_wire_bytes: usize) -> f64 {
        if bitrate_kbps == 0 {
            return 0.0;
        }
        // One second of credit, capped at one packetizable frame. The minimum
        // permits a 1x1 recovery frame even for very small nonzero budgets.
        (f64::from(bitrate_kbps) * 125.0).clamp(MIN_WIRE_FRAME_BYTES as f64, max_wire_bytes as f64)
    }

    fn refill(&mut self, now: Instant, bitrate_kbps: u32, max_wire_bytes: usize) {
        let capacity = Self::capacity(bitrate_kbps, max_wire_bytes);
        match self.last_refill {
            None => {
                self.tokens = capacity;
                self.last_refill = Some(now);
            }
            Some(previous) if now >= previous => {
                self.tokens = (self.tokens
                    + now.duration_since(previous).as_secs_f64() * f64::from(bitrate_kbps) * 125.0)
                    .min(capacity);
                self.last_refill = Some(now);
            }
            Some(_) => self.tokens = self.tokens.min(capacity),
        }
    }
}

/// One outbound and one inbound stream sharing a negotiated codec and stream ID.
/// Use one pipeline per peer/stream, not a common decoder for multiple senders.
/// The bundled software codec is lossless, not a hardware encoder: complex
/// screens are reduced to a persistent lower resolution if a keyframe cannot fit
/// one transport frame or one second of bitrate credit. Budget-dropped encodes
/// force the next publication to be a keyframe, so unsent references never leak
/// into transmitted deltas. Resizing never changes the captured source itself.
pub struct ScreenSharePipeline {
    capturer: Box<dyn FrameCapturer>,
    encoder: Box<dyn VideoEncoder>,
    decoder: Box<dyn VideoDecoder>,
    pacer: FramePacer,
    packetizer: VideoPacketizer,
    depacketizer: VideoDepacketizer,
    controller: BitrateController,
    telemetry: VideoTelemetry,
    preview: Option<CapturedFrame>,
    last_outbound_info: Option<OutboundFrameInfo>,
    encode_max_width: u32,
    encode_max_height: u32,
    force_next_keyframe: bool,
    inbound_keyframe_needed: bool,
    last_keyframe_request: Option<Instant>,
    last_decoded_id: Option<u32>,
    observed_reassembly_drops: u64,
    budget: SendBudget,
    rate_started: Option<Instant>,
    // FPS is u8 and the rate window is one second. The explicit cap additionally
    // bounds storage when callers repeatedly reset pacing with stop/start.
    rate_samples: VecDeque<(Instant, usize)>,
}

impl ScreenSharePipeline {
    pub fn new(
        capturer: Box<dyn FrameCapturer>,
        config: VideoEncoderConfig,
        stream_id: u8,
    ) -> Result<Self, VideoError> {
        let mut pipeline = Self::with_components(
            capturer,
            Box::new(LanVoxScreenCodec::new()),
            Box::new(LanVoxScreenCodec::new()),
            config,
            stream_id,
        )?;
        pipeline.set_codec_backends("software_lanvox_screen", "software_lanvox_screen");
        Ok(pipeline)
    }

    /// Injection point for hardware encoders/decoders and deterministic capture.
    /// The caller must negotiate the codec; payloads are never mislabeled H.264.
    pub fn with_components(
        capturer: Box<dyn FrameCapturer>,
        mut encoder: Box<dyn VideoEncoder>,
        decoder: Box<dyn VideoDecoder>,
        config: VideoEncoderConfig,
        stream_id: u8,
    ) -> Result<Self, VideoError> {
        rgba_len(u32::from(config.width), u32::from(config.height))?;
        if config.max_b_frames != 0 {
            return Err(VideoError::InvalidConfig(
                "screen sharing requires zero B-frames",
            ));
        }
        let codec = encoder.codec();
        if codec != decoder.codec() || !config.preferred_codecs.contains(&codec) {
            return Err(VideoError::InvalidConfig(
                "pipeline codec must be negotiated for both directions",
            ));
        }
        let pacer = FramePacer::new(config.target_fps)?;
        encoder.set_target_bitrate_kbps(config.max_bitrate_kbps)?;
        Ok(Self {
            capturer,
            encoder,
            decoder,
            pacer,
            packetizer: VideoPacketizer::new(stream_id),
            depacketizer: VideoDepacketizer::new(stream_id, codec),
            controller: BitrateController::new(&config),
            telemetry: VideoTelemetry {
                active: true,
                target_fps: config.target_fps,
                encoder_backend: "external_unknown".into(),
                decoder_backend: "external_unknown".into(),
                ..VideoTelemetry::default()
            },
            preview: None,
            last_outbound_info: None,
            encode_max_width: u32::from(config.width),
            encode_max_height: u32::from(config.height),
            force_next_keyframe: true,
            inbound_keyframe_needed: false,
            last_keyframe_request: None,
            last_decoded_id: None,
            observed_reassembly_drops: 0,
            budget: SendBudget::default(),
            rate_started: None,
            rate_samples: VecDeque::new(),
        })
    }

    pub fn set_source(&mut self, source: &CaptureSourceDescriptor) {
        self.telemetry.source_id = Some(source.id.clone());
        self.telemetry.source_title = Some(source.title.clone());
    }

    /// Identify injected codec implementations without guessing from wire codec
    /// names. The caller knows whether a plugin actually uses CPU or hardware.
    pub fn set_codec_backends(&mut self, encoder: &str, decoder: &str) {
        self.telemetry.encoder_backend = encoder.into();
        self.telemetry.decoder_backend = decoder.into();
    }

    pub fn set_max_payload_bytes(&mut self, limit: usize) -> Result<(), VideoError> {
        self.packetizer.set_max_payload_bytes(limit)
    }

    pub fn start(&mut self) {
        if !self.telemetry.active {
            self.telemetry.active = true;
            // This FPS was validated at construction, so resetting cannot fail.
            let _ = self.pacer.set_target_fps(self.telemetry.target_fps);
            self.budget = SendBudget::default();
            self.force_next_keyframe = true;
        }
        self.clear_error();
    }

    pub fn stop(&mut self) {
        self.telemetry.active = false;
        self.rate_started = None;
        self.rate_samples.clear();
        self.last_outbound_info = None;
    }

    pub fn last_outbound_frame_info(&self) -> Option<OutboundFrameInfo> {
        self.last_outbound_info
    }

    pub fn clear_error(&mut self) {
        self.telemetry.last_error = None;
    }

    /// A borrowed snapshot avoids a full-frame copy for each telemetry/UI poll.
    /// Callers needing an owned snapshot can clone it explicitly.
    pub fn latest_preview_frame(&self) -> Option<&CapturedFrame> {
        self.preview.as_ref()
    }

    pub fn telemetry(&self) -> VideoTelemetry {
        self.telemetry_at(Instant::now())
    }

    /// Snapshot variant for a caller-supplied monotonic clock. Idle/stopped rates
    /// naturally become zero, without a timer or a stale cached FPS value.
    pub fn telemetry_at(&self, now: Instant) -> VideoTelemetry {
        let mut telemetry = self.telemetry.clone();
        if telemetry.active {
            let elapsed = self.rate_started.map_or(Duration::ZERO, |start| {
                now.saturating_duration_since(start).min(RATE_WINDOW)
            });
            if !elapsed.is_zero() {
                let (frames, bytes) = self
                    .rate_samples
                    .iter()
                    .filter(|(at, _)| *at <= now && now.duration_since(*at) < RATE_WINDOW)
                    .fold((0_u64, 0_u64), |(frames, bytes), (_, size)| {
                        (frames + 1, bytes + *size as u64)
                    });
                telemetry.actual_fps = (frames as f64 / elapsed.as_secs_f64()) as f32;
                telemetry.bitrate_kbps =
                    (bytes as f64 * 8.0 / elapsed.as_secs_f64() / 1000.0).round() as u32;
            }
        }
        telemetry
    }

    pub fn target_bitrate_kbps(&self) -> u32 {
        self.controller.target_bitrate_kbps()
    }

    pub fn time_until_next_frame(&self, now: Instant) -> Duration {
        self.pacer.time_until_next_frame(now)
    }

    /// Apply a remote PLI/FIR to the OUTBOUND encoder, without resetting frame IDs.
    pub fn request_keyframe(&mut self) {
        self.force_next_keyframe = true;
    }

    /// Take an INBOUND recovery request for the caller to forward to the remote
    /// encoder. It must not accidentally force this peer's unrelated outbound
    /// stream. Coalesced/rate-limited requests remain pending during the cooldown.
    pub fn take_keyframe_request(&mut self) -> bool {
        self.take_keyframe_request_at(Instant::now())
    }

    pub fn take_keyframe_request_at(&mut self, now: Instant) -> bool {
        if !self.telemetry.active
            || !self.inbound_keyframe_needed
            || self.last_keyframe_request.is_some_and(|previous| {
                now.saturating_duration_since(previous) < KEYFRAME_REQUEST_INTERVAL
            })
        {
            return false;
        }
        self.inbound_keyframe_needed = false;
        self.last_keyframe_request = Some(now);
        true
    }

    pub fn apply_feedback(
        &mut self,
        rtt_ms: u32,
        loss_ratio: f32,
    ) -> Result<BitrateDecision, VideoError> {
        self.apply_feedback_at(rtt_ms, loss_ratio, Instant::now())
    }

    pub fn apply_feedback_at(
        &mut self,
        rtt_ms: u32,
        loss_ratio: f32,
        now: Instant,
    ) -> Result<BitrateDecision, VideoError> {
        let max_wire = self.max_wire_frame_bytes();
        self.budget
            .refill(now, self.target_bitrate_kbps(), max_wire);
        let decision = self.controller.update_at(rtt_ms, loss_ratio, now);
        self.budget.tokens = self
            .budget
            .tokens
            .min(SendBudget::capacity(decision.target_bitrate_kbps, max_wire));
        if decision.request_keyframe {
            self.request_keyframe();
        }
        if let Err(error) = self
            .encoder
            .set_target_bitrate_kbps(decision.target_bitrate_kbps)
        {
            self.telemetry.last_error = Some(error.to_string());
            return Err(error);
        }
        Ok(decision)
    }

    pub fn poll_outbound(&mut self) -> Result<Option<Vec<VideoPacket>>, VideoError> {
        self.poll_outbound_at(Instant::now())
    }

    /// Cheap early polls do not capture, advance the codec, or count as drops.
    /// Missed slots are skipped instead of producing catch-up bursts.
    pub fn poll_outbound_at(
        &mut self,
        now: Instant,
    ) -> Result<Option<Vec<VideoPacket>>, VideoError> {
        self.evict_inbound_at(now);
        if !self.telemetry.active {
            return Ok(None);
        }
        let missed = self.pacer.missed_frame_slots(now);
        if !self.pacer.should_capture(now) {
            return Ok(None);
        }
        self.telemetry.dropped_frames = self.telemetry.dropped_frames.saturating_add(missed);
        self.budget
            .refill(now, self.target_bitrate_kbps(), self.max_wire_frame_bytes());
        if self.target_bitrate_kbps() == 0 || self.budget.tokens < MIN_WIRE_FRAME_BYTES as f64 {
            self.drop_outbound();
            return Ok(None);
        }
        match self.capture_and_packetize(now) {
            Ok(packets) => Ok(packets),
            Err(error) => {
                self.drop_outbound();
                self.telemetry.last_error = Some(error.to_string());
                Err(error)
            }
        }
    }

    fn capture_and_packetize(
        &mut self,
        now: Instant,
    ) -> Result<Option<Vec<VideoPacket>>, VideoError> {
        let capture_started = Instant::now();
        let capture_result = (|| {
            let mut frame = self.capturer.capture_frame()?;
            frame.validate()?;
            if frame.width > self.encode_max_width || frame.height > self.encode_max_height {
                frame = resize_rgba_to_fit(&frame, self.encode_max_width, self.encode_max_height)?;
            }
            Ok::<_, VideoError>(frame)
        })();
        self.telemetry
            .capture_timing
            .observe(capture_started.elapsed());
        let mut frame = capture_result?;
        let codec = self.encoder.codec();
        let capacity =
            SendBudget::capacity(self.target_bitrate_kbps(), self.max_wire_frame_bytes());
        let mut force = self.force_next_keyframe;
        let encoded = loop {
            let encode_started = Instant::now();
            let encode_result = self.encoder.encode(&frame, force);
            self.telemetry
                .encode_timing
                .observe(encode_started.elapsed());
            let encoded = match encode_result {
                Ok(encoded) => encoded,
                Err(VideoError::FrameSkipped) => {
                    // No reference was advanced. Do not retry this capture or
                    // turn normal rate control into an IDR/encoding-error storm.
                    // Preserve a PLI/start request (or an unsent resize retry).
                    self.force_next_keyframe |= force;
                    self.telemetry.dropped_frames = self.telemetry.dropped_frames.saturating_add(1);
                    return Ok(None);
                }
                Err(error) => return Err(error),
            };
            if encoded.codec != codec || encoded.payload.is_empty() || (force && !encoded.keyframe)
            {
                return Err(VideoError::InvalidEncodedFrame(
                    "encoder violated codec/keyframe contract",
                ));
            }
            let wire_bytes = self.wire_frame_bytes(encoded.payload.len());
            if encoded.payload.len() <= self.packetizer.max_payload_bytes() * usize::from(u8::MAX)
                && wire_bytes as f64 <= capacity
            {
                break encoded;
            }
            if !encoded.payload.starts_with(b"LVSC")
                || codec != VideoCodec::LanVoxScreen
                || (frame.width == 1 && frame.height == 1)
            {
                self.drop_outbound();
                return Ok(None);
            }
            // Strictly decreases at least one dimension on every retry. Persist
            // the bound so an unchanged large screen sends deltas next time,
            // instead of repeatedly bouncing between large/small keyframes.
            self.encode_max_width = (frame.width / 2).max(1);
            self.encode_max_height = (frame.height / 2).max(1);
            frame = resize_rgba_to_fit(&frame, self.encode_max_width, self.encode_max_height)?;
            force = true; // A discarded encode is never a transmitted reference.
        };
        let wire_bytes = self.wire_frame_bytes(encoded.payload.len());
        if wire_bytes as f64 > self.budget.tokens {
            self.drop_outbound();
            return Ok(None);
        }
        let packets = self.packetizer.packetize(&encoded)?;
        self.last_outbound_info = OutboundFrameInfo::from_encoded(&encoded);
        self.budget.tokens -= wire_bytes as f64;
        self.force_next_keyframe = false;
        self.telemetry.encoded_frames = self.telemetry.encoded_frames.saturating_add(1);
        self.telemetry.packets_sent = self
            .telemetry
            .packets_sent
            .saturating_add(packets.len() as u64);
        if encoded.keyframe {
            self.telemetry.keyframes_sent = self.telemetry.keyframes_sent.saturating_add(1);
        }
        self.publish_preview(frame);
        self.rate_started.get_or_insert(now);
        while self
            .rate_samples
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= RATE_WINDOW)
        {
            self.rate_samples.pop_front();
        }
        if self.rate_samples.len() == 256 {
            self.rate_samples.pop_front();
        }
        self.rate_samples.push_back((now, wire_bytes));
        Ok(Some(packets))
    }

    fn drop_outbound(&mut self) {
        self.telemetry.dropped_frames = self.telemetry.dropped_frames.saturating_add(1);
        // Conservative even when no encode happened: plugin encoders may have
        // advanced internal state before reporting an error.
        self.force_next_keyframe = true;
    }

    fn wire_frame_bytes(&self, payload_bytes: usize) -> usize {
        payload_bytes.saturating_add(
            payload_bytes.div_ceil(self.packetizer.max_payload_bytes()) * MEDIA_HEADER_LEN,
        )
    }

    fn max_wire_frame_bytes(&self) -> usize {
        (self.packetizer.max_payload_bytes() + MEDIA_HEADER_LEN) * usize::from(u8::MAX)
    }

    pub fn receive_packet(
        &mut self,
        packet: &VideoPacket,
    ) -> Result<Option<CapturedFrame>, VideoError> {
        self.receive_packet_at(packet, Instant::now())
    }

    pub fn receive_packet_at(
        &mut self,
        packet: &VideoPacket,
        now: Instant,
    ) -> Result<Option<CapturedFrame>, VideoError> {
        if !self.telemetry.active {
            return Ok(None);
        }
        self.telemetry.packets_received = self.telemetry.packets_received.saturating_add(1);
        let result = self
            .depacketizer
            .push_at(packet.header, &packet.payload, now);
        self.account_reassembly_drops();
        let encoded = match result {
            Ok(Some(encoded)) => encoded,
            Ok(None) => return Ok(None),
            Err(error) => {
                // A bad datagram does not invalidate previously accepted fragments.
                self.telemetry.last_error = Some(error.to_string());
                return Err(error);
            }
        };
        if self.last_decoded_id.is_some_and(|previous| {
            let distance = encoded.frame_id.wrapping_sub(previous);
            distance == 0 || distance >= (1_u32 << 31)
        }) {
            self.telemetry.dropped_frames = self.telemetry.dropped_frames.saturating_add(1);
            return Ok(None); // Late frames must not roll the decoder back or cause PLI storms.
        }
        let decode_started = Instant::now();
        let decode_result = self.decoder.decode(&encoded).and_then(|frame| {
            frame.validate()?;
            Ok(frame)
        });
        self.telemetry
            .decode_timing
            .observe(decode_started.elapsed());
        match decode_result {
            Ok(frame) => {
                self.last_decoded_id = Some(encoded.frame_id);
                self.telemetry.frames_decoded = self.telemetry.frames_decoded.saturating_add(1);
                self.inbound_keyframe_needed = false;
                self.publish_preview(frame.clone());
                Ok(Some(frame))
            }
            Err(error) => {
                self.telemetry.dropped_frames = self.telemetry.dropped_frames.saturating_add(1);
                self.inbound_keyframe_needed = true;
                self.telemetry.last_error = Some(error.to_string());
                Err(error)
            }
        }
    }

    /// Call on idle receive-only sessions too; outbound polling also expires
    /// inbound frames. Returns newly expired partial assemblies, not datagrams.
    pub fn evict_inbound_at(&mut self, now: Instant) -> usize {
        let expired = self.depacketizer.evict_stale(now);
        self.account_reassembly_drops();
        expired
    }

    fn account_reassembly_drops(&mut self) {
        let dropped = self.depacketizer.dropped_frames();
        let newly_dropped = dropped.saturating_sub(self.observed_reassembly_drops);
        self.observed_reassembly_drops = dropped;
        self.telemetry.dropped_frames = self.telemetry.dropped_frames.saturating_add(newly_dropped);
        if newly_dropped != 0 {
            self.inbound_keyframe_needed = true;
            self.telemetry.last_error = Some(VideoError::KeyframeRequired.to_string());
        }
    }

    fn publish_preview(&mut self, frame: CapturedFrame) {
        self.telemetry.width = frame.width;
        self.telemetry.height = frame.height;
        self.preview = Some(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CaptureSource, CaptureSourceKind, SyntheticCapturer};

    fn config() -> VideoEncoderConfig {
        VideoEncoderConfig {
            width: 320,
            height: 180,
            target_fps: 20,
            ..VideoEncoderConfig::default()
        }
    }

    fn pipeline() -> ScreenSharePipeline {
        ScreenSharePipeline::new(
            Box::new(SyntheticCapturer::new(320, 180).unwrap()),
            config(),
            7,
        )
        .unwrap()
    }

    #[test]
    fn outbound_metadata_reports_actual_coded_dimensions_and_shared_codec_timeline() {
        let timeline = crate::FrameTimeline::new();
        let config = VideoEncoderConfig {
            width: 65,
            height: 33,
            ..config()
        };
        let mut pipeline = ScreenSharePipeline::with_components(
            Box::new(SyntheticCapturer::new(65, 33).unwrap()),
            Box::new(
                crate::h264::H264ScreenEncoder::new(&config)
                    .unwrap()
                    .with_frame_timeline(timeline.clone()),
            ),
            Box::new(LanVoxScreenCodec::new()),
            config.clone(),
            2,
        )
        .unwrap();
        assert!(pipeline.last_outbound_frame_info().is_none());
        let packets = pipeline.poll_outbound_at(Instant::now()).unwrap().unwrap();
        let info = pipeline.last_outbound_frame_info().unwrap();
        assert_eq!((info.width, info.height, info.frame_id), (64, 32, 0));
        assert_eq!(info.codec, VideoCodec::LanVoxScreen);
        assert!(info.keyframe);
        let mut registry = crate::RemoteVideoRegistry::new();
        for packet in packets {
            registry.receive_packet("peer", packet).unwrap();
        }
        assert_eq!(
            registry.latest_frame("peer").map(|f| (f.width, f.height)),
            Some((64, 32))
        );
        pipeline.stop();
        assert!(pipeline.last_outbound_frame_info().is_none());
        let mut replacement = ScreenSharePipeline::with_components(
            Box::new(SyntheticCapturer::new(65, 33).unwrap()),
            Box::new(LanVoxScreenCodec::new().with_frame_timeline(timeline)),
            Box::new(LanVoxScreenCodec::new()),
            config,
            2,
        )
        .unwrap();
        let packets = replacement
            .poll_outbound_at(Instant::now())
            .unwrap()
            .unwrap();
        let info = replacement.last_outbound_frame_info().unwrap();
        assert_eq!((info.width, info.height, info.frame_id), (65, 33, 1));
        assert!(info.keyframe);
        for packet in packets {
            registry.receive_packet("peer", packet).unwrap();
        }
        assert_eq!(
            registry.latest_frame("peer").map(|f| (f.width, f.height)),
            Some((65, 33))
        );
    }

    #[test]
    fn stage_timing_uses_bounded_ewma_rejects_invalid_samples_and_saturates_count() {
        let mut timing = StageTiming::default();
        assert_eq!(timing.last_ms, None);
        assert_eq!(timing.ewma_ms, None);
        timing.observe(Duration::from_millis(10));
        timing.observe(Duration::from_millis(20));
        assert_eq!(timing.samples, 2);
        assert_eq!(timing.last_ms, Some(20.0));
        assert_eq!(timing.ewma_ms, Some(12.0));
        let valid = timing.clone();
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            timing.observe_ms(invalid);
        }
        assert_eq!(timing, valid);
        timing.samples = u64::MAX;
        timing.observe(Duration::ZERO);
        assert_eq!(timing.samples, u64::MAX);
        assert_eq!(timing.last_ms, Some(0.0));
        assert_eq!(timing.ewma_ms, Some(9.6));
    }

    #[test]
    fn legacy_video_telemetry_defaults_only_new_measurements_to_unmeasured() {
        let legacy = serde::de::value::MapDeserializer::<_, serde::de::value::Error>::new(
            [("encoded_frames", 17_u64), ("frames_decoded", 9)].into_iter(),
        );
        let telemetry = VideoTelemetry::deserialize(legacy).unwrap();
        assert_eq!(telemetry.encoded_frames, 17);
        assert_eq!(telemetry.frames_decoded, 9);
        assert_eq!(telemetry.capture_timing, StageTiming::default());
        assert_eq!(telemetry.encode_timing, StageTiming::default());
        assert_eq!(telemetry.decode_timing, StageTiming::default());
        assert!(telemetry.encoder_backend.is_empty());
    }

    fn deliver(
        receiver: &mut ScreenSharePipeline,
        packets: &[VideoPacket],
        now: Instant,
    ) -> Option<CapturedFrame> {
        let mut frame = None;
        for packet in packets.iter().rev() {
            if let Some(decoded) = receiver.receive_packet_at(packet, now).unwrap() {
                assert!(frame.is_none());
                frame = Some(decoded);
            }
            assert!(receiver.receive_packet_at(packet, now).unwrap().is_none());
        }
        frame
    }

    #[test]
    fn synthetic_pipeline_loopback_paces_and_reports_cumulative_and_idle_telemetry() {
        fn assert_serde<T: Serialize + for<'de> Deserialize<'de>>() {}
        fn assert_send<T: Send>() {}
        assert_serde::<VideoTelemetry>();
        assert_send::<ScreenSharePipeline>();
        let mut sender = pipeline();
        let mut receiver = pipeline();
        sender.set_source(&CaptureSourceDescriptor {
            id: "synthetic:test".into(),
            title: "Test screen".into(),
            kind: CaptureSourceKind::Window,
            width: 320,
            height: 180,
            is_primary: false,
            source: CaptureSource::Window {
                hwnd: 1,
                title: "Test screen".into(),
            },
        });
        let start = Instant::now();
        let mut sent = 0;
        let mut wire_bytes = 0;
        let mut first_wire_bytes = 0;
        for index in 0..=20 {
            let now = start + Duration::from_millis(index * 50);
            let packets = sender.poll_outbound_at(now).unwrap().unwrap();
            assert_eq!(packets[0].header.flags.is_key_frame(), index == 0);
            let size = packets
                .iter()
                .map(|packet| MEDIA_HEADER_LEN + packet.payload.len())
                .sum::<usize>();
            wire_bytes += size;
            if index == 0 {
                first_wire_bytes = size;
            }
            sent += packets.len() as u64;
            let decoded = deliver(&mut receiver, &packets, now).unwrap();
            assert_eq!(&decoded, sender.latest_preview_frame().unwrap());
            assert!(sender.poll_outbound_at(now).unwrap().is_none());
        }
        let stats = sender.telemetry_at(start + Duration::from_secs(1));
        assert_eq!(stats.source_id.as_deref(), Some("synthetic:test"));
        assert_eq!(stats.source_title.as_deref(), Some("Test screen"));
        assert_eq!(
            (stats.width, stats.height, stats.target_fps),
            (320, 180, 20)
        );
        assert_eq!(stats.encoded_frames, 21);
        assert_eq!(stats.capture_timing.samples, 21);
        assert_eq!(stats.encode_timing.samples, 21);
        assert_eq!(stats.decode_timing.samples, 0);
        assert_eq!(stats.encoder_backend, "software_lanvox_screen");
        assert!(stats.capture_timing.last_ms.unwrap().is_finite());
        assert!(stats.encode_timing.ewma_ms.unwrap().is_finite());
        assert_eq!(stats.keyframes_sent, 1);
        assert_eq!(stats.dropped_frames, 0);
        assert_eq!(stats.packets_sent, sent);
        assert_eq!(stats.actual_fps, 20.0);
        assert_eq!(
            stats.bitrate_kbps,
            (((wire_bytes - first_wire_bytes) * 8) as f64 / 1000.0).round() as u32
        );
        let received = receiver.telemetry_at(start + Duration::from_secs(1));
        assert_eq!(received.frames_decoded, 21);
        assert_eq!(received.decode_timing.samples, 21);
        assert_eq!(received.capture_timing.samples, 0);
        assert!(received.decode_timing.last_ms.unwrap().is_finite());
        assert!(received.decode_timing.ewma_ms.unwrap().is_finite());
        assert_eq!(received.packets_received, sent * 2);
        assert_eq!(received.dropped_frames, 0);
        assert!(received.last_error.is_none());
        let idle = sender.telemetry_at(start + Duration::from_secs(3));
        assert_eq!(idle.actual_fps, 0.0);
        assert_eq!(idle.bitrate_kbps, 0);
        sender.stop();
        assert!(!sender.telemetry_at(start).active);
        assert!(sender
            .poll_outbound_at(start + Duration::from_secs(3))
            .unwrap()
            .is_none());
        sender.start();
        let packets = sender
            .poll_outbound_at(start + Duration::from_secs(3))
            .unwrap()
            .unwrap();
        assert!(packets[0].header.flags.is_key_frame());
        assert!(deliver(&mut receiver, &packets, start + Duration::from_secs(3)).is_some());
    }

    #[test]
    fn packet_loss_requests_remote_pli_and_forced_key_recovers_exact_pixels() {
        let mut sender = pipeline();
        let mut receiver = pipeline();
        let now = Instant::now();
        let key = sender.poll_outbound_at(now).unwrap().unwrap();
        deliver(&mut receiver, &key, now).unwrap();
        let lost = sender
            .poll_outbound_at(now + Duration::from_millis(50))
            .unwrap()
            .unwrap();
        assert!(!lost[0].header.flags.is_key_frame());
        let delta = sender
            .poll_outbound_at(now + Duration::from_millis(100))
            .unwrap()
            .unwrap();
        for packet in delta {
            let result = receiver.receive_packet_at(&packet, now + Duration::from_millis(100));
            if packet.header.flags.is_end_of_frame() {
                assert_eq!(result, Err(VideoError::KeyframeRequired));
            } else {
                assert!(result.unwrap().is_none());
            }
        }
        assert!(receiver.take_keyframe_request_at(now + Duration::from_millis(100)));
        assert!(!receiver.take_keyframe_request_at(now + Duration::from_millis(101)));
        sender.request_keyframe();
        let recovery = sender
            .poll_outbound_at(now + Duration::from_millis(150))
            .unwrap()
            .unwrap();
        assert!(recovery[0].header.flags.is_key_frame());
        let decoded = deliver(&mut receiver, &recovery, now + Duration::from_millis(150)).unwrap();
        assert_eq!(&decoded, sender.latest_preview_frame().unwrap());
        assert_eq!(receiver.telemetry_at(now).frames_decoded, 2);
        assert_eq!(receiver.telemetry_at(now).dropped_frames, 1);
        // Late old frames are discarded, never decoded or used to request PLI.
        assert!(deliver(&mut receiver, &lost, now + Duration::from_millis(200)).is_none());
        assert!(!receiver.take_keyframe_request_at(now + Duration::from_secs(2)));
    }

    #[test]
    fn partial_frame_timeouts_are_counted_once_and_request_recovery_when_idle() {
        let mut sender = pipeline();
        let mut receiver = pipeline();
        let now = Instant::now();
        let key = sender.poll_outbound_at(now).unwrap().unwrap();
        assert!(key.len() > 1);
        receiver.receive_packet_at(&key[0], now).unwrap();
        assert_eq!(receiver.evict_inbound_at(now + Duration::from_secs(1)), 1);
        assert_eq!(receiver.evict_inbound_at(now + Duration::from_secs(2)), 0);
        assert_eq!(receiver.telemetry_at(now).dropped_frames, 1);
        assert!(receiver.take_keyframe_request_at(now + Duration::from_secs(2)));
        let mut bad = key[0].clone();
        bad.header.payload_len += 1;
        assert!(receiver
            .receive_packet_at(&bad, now + Duration::from_secs(2))
            .is_err());
        assert_eq!(receiver.telemetry_at(now).dropped_frames, 1); // Datagrams aren't frames.
    }

    #[test]
    fn late_capture_slots_count_drops_but_early_polls_do_not() {
        let mut pipeline = pipeline();
        let now = Instant::now();
        pipeline.poll_outbound_at(now).unwrap().unwrap();
        for _ in 0..100 {
            assert!(pipeline.poll_outbound_at(now).unwrap().is_none());
        }
        assert_eq!(pipeline.telemetry_at(now).dropped_frames, 0);
        pipeline
            .poll_outbound_at(now + Duration::from_millis(210))
            .unwrap()
            .unwrap();
        assert_eq!(pipeline.telemetry_at(now).dropped_frames, 3);
        assert_eq!(
            pipeline.time_until_next_frame(now + Duration::from_millis(210)),
            Duration::from_millis(40)
        );
    }

    struct FixedCapturer(CapturedFrame);
    impl FrameCapturer for FixedCapturer {
        fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn oversized_noise_is_bounded_downscaled_and_subsequent_unchanged_frames_are_tiny_deltas() {
        let mut frame = SyntheticCapturer::new(1280, 720)
            .unwrap()
            .capture_frame()
            .unwrap();
        let mut state = 79_u32;
        for byte in &mut frame.rgba {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            *byte = state as u8;
        }
        let config = VideoEncoderConfig {
            width: 1280,
            height: 720,
            ..config()
        };
        let mut sender =
            ScreenSharePipeline::new(Box::new(FixedCapturer(frame.clone())), config, 7).unwrap();
        let mut receiver = pipeline();
        let now = Instant::now();
        let key = sender.poll_outbound_at(now).unwrap().unwrap();
        assert!(key.len() <= 255);
        let decoded = deliver(&mut receiver, &key, now).unwrap();
        assert!(decoded.width < frame.width && decoded.height < frame.height);
        assert_eq!(
            decoded,
            resize_rgba_to_fit(&frame, decoded.width, decoded.height).unwrap()
        );
        let delta = sender
            .poll_outbound_at(now + Duration::from_millis(50))
            .unwrap()
            .unwrap();
        assert!(!delta[0].header.flags.is_key_frame());
        assert_eq!(delta.len(), 1);
        assert_eq!(delta[0].payload.len(), 36);
        assert_eq!(
            deliver(&mut receiver, &delta, now + Duration::from_millis(50)).unwrap(),
            decoded
        );
        assert_eq!(sender.telemetry_at(now).encoded_frames, 2);
        assert_eq!(sender.telemetry_at(now).dropped_frames, 0);
    }

    #[test]
    fn congestion_feedback_changes_budget_and_forces_recovery_keys() {
        let mut sender = pipeline();
        let now = Instant::now();
        sender.poll_outbound_at(now).unwrap().unwrap();
        let feedback = sender.apply_feedback_at(50, 0.2, now).unwrap();
        assert!(feedback.request_keyframe);
        assert_eq!(feedback.target_bitrate_kbps, 6_500);
        assert_eq!(sender.target_bitrate_kbps(), 6_500);
        let packets = sender
            .poll_outbound_at(now + Duration::from_millis(50))
            .unwrap()
            .unwrap();
        assert!(packets[0].header.flags.is_key_frame());
        assert!(
            !sender
                .apply_feedback_at(50, 0.2, now)
                .unwrap()
                .request_keyframe
        );
    }

    #[test]
    fn zero_budget_and_invalid_configs_do_not_publish_frames() {
        let mut config = config();
        config.max_bitrate_kbps = 0;
        let mut sender =
            ScreenSharePipeline::new(Box::new(SyntheticCapturer::new(1, 1).unwrap()), config, 7)
                .unwrap();
        assert!(sender.poll_outbound().unwrap().is_none());
        let stats = sender.telemetry();
        assert_eq!(stats.encoded_frames, 0);
        assert_eq!(stats.dropped_frames, 1);
        assert!(sender.latest_preview_frame().is_none());
        for bad_config in [
            VideoEncoderConfig {
                width: 0,
                ..self::config()
            },
            VideoEncoderConfig {
                target_fps: 0,
                ..self::config()
            },
            VideoEncoderConfig {
                max_b_frames: 1,
                ..self::config()
            },
            VideoEncoderConfig {
                preferred_codecs: vec![VideoCodec::H264],
                ..self::config()
            },
        ] {
            assert!(ScreenSharePipeline::new(
                Box::new(SyntheticCapturer::new(1, 1).unwrap()),
                bad_config,
                7
            )
            .is_err());
        }
    }

    struct FailedCapture;
    impl FrameCapturer for FailedCapture {
        fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
            Err(VideoError::CaptureFailed("injected".into()))
        }
    }

    struct FailedEncoder;

    struct SkippingEncoder {
        codec: LanVoxScreenCodec,
        forced: std::sync::Arc<std::sync::Mutex<Vec<bool>>>,
    }

    impl VideoEncoder for SkippingEncoder {
        fn encode(
            &mut self,
            frame: &CapturedFrame,
            force_keyframe: bool,
        ) -> Result<crate::EncodedVideoFrame, VideoError> {
            let call = {
                let mut forced = self.forced.lock().unwrap();
                let call = forced.len();
                forced.push(force_keyframe);
                call
            };
            if matches!(call, 1 | 2 | 4) {
                return Err(VideoError::FrameSkipped);
            }
            self.codec.encode(frame, force_keyframe)
        }

        fn codec(&self) -> VideoCodec {
            VideoCodec::LanVoxScreen
        }
    }

    #[test]
    fn codec_skips_do_not_retry_or_force_keys_and_preserve_pending_key_requests() {
        let forced = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut sender = ScreenSharePipeline::with_components(
            Box::new(SyntheticCapturer::new(320, 180).unwrap()),
            Box::new(SkippingEncoder {
                codec: LanVoxScreenCodec::new(),
                forced: forced.clone(),
            }),
            Box::new(LanVoxScreenCodec::new()),
            config(),
            7,
        )
        .unwrap();
        let mut receiver = pipeline();
        let start = Instant::now();
        for call in 0..6_u64 {
            if call == 4 {
                sender.request_keyframe();
            }
            let now = start + Duration::from_millis(call * 50);
            let result = sender.poll_outbound_at(now).unwrap();
            if matches!(call, 1 | 2 | 4) {
                assert!(result.is_none());
            } else {
                let packets = result.unwrap();
                assert_eq!(packets[0].header.flags.is_key_frame(), call != 3);
                assert!(deliver(&mut receiver, &packets, now).is_some());
            }
            assert_eq!(forced.lock().unwrap().len(), (call + 1) as usize);
            assert!(sender.telemetry_at(now).last_error.is_none());
        }
        assert_eq!(
            *forced.lock().unwrap(),
            [true, false, false, false, true, true]
        );
        let stats = sender.telemetry_at(start + Duration::from_millis(250));
        assert_eq!(stats.encoded_frames, 3);
        assert_eq!(stats.dropped_frames, 3);
        assert_eq!(stats.keyframes_sent, 2);
        assert_eq!(stats.encode_timing.samples, 6);
        assert_eq!(receiver.telemetry_at(start).frames_decoded, 3);
        assert_eq!(receiver.telemetry_at(start).dropped_frames, 0);
    }

    impl VideoEncoder for FailedEncoder {
        fn encode(
            &mut self,
            _frame: &CapturedFrame,
            _force_keyframe: bool,
        ) -> Result<crate::EncodedVideoFrame, VideoError> {
            Err(VideoError::InvalidEncodedFrame("injected encode failure"))
        }

        fn codec(&self) -> VideoCodec {
            VideoCodec::LanVoxScreen
        }
    }

    #[test]
    fn injected_encoder_failure_records_processing_time_without_publishing_a_frame() {
        let mut sender = ScreenSharePipeline::with_components(
            Box::new(SyntheticCapturer::new(320, 180).unwrap()),
            Box::new(FailedEncoder),
            Box::new(LanVoxScreenCodec::new()),
            config(),
            7,
        )
        .unwrap();
        assert!(sender.poll_outbound().is_err());
        let stats = sender.telemetry();
        assert_eq!(stats.encoder_backend, "external_unknown");
        assert_eq!(stats.capture_timing.samples, 1);
        assert_eq!(stats.encode_timing.samples, 1);
        assert!(stats.encode_timing.last_ms.unwrap().is_finite());
        assert_eq!(stats.encoded_frames, 0);
        assert_eq!(stats.packets_sent, 0);
        assert_eq!(stats.dropped_frames, 1);
    }

    #[test]
    fn capture_errors_are_visible_and_never_counted_as_encoded_or_sent_frames() {
        let mut sender = ScreenSharePipeline::new(Box::new(FailedCapture), config(), 7).unwrap();
        assert!(sender.poll_outbound().is_err());
        let stats = sender.telemetry();
        assert!(stats.last_error.unwrap().contains("injected"));
        assert_eq!(stats.dropped_frames, 1);
        assert_eq!(stats.encoded_frames, 0);
        assert_eq!(stats.capture_timing.samples, 1);
        assert_eq!(stats.encode_timing.samples, 0);
        assert!(stats.capture_timing.last_ms.unwrap().is_finite());
        assert_eq!(stats.packets_sent, 0);
        sender.clear_error();
        assert!(sender.telemetry().last_error.is_none());
    }
}
