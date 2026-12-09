//! Candidate test-only extraction of the frozen A fixture, never device qualification.
//! Seeds/FIR/16s windows/thresholds copied without numerical changes.
use crate::aec_backend::{RenderChannels, FILTER_SAMPLES, SAMPLE_RATE};

const SECONDS: usize = 16;
pub(crate) const RATE: usize = SAMPLE_RATE as usize;
pub(crate) const TOTAL: usize = RATE * SECONDS;
const LEFT_SEED: u32 = 0x4c56_5831;
const RIGHT_SEED: u32 = 0x4c56_5832;
const NEAR_SEED: u32 = 0x4c56_584e;

pub(crate) struct Signal {
    pub(crate) left: Vec<f32>,
    pub(crate) right: Vec<f32>,
    pub(crate) echo: Vec<f32>,
    pub(crate) near: Vec<f32>,
    pub(crate) microphone: Vec<f32>,
}

fn band_noise(mut state: u32, rms: f64) -> Vec<f32> {
    let high_a = (-2.0 * std::f64::consts::PI * 3400.0 / RATE as f64).exp();
    let low_a = (-2.0 * std::f64::consts::PI * 300.0 / RATE as f64).exp();
    let mut high = 0.0;
    let mut low = 0.0;
    let mut result = Vec::with_capacity(TOTAL);
    for _ in 0..TOTAL {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let noise = f64::from(state >> 8) / 8_388_608.0 - 1.0;
        high = high_a * high + (1.0 - high_a) * noise;
        low = low_a * low + (1.0 - low_a) * noise;
        result.push(high - low);
    }
    let power = result.iter().map(|x| x * x).sum::<f64>() / TOTAL as f64;
    let gain = rms / power.sqrt();
    result.into_iter().map(|x| (x * gain) as f32).collect()
}

fn fir(signal: &[f32], index: usize, taps: &[(usize, f32)]) -> f32 {
    taps.iter()
        .filter_map(|&(delay, gain)| index.checked_sub(delay).map(|i| signal[i] * gain))
        .sum()
}

pub(crate) fn fixture(channels: RenderChannels) -> Signal {
    let mut left = band_noise(LEFT_SEED, 0.08);
    let mut right = band_noise(RIGHT_SEED, 0.08);
    let mut near = band_noise(NEAR_SEED, 0.04);
    left[14 * RATE..].fill(0.0);
    right[14 * RATE..].fill(0.0);
    near[..10 * RATE].fill(0.0);
    let echo: Vec<f32> = (0..TOTAL)
        .map(|i| {
            let left_echo = fir(&left, i, &[(1920, 0.50), (2400, 0.20), (3280, -0.10)]);
            left_echo
                + if channels == RenderChannels::Stereo {
                    fir(&right, i, &[(2112, 0.35), (2880, -0.15)])
                } else {
                    0.0
                }
        })
        .collect();
    let microphone: Vec<f32> = echo.iter().zip(&near).map(|(e, n)| e + n).collect();
    assert!(left
        .iter()
        .chain(&right)
        .chain(&microphone)
        .all(|x| x.abs() < 0.95));
    Signal {
        left,
        right,
        echo,
        near,
        microphone,
    }
}

fn energy(input: &[f32]) -> f64 {
    input.iter().map(|&x| f64::from(x).powi(2)).sum()
}
fn dot(left: &[f32], right: &[f32]) -> f64 {
    assert_eq!(left.len(), right.len());
    left.iter()
        .zip(right)
        .map(|(&l, &r)| f64::from(l) * f64::from(r))
        .sum()
}
fn erle(echo: &[f32], output: &[f32]) -> f64 {
    let before = energy(echo);
    assert!(before > 1e-4, "silent fixture is not evidence");
    10.0 * (before / energy(output).max(1e-20)).log10()
}

