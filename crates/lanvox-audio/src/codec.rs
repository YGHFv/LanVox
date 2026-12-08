//! Independent 20 ms mono blocks. IMA-ADPCM fits one safe QUIC datagram (484
//! bytes); PCM16 is useful for lossless local/testing paths (1920 bytes) and must
//! not be sent unfragmented over a 1200-byte transport.

use crate::{AudioError, FRAME_SAMPLES};

#[derive(Debug, Clone, PartialEq)]
pub struct AudioFrame {
    /// Normalized mono samples, at 48 kHz. Hardware stereo is downmixed at ingress.
    pub samples: [f32; FRAME_SAMPLES],
}

impl Default for AudioFrame {
    fn default() -> Self {
        Self {
            samples: [0.0; FRAME_SAMPLES],
        }
    }
}

impl AudioFrame {
    pub fn from_slice(samples: &[f32]) -> Result<Self, AudioError> {
        let samples = samples
            .try_into()
            .map_err(|_| AudioError::InvalidFrame("expected 960 mono samples"))?;
        Ok(Self { samples })
    }

    pub fn is_silent(&self) -> bool {
        self.samples.iter().all(|x| x.abs() < 1e-6)
    }
}

/// Wire markers live in the first voice payload byte, not in MediaFlags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CodecKind {
    Pcm16 = 0,
    ImaAdpcm = 1,
    Opus = 2,
}

impl TryFrom<u8> for CodecKind {
    type Error = AudioError;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Pcm16),
            1 => Ok(Self::ImaAdpcm),
            2 => Ok(Self::Opus),
            other => Err(AudioError::UnsupportedCodec(other)),
        }
    }
}

impl CodecKind {
    pub fn payload_len(self) -> usize {
        match self {
            Self::Pcm16 => FRAME_SAMPLES * 2,
            Self::ImaAdpcm => 4 + FRAME_SAMPLES / 2,
            Self::Opus => panic!("Opus has variable payload length; use payload_bounds"),
        }
    }

    pub fn payload_bounds(self) -> (usize, usize) {
        match self {
            Self::Opus => (1, MAX_OPUS_PAYLOAD_BYTES),
            fixed => (fixed.payload_len(), fixed.payload_len()),
        }
    }

    pub fn validate_payload(self, payload: &[u8]) -> Result<(), AudioError> {
        let (min, max) = self.payload_bounds();
        if !(min..=max).contains(&payload.len()) {
            return Err(AudioError::InvalidFrame("invalid codec payload length"));
        }
        match self {
            Self::Pcm16 => Ok(()),
            Self::ImaAdpcm if payload[2] <= 88 && payload[3] == 0 => Ok(()),
            Self::ImaAdpcm => Err(AudioError::InvalidFrame("invalid IMA-ADPCM block")),
            Self::Opus => validate_opus(payload),
        }
    }

    pub fn create(self) -> Result<Box<dyn VoiceCodec>, AudioError> {
        Ok(match self {
            Self::Pcm16 => Box::<Pcm16Codec>::default(),
            Self::ImaAdpcm => Box::<ImaAdpcmCodec>::default(),
            Self::Opus => Box::new(OpusCodec::new(48)?),
        })
    }
}

pub const MAX_OPUS_PAYLOAD_BYTES: usize = 512;

