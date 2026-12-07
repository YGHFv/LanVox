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

const AGC_TARGET_RMS: f32 = 0.12589254; // approximately -18 dBFS
const AGC_GATE_RMS: f32 = 0.006; // approximately -44 dBFS; below this, never amplify
const AGC_MIN_GAIN: f32 = 0.25;
const AGC_MAX_GAIN: f32 = 8.0;

pub struct CaptureDsp {
    suppressor: NoiseSuppressor,
    vad: VoiceActivityDetector,
    agc_gain: f32,
    applied_agc_gain: f32,
    noise_floor: f32,
}

impl CaptureDsp {
    pub fn new(mode: NoiseSuppressionMode) -> Self {
        Self {
            suppressor: NoiseSuppressor::new(mode),
            vad: VoiceActivityDetector::default(),
            agc_gain: 1.0,
            applied_agc_gain: 1.0,
            noise_floor: 0.003,
        }
    }

    /// Legacy entry point retained for callers that used CaptureDsp directly.
    /// The pipeline uses `process_with_options` so its configuration defaults can
    /// enable AGC without changing the historical low-level behavior.
    pub fn process(
        &mut self,
        frame: &mut AudioFrame,
        gain_percent: u16,
        mode: NoiseSuppressionMode,
        muted: bool,
    ) -> MicrophoneLevel {
        self.process_with_options(frame, gain_percent, mode, muted, false)
    }

    pub fn process_with_options(
        &mut self,
        frame: &mut AudioFrame,
        gain_percent: u16,
        mode: NoiseSuppressionMode,
        muted: bool,
        agc_enabled: bool,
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
        if agc_enabled {
            self.apply_agc(frame);
        } else {
            self.agc_gain = 1.0;
            self.applied_agc_gain = 1.0;
        }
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

    /// Gain applied at the end of the latest capture frame, including gating.
    pub fn agc_gain_db(&self) -> f32 {
        20.0 * self.applied_agc_gain.log10()
    }

    fn apply_agc(&mut self, frame: &mut AudioFrame) {
        let level = rms(&frame.samples);
        // Learn only the noise floor, never sustained speech. Gated frames may
        // be attenuated, but must not inherit amplification from a talkspurt.
        if level < self.noise_floor * 2.0 {
            self.noise_floor = (self.noise_floor * 0.98 + level * 0.02).clamp(0.0001, 0.02);
        }
        let voiced = level > AGC_GATE_RMS.max(self.noise_floor * 3.0);
        let target_gain = if voiced {
            (AGC_TARGET_RMS / level).clamp(AGC_MIN_GAIN, AGC_MAX_GAIN)
        } else {
            1.0
        };
        let previous_db = 20.0 * self.agc_gain.log10();
        let target_db = 20.0 * target_gain.log10();
        // Fast attenuation (attack), slow amplification (release). Even a large
        // level step changes gain by at most -1 / +0.25 dB per 20 ms frame.
        let change_db = ((target_db - previous_db) * 0.1).clamp(-1.0, 0.25);
        self.agc_gain = 10.0_f32.powf((previous_db + change_db) / 20.0);
        let start_gain = if voiced {
            self.applied_agc_gain
        } else {
            self.applied_agc_gain.min(1.0)
        };
        self.applied_agc_gain = if voiced {
            self.agc_gain
        } else {
            self.agc_gain.min(1.0)
        };
        // Start the next talkspurt from the gated gain, not a hidden old boost.
        self.agc_gain = self.applied_agc_gain;
        // Interpolate within a block instead of stepping all 960 samples at
        // the frame boundary. The noise gate takes precedence over boost slew.
        let count = frame.samples.len() as f32;
        for (index, sample) in frame.samples.iter_mut().enumerate() {
            let mix = (index + 1) as f32 / count;
            *sample *= start_gain + (self.applied_agc_gain - start_gain) * mix;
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
    fn agc_converges_to_minus_eighteen_dbfs_with_bounded_attack_and_release() {
        let mut dsp = CaptureDsp::new(NoiseSuppressionMode::Off);
        let mut previous_db = 0.0;
        for amplitude in [0.02, 0.5] {
            let mut output = AudioFrame::default();
            for _ in 0..240 {
                output.samples =
                    std::array::from_fn(|n| if n % 2 == 0 { amplitude } else { -amplitude });
                dsp.process_with_options(&mut output, 100, NoiseSuppressionMode::Off, false, true);
                let gain_db = dsp.agc_gain_db();
                let change = gain_db - previous_db;
                assert!((-1.0001..=0.2501).contains(&change), "gain step: {change}");
                assert!(output
                    .samples
                    .iter()
                    .all(|x| x.is_finite() && x.abs() <= 1.0));
                previous_db = gain_db;
            }
            assert!((dbfs(rms(&output.samples)) + 18.0).abs() < 0.01);
            assert!(
                (output.samples[0].abs() - output.samples[FRAME_SAMPLES - 1].abs()).abs() < 1e-5
            );
        }
    }

    #[test]
    fn agc_gate_never_amplifies_silence_or_noise_even_after_speech() {
        let mut dsp = CaptureDsp::new(NoiseSuppressionMode::Off);
        for _ in 0..2 {
            for amplitude in [0.0, 0.001, 0.003] {
                for _ in 0..40 {
                    let mut noise = AudioFrame {
                        samples: std::array::from_fn(|n| {
                            if n % 2 == 0 {
                                amplitude
                            } else {
                                -amplitude
                            }
                        }),
                    };
                    dsp.process_with_options(
                        &mut noise,
                        100,
                        NoiseSuppressionMode::Off,
                        false,
                        true,
                    );
                    assert!(rms(&noise.samples) <= amplitude + 1e-7);
                    assert!(dsp.agc_gain_db() <= 0.0);
                }
            }
            for _ in 0..240 {
                let mut speech = AudioFrame {
                    samples: [0.02; FRAME_SAMPLES],
                };
                dsp.process_with_options(&mut speech, 100, NoiseSuppressionMode::Off, false, true);
            }
            assert!(dsp.agc_gain_db() > 10.0);
        }
        let mut frame = AudioFrame {
            samples: [0.2; FRAME_SAMPLES],
        };
        dsp.process_with_options(&mut frame, 100, NoiseSuppressionMode::Off, false, false);
        assert_eq!(frame.samples, [0.2; FRAME_SAMPLES]);
        assert_eq!(dsp.agc_gain_db(), 0.0);
    }

    #[test]
    fn agc_limiter_handles_large_and_nonfinite_samples() {
        let mut dsp = CaptureDsp::new(NoiseSuppressionMode::Off);
        for amplitude in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e20, -1e20, 0.0] {
            let mut frame = AudioFrame {
                samples: [amplitude; FRAME_SAMPLES],
            };
            let level =
                dsp.process_with_options(&mut frame, 200, NoiseSuppressionMode::Off, false, true);
            assert!(frame
                .samples
                .iter()
                .all(|x| x.is_finite() && x.abs() <= 1.0));
            assert!(level.rms.is_finite() && level.dbfs.is_finite());
            assert!(dsp.agc_gain_db().is_finite());
        }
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