fn qualify_near_baseline(label: &str, original: &[f32], baseline: &[f32]) {
    let original_energy = energy(original);
    let baseline_energy = energy(baseline);
    assert!(original_energy > 1e-4 && baseline_energy > 1e-4);
    let gain = dot(baseline, original) / original_energy;
    let rms_ratio = (baseline_energy / original_energy).sqrt();
    let correlation = dot(baseline, original) / (original_energy * baseline_energy).sqrt();
    assert!(
        (0.75..=1.25).contains(&gain),
        "{label} absolute near-baseline gain={gain:.4}"
    );
    assert!(
        (0.75..=1.25).contains(&rms_ratio),
        "{label} absolute near-baseline RMS ratio={rms_ratio:.4}"
    );
    assert!(
        correlation >= 0.8,
        "{label} absolute near-baseline corr={correlation:.4}"
    );
}

pub(crate) fn assert_evaluation(
    channels: RenderChannels,
    signal: &Signal,
    output: &[f32],
    near_baseline: &[f32],
) {
    assert_eq!(FILTER_SAMPLES, 9600);
    assert_eq!(output.len(), TOTAL);
    assert_eq!(near_baseline.len(), TOTAL);
    let aggregate = erle(
        &signal.echo[6 * RATE..10 * RATE],
        &output[6 * RATE..10 * RATE],
    );
    assert!(
        aggregate >= 10.0,
        "{channels:?} 6..10s aggregate ERLE={aggregate:.3}dB"
    );
    for second in 6..10 {
        let window = second * RATE..(second + 1) * RATE;
        let value = erle(&signal.echo[window.clone()], &output[window]);
        assert!(
            value >= 6.0,
            "{channels:?} second={second} ERLE={value:.3}dB"
        );
    }
    // Fixed 250ms transition exclusion, never search for a passing window.
    let window = 10 * RATE + RATE / 4..14 * RATE - RATE / 4;
    let baseline = &near_baseline[window.clone()];
    let actual = &output[window.clone()];
    qualify_near_baseline("double-talk", &signal.near[window.clone()], baseline);
    let untreated = &signal.microphone[window.clone()];
    let echo = &signal.echo[window];
    let gain = dot(actual, baseline) / energy(baseline);
    let correlation = dot(actual, baseline) / (energy(actual) * energy(baseline)).sqrt();
    assert!(
        (0.75..=1.25).contains(&gain),
        "{channels:?} near gain={gain:.4}"
    );
    assert!(
        correlation >= 0.8,
        "{channels:?} double-talk corr={correlation:.4}"
    );
    let residual: Vec<f32> = actual.iter().zip(baseline).map(|(a, b)| a - b).collect();
    let untreated_residual: Vec<f32> = untreated.iter().zip(baseline).map(|(a, b)| a - b).collect();
    let residual_energy = energy(&residual);
    let untreated_residual_energy = energy(&untreated_residual);
    assert!(
        untreated_residual_energy > 1e-4,
        "untreated residual must be nonzero"
    );
    assert!(residual_energy < untreated_residual_energy,
        "{channels:?} double-talk residual energy={residual_energy:.6} untreated={untreated_residual_energy:.6}");
    let residual_projection = dot(&residual, echo).abs() / energy(echo);
    assert!(
        residual_projection < 1.0,
        "{channels:?} residual echo projection={residual_projection:.4}"
    );
    // 14s stops far playback but the FIR still rings briefly. Exclude fixed
    // 250ms before checking near-only speech retained after that transition.
    let tail = 14 * RATE + RATE / 4..16 * RATE;
    qualify_near_baseline(
        "near-only tail",
        &signal.near[tail.clone()],
        &near_baseline[tail.clone()],
    );
    let tail_corr = dot(&output[tail.clone()], &near_baseline[tail.clone()])
        / (energy(&output[tail.clone()]) * energy(&near_baseline[tail.clone()])).sqrt();
    assert!(
        tail_corr >= 0.8,
        "{channels:?} tail near corr={tail_corr:.4}"
    );
    let tail_gain =
        dot(&output[tail.clone()], &near_baseline[tail.clone()]) / energy(&near_baseline[tail]);
    assert!(
        (0.75..=1.25).contains(&tail_gain),
        "{channels:?} tail near gain={tail_gain:.4}"
    );
    eprintln!("{channels:?} ERLE={aggregate:.3}dB gain={gain:.4} corr={correlation:.4} residual={residual_projection:.4}");
}