#[cfg(feature = "opus-voice")]
fn validate_opus(payload: &[u8]) -> Result<(), AudioError> {
    let invalid = || AudioError::InvalidFrame("invalid Opus mono 20 ms packet");
    opus::packet::parse(payload).map_err(|_| invalid())?;
    if opus::packet::get_nb_channels(payload).map_err(|_| invalid())? != opus::Channels::Mono
        || opus::packet::get_nb_samples(payload, 48_000).map_err(|_| invalid())? != FRAME_SAMPLES
    {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(not(feature = "opus-voice"))]
fn validate_opus(_: &[u8]) -> Result<(), AudioError> {
    Err(AudioError::UnsupportedCodec(CodecKind::Opus as u8))
}

#[cfg(feature = "opus-voice")]
pub(crate) fn opus_packet_has_lbrr(payload: &[u8]) -> Result<bool, AudioError> {
    // The native probe reads the TOC before parsing. Validate the nonempty,
    // bounded mono 20 ms packet before crossing the FFI boundary.
    CodecKind::Opus.validate_payload(payload)?;
    // SAFETY: `payload` remains live for the synchronous, read-only native
    // call; validation bounds its nonzero length to 512, which fits opus_int32.
    match unsafe { opusic_sys::opus_packet_has_lbrr(payload.as_ptr(), payload.len() as i32) } {
        1 => Ok(true),
        0 => Ok(false),
        _ => Err(AudioError::InvalidFrame("invalid Opus LBRR packet")),
    }
}

/// The constrained LanVox profile. Native Opus DTX stays off.
pub struct OpusCodec {
    #[cfg(feature = "opus-voice")]
    encoder: opus::Encoder,
    #[cfg(feature = "opus-voice")]
    decoder: opus::Decoder,
    losses: u8,
}

impl OpusCodec {
    pub fn new(bitrate_kbps: u32) -> Result<Self, AudioError> {
        Self::new_with_fec(bitrate_kbps, false)
    }

    /// Creates an Opus codec with per-session in-band FEC policy. The fixed
    /// packet-loss hint is intentionally bounded and is only sent when FEC is
    /// enabled; it does not change the negotiated payload format.
    pub fn new_with_fec(bitrate_kbps: u32, enable_fec: bool) -> Result<Self, AudioError> {
        if !(16..=96).contains(&bitrate_kbps) {
            return Err(AudioError::InvalidFrame("Opus bitrate must be 16..96 kbps"));
        }
        #[cfg(feature = "opus-voice")]
        {
            let fail = |_| AudioError::Codec("Opus initialization failed");
            let mut encoder =
                opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Voip)
                    .map_err(fail)?;
            encoder
                .set_bitrate(opus::Bitrate::Bits((bitrate_kbps * 1000) as i32))
                .map_err(fail)?;
            encoder.set_vbr(true).map_err(fail)?;
            encoder.set_vbr_constraint(true).map_err(fail)?;
            encoder.set_complexity(5).map_err(fail)?;
            encoder.set_inband_fec(enable_fec).map_err(fail)?;
            encoder.set_dtx(false).map_err(fail)?;
            encoder
                .set_packet_loss_perc(if enable_fec { 10 } else { 0 })
                .map_err(fail)?;
            let decoder = opus::Decoder::new(48_000, opus::Channels::Mono).map_err(fail)?;
            Ok(Self {
                encoder,
                decoder,
                losses: 0,
            })
        }
        #[cfg(not(feature = "opus-voice"))]
        {
            let _ = enable_fec;
            Err(AudioError::UnsupportedCodec(CodecKind::Opus as u8))
        }
    }
}

impl VoiceCodec for OpusCodec {
    fn kind(&self) -> CodecKind {
        CodecKind::Opus
    }

    fn encode(&mut self, frame: &AudioFrame) -> Result<Vec<u8>, AudioError> {
        #[cfg(feature = "opus-voice")]
        {
            let samples: [f32; FRAME_SAMPLES] = std::array::from_fn(|n| sanitize(frame.samples[n]));
            let mut output = vec![0; MAX_OPUS_PAYLOAD_BYTES];
            let length = self
                .encoder
                .encode_float(&samples, &mut output)
                .map_err(|_| AudioError::Codec("Opus encode failed"))?;
            output.truncate(length);
            CodecKind::Opus.validate_payload(&output)?;
            Ok(output)
        }
        #[cfg(not(feature = "opus-voice"))]
        {
            let _ = frame;
            Err(AudioError::UnsupportedCodec(2))
        }
    }

    fn decode(&mut self, payload: &[u8]) -> Result<AudioFrame, AudioError> {
        CodecKind::Opus.validate_payload(payload)?;
        #[cfg(feature = "opus-voice")]
        {
            let mut output = AudioFrame::default();
            let count = self
                .decoder
                .decode_float(payload, &mut output.samples, false)
                .map_err(|_| AudioError::Codec("Opus decode failed"))?;
            if count != FRAME_SAMPLES {
                return Err(AudioError::InvalidFrame("invalid Opus output duration"));
            }
            output.samples.iter_mut().for_each(|s| *s = sanitize(*s));
            self.losses = 0;
            Ok(output)
        }
        #[cfg(not(feature = "opus-voice"))]
        Err(AudioError::UnsupportedCodec(2))
    }

