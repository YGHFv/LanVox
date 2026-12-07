use nnnoiseless::DenoiseState;
use serde::{Deserialize, Serialize};

use crate::{AudioFrame, NoiseSuppressionMode};

pub const SILENCE_DBFS: f32 = -120.0;

/// Unity below -1.94 dBFS; a continuous soft knee approaches (but never exceeds)
/// full scale above it. Sanitizes nonfinite device/mixer input.
pub fn soft_limit(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    let magnitude = sample.abs();
    if magnitude <= 0.8 {
        sample
    } else {
        sample.signum() * (0.8 + 0.2 * (1.0 - (-(magnitude - 0.8) / 0.2).exp()))
    }
}

pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples
        .iter()
        .map(|&x| {
            if x.is_finite() {
                f64::from(x).powi(2)
            } else {
                0.0
            }
        })
        .sum::<f64>()
        / samples.len() as f64)
        .sqrt() as f32
}

pub fn dbfs(rms: f32) -> f32 {
    if !rms.is_finite() || rms <= 1e-6 {
        SILENCE_DBFS
    } else {
        (20.0 * rms.log10()).max(SILENCE_DBFS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MicrophoneLevel {
    pub rms: f32,
    pub dbfs: f32,
    pub speaking: bool,
}

impl Default for MicrophoneLevel {
    fn default() -> Self {
        Self {
            rms: 0.0,
            dbfs: SILENCE_DBFS,
            speaking: false,
        }
    }
}

/// Energy VAD with hysteresis and 200 ms hangover. RNNoise also exposes a
/// probability, but energy detection keeps Off/fallback modes deterministic and
/// does not suppress an unvoiced onset while the RNNoise model warms up.
pub struct VoiceActivityDetector {
    hangover_frames: u8,
    remaining: u8,
    speaking: bool,
}

impl Default for VoiceActivityDetector {
    fn default() -> Self {
        Self {
            hangover_frames: 10,
            remaining: 0,
            speaking: false,
        }
    }
}

impl VoiceActivityDetector {
    pub fn update(&mut self, level_dbfs: f32) -> bool {
        let threshold = if self.speaking { -48.0 } else { -42.0 };
        if level_dbfs >= threshold {
            self.remaining = self.hangover_frames;
            self.speaking = true;
        } else if self.remaining > 0 {
            self.remaining -= 1;
        } else {
            self.speaking = false;
        }
        self.speaking
    }

    pub fn reset(&mut self) {
        self.remaining = 0;
        self.speaking = false;
    }
}

/// Phase 1.5 fallback ONLY, not the DeepFilterNet neural model. Adaptive noise
/// floor, soft expansion, attack/release smoothing and DC rejection. Phase 2:
/// replace this processor with ONNX/DFNet3 model loading + overlap-add inference
/// behind the same NoiseSuppressor entry point, off the hardware callback.
pub struct DeepFilterNet3Processor {
    noise_floor: f32,
    gain: f32,
    previous_input: f32,
    previous_output: f32,
}

impl Default for DeepFilterNet3Processor {
    fn default() -> Self {
        Self {
            noise_floor: 0.003,
            gain: 1.0,
            previous_input: 0.0,
            previous_output: 0.0,
        }
    }
}

impl DeepFilterNet3Processor {
    fn process(&mut self, frame: &mut AudioFrame) {
        let level = rms(&frame.samples);
        // Only learn quiet frames; do not gradually classify sustained voice as noise.
        if level < self.noise_floor * 2.0 {
            self.noise_floor = (self.noise_floor * 0.98 + level * 0.02).clamp(0.0001, 0.02);
        }
        let ratio = level / (self.noise_floor * 2.5);
        let target = if ratio >= 1.0 {
            1.0
        } else {
            ratio.powi(3).max(0.03)
        };
        for sample in &mut frame.samples {
            let high_pass = *sample - self.previous_input + 0.995 * self.previous_output;
            self.previous_input = *sample;
            self.previous_output = high_pass;
            let smoothing = if target > self.gain { 0.02 } else { 0.002 };
            self.gain += smoothing * (target - self.gain);
            *sample = high_pass * self.gain;
        }
    }
}

enum Processor {
    Off,
    RnNoise(Box<DenoiseState<'static>>),
    DeepFilterNet3(DeepFilterNet3Processor),
}

pub struct NoiseSuppressor {
    mode: NoiseSuppressionMode,
    processor: Processor,
}

impl NoiseSuppressor {
    pub fn new(mode: NoiseSuppressionMode) -> Self {
        let processor = match mode {
            NoiseSuppressionMode::Off => Processor::Off,
            NoiseSuppressionMode::RnNoise => Processor::RnNoise(DenoiseState::new()),
            NoiseSuppressionMode::DeepFilterNet3 => {
                Processor::DeepFilterNet3(DeepFilterNet3Processor::default())
            }
        };
        Self { mode, processor }
    }

    pub fn mode(&self) -> NoiseSuppressionMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: NoiseSuppressionMode) {
        if mode != self.mode {
            *self = Self::new(mode);
        }
    }

    pub fn process(&mut self, frame: &mut AudioFrame) {
        match &mut self.processor {
            Processor::Off => {}
            Processor::RnNoise(state) => {
                // Actual RNNoise: 48 kHz, 480 samples (10 ms), signed-PCM scale.
                // Retain state across BOTH halves and subsequent 20 ms packets.
                for half in frame.samples.chunks_exact_mut(DenoiseState::FRAME_SIZE) {
                    let mut input = [0.0; DenoiseState::FRAME_SIZE];
                    let mut output = [0.0; DenoiseState::FRAME_SIZE];
                    for (x, &y) in input.iter_mut().zip(half.iter()) {
                        *x = y * 32768.0;
                    }
                    state.process_frame(&mut output, &input);
                    for (sample, denoised) in half.iter_mut().zip(output) {
                        *sample = denoised / 32768.0;
                    }
                }
            }
            Processor::DeepFilterNet3(processor) => processor.process(frame),
        }
    }
}

pub struct CaptureDsp {
    suppressor: NoiseSuppressor,
    vad: VoiceActivityDetector,
}

impl CaptureDsp {
    pub fn new(mode: NoiseSuppressionMode) -> Self {
        Self {
            suppressor: NoiseSuppressor::new(mode),
            vad: VoiceActivityDetector::default(),
        }
    }

    pub fn process(
        &mut self,
        frame: &mut AudioFrame,
        gain_percent: u16,
        mode: NoiseSuppressionMode,
        muted: bool,
    ) -> MicrophoneLevel {
        self.suppressor.set_mode(mode);
        let gain = f32::from(gain_percent.min(200)) / 100.0;
        for sample in &mut frame.samples {
            *sample = if sample.is_finite() {
                *sample * gain
            } else {
                0.0
            };
        }
        self.suppressor.process(frame);
        for sample in &mut frame.samples {
            *sample = soft_limit(*sample);
        }
        let level_rms = rms(&frame.samples);
        let level_dbfs = dbfs(level_rms);
        let speaking = if muted {
            self.vad.reset();
            false
        } else {
            self.vad.update(level_dbfs)
        };
        // Meter remains live when muted, but muted audio is never encoded/sent.
        MicrophoneLevel {
            rms: level_rms,
            dbfs: level_dbfs,
            speaking,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FRAME_SAMPLES;

    #[test]
    fn gain_is_linear_below_knee_and_limiter_prevents_clipping() {
        let mut dsp = CaptureDsp::new(NoiseSuppressionMode::Off);
        let mut frame = AudioFrame {
            samples: [0.2; FRAME_SAMPLES],
        };
        let level = dsp.process(&mut frame, 200, NoiseSuppressionMode::Off, false);
        assert!((frame.samples[0] - 0.4).abs() < 1e-6);
        assert!((level.dbfs - 20.0 * 0.4_f32.log10()).abs() < 1e-4);
        frame.samples.fill(1.0);
        dsp.process(&mut frame, u16::MAX, NoiseSuppressionMode::Off, false);
        assert!(frame.samples.iter().all(|x| *x > 0.8 && *x <= 1.0));
        dsp.process(&mut frame, 0, NoiseSuppressionMode::Off, false);
        assert!(frame.is_silent());
        assert_eq!(soft_limit(f32::NAN), 0.0);
        assert_eq!(dbfs(0.0), SILENCE_DBFS);
    }

    #[test]
    fn vad_detects_voiced_energy_and_has_hangover_not_flicker() {
        let mut dsp = CaptureDsp::new(NoiseSuppressionMode::Off);
        let mut silence = AudioFrame::default();
        assert!(
            !dsp.process(&mut silence, 100, NoiseSuppressionMode::Off, false)
                .speaking
        );
        let mut voice = AudioFrame {
            samples: std::array::from_fn(|n| (n as f32 * 0.04).sin() * 0.1),
        };
        assert!(
            dsp.process(&mut voice, 100, NoiseSuppressionMode::Off, false)
                .speaking
        );
        for _ in 0..10 {
            assert!(
                dsp.process(&mut silence, 100, NoiseSuppressionMode::Off, false)
                    .speaking
            );
        }
        assert!(
            !dsp.process(&mut silence, 100, NoiseSuppressionMode::Off, false)
                .speaking
        );
        assert!(
            !dsp.process(&mut voice, 100, NoiseSuppressionMode::Off, true)
                .speaking
        );
    }

    #[test]
    fn rnnoise_is_real_ten_ms_inference_with_correct_pcm_scaling() {
        let mut actual = NoiseSuppressor::new(NoiseSuppressionMode::RnNoise);
        let mut reference = DenoiseState::new();
        for n in 0..4 {
            let input = AudioFrame {
                samples: std::array::from_fn(|i| {
                    ((n * FRAME_SAMPLES + i) as f32 * 0.03).sin() * 0.25
                }),
            };
            let mut output = input.clone();
            actual.process(&mut output);
            let mut expected = AudioFrame::default();
            for (src, dst) in input
                .samples
                .chunks_exact(480)
                .zip(expected.samples.chunks_exact_mut(480))
            {
                let scaled: Vec<f32> = src.iter().map(|x| x * 32768.0).collect();
                reference.process_frame(dst, &scaled);
                for sample in dst {
                    *sample /= 32768.0;
                }
            }
            assert_eq!(output, expected);
            assert!(output.samples.iter().all(|x| x.is_finite()));
        }
        let mut silence = AudioFrame::default();
        let mut fresh = NoiseSuppressor::new(NoiseSuppressionMode::RnNoise);
        fresh.process(&mut silence);
        assert!(silence.is_silent());
    }

    #[test]
    fn off_is_passthrough_and_dfnet_fallback_attenuates_quiet_noise() {
        let input = AudioFrame {
            samples: std::array::from_fn(|n| if n % 2 == 0 { 0.001 } else { -0.001 }),
        };
        let mut frame = input.clone();
        let mut suppressor = NoiseSuppressor::new(NoiseSuppressionMode::Off);
        suppressor.process(&mut frame);
        assert_eq!(frame, input);
        suppressor.set_mode(NoiseSuppressionMode::DeepFilterNet3);
        for _ in 0..20 {
            frame = input.clone();
            suppressor.process(&mut frame);
        }
        assert!(rms(&frame.samples) < rms(&input.samples) * 0.5);
        assert_eq!(suppressor.mode(), NoiseSuppressionMode::DeepFilterNet3);
    }
}
