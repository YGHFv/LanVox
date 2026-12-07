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
}

impl TryFrom<u8> for CodecKind {
    type Error = AudioError;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Pcm16),
            1 => Ok(Self::ImaAdpcm),
            other => Err(AudioError::UnsupportedCodec(other)),
        }
    }
}

impl CodecKind {
    pub fn payload_len(self) -> usize {
        match self {
            Self::Pcm16 => FRAME_SAMPLES * 2,
            Self::ImaAdpcm => 4 + FRAME_SAMPLES / 2,
        }
    }

    pub fn create(self) -> Box<dyn VoiceCodec> {
        match self {
            Self::Pcm16 => Box::<Pcm16Codec>::default(),
            Self::ImaAdpcm => Box::<ImaAdpcmCodec>::default(),
        }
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

pub trait VoiceCodec: Send {
    fn kind(&self) -> CodecKind;
    fn encode(&mut self, frame: &AudioFrame) -> Result<Vec<u8>, AudioError>;
    fn decode(&mut self, payload: &[u8]) -> Result<AudioFrame, AudioError>;
    /// Repeats the last good block with exponential attenuation; never emits NaN.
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
        if payload.len() != self.kind().payload_len() {
            return Err(AudioError::InvalidFrame("invalid PCM16 block length"));
        }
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
        if payload.len() != self.kind().payload_len() || payload[2] > 88 || payload[3] != 0 {
            return Err(AudioError::InvalidFrame("invalid IMA-ADPCM block"));
        }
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
            let mut encoder = kind.create();
            let mut decoder = kind.create();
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
            let mut codec = kind.create();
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
}