    fn decode_fec(&mut self, following_payload: &[u8]) -> Result<AudioFrame, AudioError> {
        CodecKind::Opus.validate_payload(following_payload)?;
        #[cfg(feature = "opus-voice")]
        {
            // libopus can return successful PLC for decode_fec=true when no
            // LBRR exists. Only an actual redundant frame counts as recovery;
            // reject before touching decoder state so the caller runs PLC once.
            if !opus_packet_has_lbrr(following_payload)? {
                return Err(AudioError::NoRedundancy);
            }
            let mut output = AudioFrame::default();
            let count = self
                .decoder
                .decode_float(following_payload, &mut output.samples, true)
                .map_err(|_| AudioError::Codec("Opus FEC decode failed"))?;
            if count != FRAME_SAMPLES {
                return Err(AudioError::InvalidFrame("invalid Opus FEC output duration"));
            }
            output.samples.iter_mut().for_each(|s| *s = sanitize(*s));
            self.losses = 0;
            Ok(output)
        }
        #[cfg(not(feature = "opus-voice"))]
        Err(AudioError::UnsupportedCodec(CodecKind::Opus as u8))
    }

    fn plc(&mut self) -> AudioFrame {
        self.losses = self.losses.saturating_add(1);
        let mut output = AudioFrame::default();
        #[cfg(feature = "opus-voice")]
        if self
            .decoder
            .decode_float(&[], &mut output.samples, false)
            .ok()
            != Some(FRAME_SAMPLES)
        {
            return AudioFrame::default();
        }
        let gain = if self.losses >= 10 {
            0.0
        } else {
            0.8_f32.powi(self.losses.into())
        };
        output
            .samples
            .iter_mut()
            .for_each(|s| *s = sanitize(*s) * gain);
        output
    }
}

fn sanitize(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

#[derive(Debug, Clone)]
pub struct EncodedAudioFrame {
    pub sequence: u16,
    /// 48 kHz sample clock, with wrapping arithmetic (not wall-clock time).
    pub timestamp: u32,
    pub codec: CodecKind,
    pub payload: Vec<u8>,
}

/// Both encodings describe one capture tick and share its sequence/sample clock.
#[derive(Debug, Clone)]
pub struct EncodedAudioVariants {
    pub legacy: EncodedAudioFrame,
    pub opus: Option<EncodedAudioFrame>,
}

pub trait VoiceCodec: Send {
    fn kind(&self) -> CodecKind;
    fn encode(&mut self, frame: &AudioFrame) -> Result<Vec<u8>, AudioError>;
    fn decode(&mut self, payload: &[u8]) -> Result<AudioFrame, AudioError>;
    /// Decodes the previous 20 ms frame from an Opus packet that carries
    /// in-band FEC. Non-Opus codecs do not have an FEC path.
    fn decode_fec(&mut self, _following_payload: &[u8]) -> Result<AudioFrame, AudioError> {
        Err(AudioError::Codec("codec does not support in-band FEC"))
    }
    /// Conceals one lost 20 ms block; bounded attenuation eventually silences it.
    fn plc(&mut self) -> AudioFrame;
}

#[derive(Default)]
struct Concealment {
    last: AudioFrame,
    losses: u8,
}

impl Concealment {
    fn decoded(&mut self, frame: &AudioFrame) {
        self.last = frame.clone();
        self.losses = 0;
    }

    fn next(&mut self) -> AudioFrame {
        self.losses = self.losses.saturating_add(1);
        let gain = if self.losses >= 10 {
            0.0
        } else {
            0.8_f32.powi(self.losses.into())
        };
        let mut frame = self.last.clone();
        for sample in &mut frame.samples {
            *sample *= gain;
        }
        frame
    }
}

fn to_pcm(sample: f32) -> i16 {
    if !sample.is_finite() {
        return 0;
    }
    (sample.clamp(-1.0, 1.0) * 32768.0)
        .round()
        .clamp(-32768.0, 32767.0) as i16
}

#[derive(Default)]
pub struct Pcm16Codec {
    concealment: Concealment,
}

impl VoiceCodec for Pcm16Codec {
    fn kind(&self) -> CodecKind {
        CodecKind::Pcm16
    }

    fn encode(&mut self, frame: &AudioFrame) -> Result<Vec<u8>, AudioError> {
        let mut output = Vec::with_capacity(self.kind().payload_len());
        for &sample in &frame.samples {
            output.extend_from_slice(&to_pcm(sample).to_le_bytes());
        }
        Ok(output)
    }

    fn decode(&mut self, payload: &[u8]) -> Result<AudioFrame, AudioError> {
        self.kind().validate_payload(payload)?;
        let mut frame = AudioFrame::default();
        for (sample, bytes) in frame.samples.iter_mut().zip(payload.chunks_exact(2)) {
            *sample = i16::from_le_bytes([bytes[0], bytes[1]]) as f32 / 32768.0;
        }
        self.concealment.decoded(&frame);
        Ok(frame)
    }

    fn plc(&mut self) -> AudioFrame {
        self.concealment.next()
    }
}

const INDEX: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];
const STEP: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

