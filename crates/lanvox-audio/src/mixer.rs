use std::collections::BTreeMap;

use crate::{dsp::soft_limit, AudioFrame};

#[derive(Default)]
pub struct AudioMixer {
    volumes: BTreeMap<String, f32>,
    deafened: bool,
}

impl AudioMixer {
    pub fn set_peer_volume(&mut self, peer_id: &str, gain: f32) {
        self.volumes.insert(
            peer_id.to_owned(),
            if gain.is_finite() {
                gain.clamp(0.0, 2.0)
            } else {
                0.0
            },
        );
    }

    pub fn remove_peer(&mut self, peer_id: &str) {
        self.volumes.remove(peer_id);
    }
    pub fn set_deafened(&mut self, deafened: bool) {
        self.deafened = deafened;
    }

    pub fn mix<'a>(
        &self,
        frames: impl IntoIterator<Item = (&'a str, &'a AudioFrame)>,
    ) -> AudioFrame {
        let mut output = self.mix_unlimited(frames);
        for sample in &mut output.samples {
            *sample = soft_limit(*sample);
        }
        output
    }
    pub(crate) fn mix_unlimited<'a>(
        &self,
        frames: impl IntoIterator<Item = (&'a str, &'a AudioFrame)>,
    ) -> AudioFrame {
        let mut output = AudioFrame::default();
        if self.deafened {
            return output;
        }
        for (peer_id, frame) in frames {
            let gain = self.volumes.get(peer_id).copied().unwrap_or(1.0);
            for (out, &sample) in output.samples.iter_mut().zip(&frame.samples) {
                if sample.is_finite() {
                    *out += sample * gain;
                }
            }
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FRAME_SAMPLES;

    #[test]
    fn independent_gains_mix_and_deafen_without_affecting_others() {
        let a = AudioFrame {
            samples: [0.2; FRAME_SAMPLES],
        };
        let b = AudioFrame {
            samples: [0.1; FRAME_SAMPLES],
        };
        let mut mixer = AudioMixer::default();
        mixer.set_peer_volume("a", 2.0);
        mixer.set_peer_volume("b", 0.5);
        assert!((mixer.mix([("a", &a), ("b", &b)]).samples[0] - 0.45).abs() < 1e-6);
        mixer.set_peer_volume("a", 0.0);
        assert!((mixer.mix([("a", &a), ("b", &b)]).samples[0] - 0.05).abs() < 1e-6);
        mixer.set_deafened(true);
        assert!(mixer.mix([("a", &a), ("b", &b)]).is_silent());
        mixer.set_deafened(false);
        mixer.remove_peer("a");
        assert!((mixer.mix([("a", &a)]).samples[0] - 0.2).abs() < 1e-6);
    }

    #[test]
    fn summation_is_limited_and_nonfinite_samples_are_safe() {
        let loud = AudioFrame {
            samples: [1.0; FRAME_SAMPLES],
        };
        let invalid = AudioFrame {
            samples: [f32::NAN; FRAME_SAMPLES],
        };
        let mut mixer = AudioMixer::default();
        mixer.set_peer_volume("a", 200.0);
        let output = mixer.mix([("a", &loud), ("b", &loud), ("c", &invalid)]);
        assert!(output
            .samples
            .iter()
            .all(|x| x.is_finite() && *x <= 1.0 && *x > 0.8));
        mixer.set_peer_volume("a", -1.0);
        assert!(mixer.mix([("a", &loud)]).is_silent());
    }
}