fn decode_nibble(code: u8, predictor: &mut i32, index: &mut i32) {
    let step = STEP[*index as usize];
    let mut difference = step >> 3;
    if code & 4 != 0 {
        difference += step;
    }
    if code & 2 != 0 {
        difference += step >> 1;
    }
    if code & 1 != 0 {
        difference += step >> 2;
    }
    *predictor = (*predictor
        + if code & 8 != 0 {
            -difference
        } else {
            difference
        })
    .clamp(-32768, 32767);
    *index = (*index + INDEX[(code & 7) as usize]).clamp(0, 88);
}

/// LanVox block layout: predictor i16 LE, step index u8, reserved zero u8,
/// then 959 low-nibble-first IMA deltas (last high nibble is padding). Every
/// block carries all decoder state, so a lost block cannot corrupt the next.
#[derive(Default)]
pub struct ImaAdpcmCodec {
    concealment: Concealment,
}

impl VoiceCodec for ImaAdpcmCodec {
    fn kind(&self) -> CodecKind {
        CodecKind::ImaAdpcm
    }

    fn encode(&mut self, frame: &AudioFrame) -> Result<Vec<u8>, AudioError> {
        let first = to_pcm(frame.samples[0]);
        let mut predictor = i32::from(first);
        let mut index = 32;
        let mut output = vec![0; self.kind().payload_len()];
        output[..2].copy_from_slice(&first.to_le_bytes());
        output[2] = index as u8;
        for (n, &sample) in frame.samples[1..].iter().enumerate() {
            let difference = i32::from(to_pcm(sample)) - predictor;
            let mut magnitude = difference.abs();
            let step = STEP[index as usize];
            let mut code = if difference < 0 { 8 } else { 0 };
            if magnitude >= step {
                code |= 4;
                magnitude -= step;
            }
            if magnitude >= step >> 1 {
                code |= 2;
                magnitude -= step >> 1;
            }
            if magnitude >= step >> 2 {
                code |= 1;
            }
            decode_nibble(code, &mut predictor, &mut index);
            output[4 + n / 2] |= code << ((n % 2) * 4);
        }
        Ok(output)
    }

    fn decode(&mut self, payload: &[u8]) -> Result<AudioFrame, AudioError> {
        self.kind().validate_payload(payload)?;
        let mut predictor = i32::from(i16::from_le_bytes([payload[0], payload[1]]));
        let mut index = i32::from(payload[2]);
        let mut frame = AudioFrame::default();
        frame.samples[0] = predictor as f32 / 32768.0;
        for (n, sample) in frame.samples[1..].iter_mut().enumerate() {
            let code = (payload[4 + n / 2] >> ((n % 2) * 4)) & 15;
            decode_nibble(code, &mut predictor, &mut index);
            *sample = predictor as f32 / 32768.0;
        }
        self.concealment.decoded(&frame);
        Ok(frame)
    }

    fn plc(&mut self) -> AudioFrame {
        self.concealment.next()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone() -> AudioFrame {
        AudioFrame {
            samples: std::array::from_fn(|n| {
                (n as f32 * std::f32::consts::TAU * 440.0 / 48_000.0).sin() * 0.4
            }),
        }
    }

    #[test]
    fn codecs_roundtrip_and_conceal_loss_independently() {
        for (kind, tolerance) in [(CodecKind::Pcm16, 0.00004), (CodecKind::ImaAdpcm, 0.015)] {
            let mut encoder = kind.create().unwrap();
            let mut decoder = kind.create().unwrap();
            assert!(decoder.plc().is_silent());
            let input = tone();
            let bytes = encoder.encode(&input).unwrap();
            assert_eq!(bytes.len(), kind.payload_len());
            let output = decoder.decode(&bytes).unwrap();
            let rmse = (input
                .samples
                .iter()
                .zip(output.samples)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f32>()
                / FRAME_SAMPLES as f32)
                .sqrt();
            assert!(rmse < tolerance, "{kind:?}: {rmse}");
            let concealed = decoder.plc();
            assert!((concealed.samples[100] - output.samples[100] * 0.8).abs() < 1e-6);
            for _ in 0..10 {
                decoder.plc();
            }
            assert!(decoder.plc().is_silent());
            assert_eq!(
                decoder.decode(&bytes).unwrap(),
                output,
                "new block recovers without prior state"
            );
        }
    }

    #[test]
    fn malformed_blocks_and_nonfinite_input_are_safe() {
        assert!(AudioFrame::from_slice(&[0.0; 10]).is_err());
        assert!(CodecKind::try_from(255).is_err());
        for kind in [CodecKind::Pcm16, CodecKind::ImaAdpcm] {
            let mut codec = kind.create().unwrap();
            assert!(codec.decode(&[]).is_err());
            let frame = AudioFrame {
                samples: [f32::NAN; FRAME_SAMPLES],
            };
            let encoded = codec.encode(&frame).unwrap();
            assert!(codec
                .decode(&encoded)
                .unwrap()
                .samples
                .iter()
                .all(|x| x.is_finite() && x.abs() <= 1.0));
        }
        let mut codec = ImaAdpcmCodec::default();
        let mut bytes = codec.encode(&tone()).unwrap();
        bytes[2] = 89;
        assert!(codec.decode(&bytes).is_err());
    }

    #[test]
    fn centralized_payload_validation_preserves_fixed_lengths_and_opus_marker() {
        assert_eq!(CodecKind::try_from(2).unwrap(), CodecKind::Opus);
        assert_eq!(CodecKind::Opus.payload_bounds(), (1, 512));
        for kind in [CodecKind::Pcm16, CodecKind::ImaAdpcm] {
            let payload = kind.create().unwrap().encode(&tone()).unwrap();
            kind.validate_payload(&payload).unwrap();
            assert!(kind
                .validate_payload(&payload[..payload.len() - 1])
                .is_err());
            let mut oversized = payload;
            oversized.push(0);
            assert!(kind.validate_payload(&oversized).is_err());
        }
        assert!(CodecKind::Opus.validate_payload(&[]).is_err());
        assert!(CodecKind::Opus
            .validate_payload(&[0; MAX_OPUS_PAYLOAD_BYTES + 1])
            .is_err());
        assert!(OpusCodec::new(15).is_err());
        assert!(OpusCodec::new(97).is_err());
    }

    #[cfg(not(feature = "opus-voice"))]
    #[test]
    fn opus_disabled_build_rejects_marker_two_without_breaking_legacy() {
        assert!(matches!(
            CodecKind::Opus.create(),
            Err(AudioError::UnsupportedCodec(2))
        ));
        assert!(matches!(
            CodecKind::Opus.validate_payload(&[0xf8, 0xff, 0xfe]),
            Err(AudioError::UnsupportedCodec(2))
        ));
        assert!(CodecKind::ImaAdpcm.create().is_ok());
    }

    #[cfg(feature = "opus-voice")]
    #[test]
    fn opus_real_profile_roundtrip_plc_and_native_configuration() {
        for bitrate in [16, 48, 96] {
            let mut encoder = OpusCodec::new(bitrate).unwrap();
            assert_eq!(
                encoder.encoder.get_bitrate().unwrap(),
                opus::Bitrate::Bits((bitrate * 1000) as i32)
            );
            assert!(encoder.encoder.get_vbr().unwrap());
            assert!(encoder.encoder.get_vbr_constraint().unwrap());
            assert_eq!(encoder.encoder.get_complexity().unwrap(), 5);
            assert!(!encoder.encoder.get_inband_fec().unwrap());
            assert!(!encoder.encoder.get_dtx().unwrap());
            assert_eq!(encoder.encoder.get_packet_loss_perc().unwrap(), 0);
            let mut decoder = OpusCodec::new(48).unwrap();
            let mut energy = 0.0;
            for _ in 0..12 {
                let bytes = encoder.encode(&tone()).unwrap();
                assert!((1..=MAX_OPUS_PAYLOAD_BYTES).contains(&bytes.len()));
                assert_eq!(
                    opus::packet::get_nb_samples(&bytes, 48_000).unwrap(),
                    FRAME_SAMPLES
                );
                let decoded = decoder.decode(&bytes).unwrap();
                assert!(decoded
                    .samples
                    .iter()
                    .all(|s| s.is_finite() && s.abs() <= 1.0));
                energy += decoded.samples.iter().map(|s| s * s).sum::<f32>();
            }
            assert!(energy > 1.0, "actual lossy decoder must produce the tone");
            for _ in 0..10 {
                assert!(decoder
                    .plc()
                    .samples
                    .iter()
                    .all(|s| s.is_finite() && s.abs() <= 1.0));
            }
            assert!(decoder.plc().is_silent());
            let recovered = decoder.decode(&encoder.encode(&tone()).unwrap()).unwrap();
            assert!(recovered.samples.iter().any(|s| s.abs() > 0.001));
            let nonfinite = encoder
                .encode(&AudioFrame {
                    samples: [f32::NAN; FRAME_SAMPLES],
                })
                .unwrap();
            assert!(decoder
                .decode(&nonfinite)
                .unwrap()
                .samples
                .iter()
                .all(|s| s.is_finite()));
        }
    }

    #[cfg(feature = "opus-voice")]
    #[test]
    fn opus_fec_configuration_is_explicit_and_bounded() {
        let mut disabled = OpusCodec::new_with_fec(48, false).unwrap();
        assert!(!disabled.encoder.get_inband_fec().unwrap());
        assert_eq!(disabled.encoder.get_packet_loss_perc().unwrap(), 0);
        assert!(!disabled.encoder.get_dtx().unwrap());

        let mut enabled = OpusCodec::new_with_fec(48, true).unwrap();
        assert!(enabled.encoder.get_inband_fec().unwrap());
        assert_eq!(enabled.encoder.get_packet_loss_perc().unwrap(), 10);
        assert!(!enabled.encoder.get_dtx().unwrap());
    }

    #[cfg(feature = "opus-voice")]
    #[test]
    fn opus_native_parser_rejects_wrong_duration_stereo_and_accepts_exact_byte_cap() {
        let mut encoder =
            opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        for count in [120, 240, 480, 1920, 2880] {
            let mut bytes = [0; MAX_OPUS_PAYLOAD_BYTES];
            let len = encoder.encode_float(&vec![0.1; count], &mut bytes).unwrap();
            assert!(
                CodecKind::Opus.validate_payload(&bytes[..len]).is_err(),
                "duration={count}"
            );
        }
        let mut stereo =
            opus::Encoder::new(48_000, opus::Channels::Stereo, opus::Application::Audio).unwrap();
        stereo
            .set_force_channels(Some(opus::Channels::Stereo))
            .unwrap();
        let mut bytes = [0; MAX_OPUS_PAYLOAD_BYTES];
        let len = stereo
            .encode_float(&[0.1; FRAME_SAMPLES * 2], &mut bytes)
            .unwrap();
        assert!(CodecKind::Opus.validate_payload(&bytes[..len]).is_err());
        let mut codec = OpusCodec::new(48).unwrap();
        let mut packet = codec.encode(&tone()).unwrap();
        let original = packet.len();
        packet.resize(MAX_OPUS_PAYLOAD_BYTES, 0);
        opus::packet::pad(&mut packet, original).unwrap();
        CodecKind::Opus.validate_payload(&packet).unwrap();
        assert!(codec.decode(&packet).is_ok());
        // Inconsistent code-3 frame count/padding, short and oversized input.
        for malformed in [&[0xff][..], &[0xff, 0xff][..], &[0xff, 0x00][..]] {
            assert!(CodecKind::Opus.validate_payload(malformed).is_err());
        }
    }
}
