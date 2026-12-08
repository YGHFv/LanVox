//! Seeded software acoustic fixture. Tests are NOT device qualification.
use super::*;

#[test]
fn pcm_conversion_has_defined_endpoints_and_rounding() {
    assert_eq!(to_pcm16(-1.0), -32768);
    assert_eq!(to_pcm16(1.0), 32767);
    assert_eq!(to_pcm16(-2.0), -32768);
    assert_eq!(to_pcm16(2.0), 32767);
    assert_eq!(to_pcm16(0.5 / 32768.0), 1);
    assert_eq!(to_pcm16(-0.5 / 32768.0), -1);
    assert_eq!(to_pcm16(-0.0), 0);
}

#[test]
fn inactive_bypass_preserves_every_original_float_bit() {
    let near = std::array::from_fn(|i| match i % 5 {
        0 => -0.0,
        1 => f32::from_bits(0x7fc0_0042),
        2 => f32::INFINITY,
        3 => -2.75,
        _ => 0.123_456_79,
    });
    let mut output = [0.0; FRAME_SAMPLES];
    let mut adapter = AecAdapter::default();
    let never_current = AecEpoch(Arc::new(()));
    assert_eq!(
        adapter.process_paired(&never_current, &near, None, &mut output),
        ProcessOutcome::Bypassed(BypassReason::Inactive)
    );
    assert_eq!(near.map(f32::to_bits), output.map(f32::to_bits));
}

#[cfg(not(feature = "aec-speex"))]
#[test]
fn feature_off_never_constructs_a_backend_or_alters_bypass() {
    assert!(matches!(
        EchoBackend::new(RenderChannels::Mono),
        Err(BackendError::FeatureDisabled)
    ));
    let mut adapter = AecAdapter::default();
    assert!(matches!(
        adapter.begin_epoch(RenderChannels::Stereo),
        Err(BackendError::FeatureDisabled)
    ));
    assert!(adapter.active.is_none());
}

#[cfg(feature = "aec-speex")]
mod actual_c {
    use super::*;

    const SECONDS: usize = 16;
    const RATE: usize = SAMPLE_RATE as usize;
    const TOTAL: usize = RATE * SECONDS;
    const LEFT_SEED: u32 = 0x4c56_5831;
    const RIGHT_SEED: u32 = 0x4c56_5832;
    const NEAR_SEED: u32 = 0x4c56_584e;

    struct Signal {
        left: Vec<f32>,
        right: Vec<f32>,
        echo: Vec<f32>,
        near: Vec<f32>,
        microphone: Vec<f32>,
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

    fn fixture(channels: RenderChannels) -> Signal {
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

    fn run(channels: RenderChannels, signal: &Signal, near_only: bool) -> Vec<f32> {
        let mut adapter = AecAdapter::default();
        let epoch = adapter
            .begin_epoch(channels)
            .expect("actual pinned C initialization");
        let mut result = Vec::with_capacity(TOTAL);
        for start in (0..TOTAL).step_by(FRAME_SAMPLES) {
            let end = start + FRAME_SAMPLES;
            let source = if near_only {
                &signal.near
            } else {
                &signal.microphone
            };
            let near: &[f32; FRAME_SAMPLES] = source[start..end].try_into().unwrap();
            let mut stereo = [0.0; FRAME_SAMPLES * 2];
            let mut mono = [0.0; FRAME_SAMPLES];
            if !near_only {
                mono.copy_from_slice(&signal.left[start..end]);
                for i in 0..FRAME_SAMPLES {
                    stereo[2 * i] = signal.left[start + i];
                    stereo[2 * i + 1] = signal.right[start + i];
                }
            }
            let render = match channels {
                RenderChannels::Mono => FloatRender::Mono(&mono),
                RenderChannels::Stereo => FloatRender::Stereo(&stereo),
            };
            let mut output = [0.0; FRAME_SAMPLES];
            assert_eq!(
                adapter.process_paired(&epoch, near, Some(render), &mut output),
                ProcessOutcome::Cancelled,
                "no fake backend/bypass accepted in acoustic evaluation"
            );
            assert!(output.iter().all(|x| x.is_finite() && x.abs() < 0.999));
            result.extend_from_slice(&output);
        }
        result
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

    fn evaluate(channels: RenderChannels) {
        assert_eq!(FILTER_SAMPLES, 9600);
        let signal = fixture(channels);
        let output = run(channels, &signal, false);
        let near_baseline = run(channels, &signal, true);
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
        let untreated_residual: Vec<f32> =
            untreated.iter().zip(baseline).map(|(a, b)| a - b).collect();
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

    #[test]
    fn actual_c_mono_seeded_fir_erle_and_doubletalk() {
        evaluate(RenderChannels::Mono);
    }
    #[test]
    fn actual_c_stereo_independent_channels_fir_erle_and_doubletalk() {
        evaluate(RenderChannels::Stereo);
    }

    #[test]
    fn wrong_typed_channel_is_rejected_before_c_and_output_untouched() {
        let mut backend = EchoBackend::new(RenderChannels::Stereo).unwrap();
        let mut output = [1234; FRAME_SAMPLES];
        assert_eq!(
            backend.process(
                &[0; FRAME_SAMPLES],
                Pcm16Render::Mono(&[0; FRAME_SAMPLES]),
                &mut output
            ),
            Err(BackendError::ChannelMismatch)
        );
        assert_eq!(output, [1234; FRAME_SAMPLES]);
    }

    #[test]
    fn actual_c_shim_rejects_all_null_and_malformed_lengths_before_touching_output() {
        let backend = EchoBackend::new(RenderChannels::Stereo).unwrap();
        let near = [0i16; FRAME_SAMPLES];
        let render = [0i16; FRAME_SAMPLES * 2];
        let mut output = [1234i16; FRAME_SAMPLES];
        let mut reject =
            |null_state, null_near, null_render, null_output, near_len, render_len, output_len| {
                // SAFETY: every nonnull pointer addresses a complete live array.
                // Deliberately negative/oversized lengths are never honest capacities:
                // this test requires the shim to reject BEFORE any read/write/C AEC.
                let result = unsafe {
                    ffi::lanvox_aec_process(
                        if null_state {
                            std::ptr::null_mut()
                        } else {
                            backend.state.as_ptr()
                        },
                        if null_near {
                            std::ptr::null()
                        } else {
                            near.as_ptr()
                        },
                        near_len,
                        if null_render {
                            std::ptr::null()
                        } else {
                            render.as_ptr()
                        },
                        render_len,
                        if null_output {
                            std::ptr::null_mut()
                        } else {
                            output.as_mut_ptr()
                        },
                        output_len,
                    )
                };
                assert_eq!(result, 1);
                assert_eq!(output, [1234; FRAME_SAMPLES]);
            };
        for (state, near, render, output) in [
            (true, false, false, false),
            (false, true, false, false),
            (false, false, true, false),
            (false, false, false, true),
        ] {
            reject(state, near, render, output, 480, 960, 480);
        }
        for bad_len in [i32::MIN, -1, 0, 479, 481, i32::MAX] {
            reject(false, false, false, false, bad_len, 960, 480);
            reject(false, false, false, false, 480, 960, bad_len);
        }
        for bad_len in [i32::MIN, -1, 0, 959, 961, i32::MAX] {
            reject(false, false, false, false, 480, bad_len, 480);
        }
    }

    #[test]
    fn actual_c_shim_rejects_invalid_speakers_and_null_error() {
        for speakers in [i32::MIN, -1, 0, 3, i32::MAX] {
            let mut error = 99;
            // SAFETY: valid exclusive error storage; invalid configuration must
            // return before allocating or calling the upstream constructor.
            let state = unsafe { ffi::lanvox_aec_create(speakers, &mut error) };
            assert!(state.is_null(), "illegal speakers={speakers} created state");
            assert_eq!(error, 1);
        }
        for speakers in [1, 2] {
            // SAFETY: the shim explicitly rejects a null error pointer first.
            let state = unsafe { ffi::lanvox_aec_create(speakers, std::ptr::null_mut()) };
            assert!(state.is_null());
        }
        // SAFETY: null destroy is an explicit no-op at the C shim boundary.
        unsafe { ffi::lanvox_aec_destroy(std::ptr::null_mut()) };
    }

    #[test]
    fn epoch_rotation_destroys_right_channel_history_and_stale_cannot_clear_successor() {
        let mut adapter = AecAdapter::default();
        let old_epoch = adapter.begin_epoch(RenderChannels::Stereo).unwrap();
        let mut trained = [0.0; FRAME_SAMPLES];
        let mut right_only = [0.0; FRAME_SAMPLES * 2];
        for (i, frame) in right_only.chunks_exact_mut(2).enumerate() {
            frame[1] = if i % 17 < 8 { 0.65 } else { -0.65 };
        }
        let near = std::array::from_fn(|i| right_only[2 * i + 1] * 0.5);
        for _ in 0..300 {
            assert_eq!(
                adapter.process_paired(
                    &old_epoch,
                    &near,
                    Some(FloatRender::Stereo(&right_only)),
                    &mut trained
                ),
                ProcessOutcome::Cancelled
            );
        }
        // Nonzero control: training must have changed real C output. A silent
        // post-reset comparison alone cannot detect surviving filter weights.
        let mut untrained = AecAdapter::default();
        let untrained_epoch = untrained.begin_epoch(RenderChannels::Stereo).unwrap();
        let mut untrained_output = [0.0; FRAME_SAMPLES];
        assert_eq!(
            untrained.process_paired(
                &untrained_epoch,
                &near,
                Some(FloatRender::Stereo(&right_only)),
                &mut untrained_output
            ),
            ProcessOutcome::Cancelled
        );
        assert_eq!(
            adapter.process_paired(
                &old_epoch,
                &near,
                Some(FloatRender::Stereo(&right_only)),
                &mut trained
            ),
            ProcessOutcome::Cancelled
        );
        let trained_difference: Vec<f32> = trained
            .iter()
            .zip(untrained_output)
            .map(|(a, b)| a - b)
            .collect();
        assert!(energy(&untrained_output) > 1e-4);
        assert!(
            energy(&trained_difference) > FRAME_SAMPLES as f64 / 32768.0f64.powi(2),
            "prior right-channel training must affect output by more than 1LSB RMS"
        );
        assert!(
            energy(&trained) < energy(&untrained_output),
            "training must reduce this right-channel echo probe"
        );
        let new_epoch = adapter.begin_epoch(RenderChannels::Stereo).unwrap();
        let mut fresh = AecAdapter::default();
        let fresh_epoch = fresh.begin_epoch(RenderChannels::Stereo).unwrap();
        let mut actual = [0.0; FRAME_SAMPLES];
        let mut expected = [0.0; FRAME_SAMPLES];
        assert_eq!(
            adapter.process_paired(&old_epoch, &near, None, &mut actual),
            ProcessOutcome::Bypassed(BypassReason::StaleEpoch)
        );
        assert_eq!(actual.map(f32::to_bits), near.map(f32::to_bits));
        for _ in 0..24 {
            let zero_near = [0.0; FRAME_SAMPLES];
            let zero_render = [0.0; FRAME_SAMPLES * 2];
            assert_eq!(
                adapter.process_paired(
                    &new_epoch,
                    &zero_near,
                    Some(FloatRender::Stereo(&zero_render)),
                    &mut actual
                ),
                ProcessOutcome::Cancelled
            );
            assert_eq!(
                fresh.process_paired(
                    &fresh_epoch,
                    &zero_near,
                    Some(FloatRender::Stereo(&zero_render)),
                    &mut expected
                ),
                ProcessOutcome::Cancelled
            );
            assert_eq!(actual.map(f32::to_bits), expected.map(f32::to_bits));
            assert!(actual.iter().all(|&x| x == 0.0));
        }
        for block in 0..24 {
            if block == 8 || block == 16 {
                assert_eq!(
                    adapter.process_paired(&old_epoch, &near, None, &mut actual),
                    ProcessOutcome::Bypassed(BypassReason::StaleEpoch)
                );
                assert_eq!(actual.map(f32::to_bits), near.map(f32::to_bits));
                assert_eq!(
                    adapter.bypass_for_epoch(
                        &old_epoch,
                        &near,
                        &mut actual,
                        BypassReason::MissingReference
                    ),
                    ProcessOutcome::Bypassed(BypassReason::StaleEpoch)
                );
                assert_eq!(actual.map(f32::to_bits), near.map(f32::to_bits));
            }
            assert_eq!(
                adapter.process_paired(
                    &new_epoch,
                    &near,
                    Some(FloatRender::Stereo(&right_only)),
                    &mut actual
                ),
                ProcessOutcome::Cancelled
            );
            assert_eq!(
                fresh.process_paired(
                    &fresh_epoch,
                    &near,
                    Some(FloatRender::Stereo(&right_only)),
                    &mut expected
                ),
                ProcessOutcome::Cancelled
            );
            assert_eq!(actual.map(f32::to_bits), expected.map(f32::to_bits));
        }
        assert_eq!(
            adapter.bypass_for_epoch(
                &new_epoch,
                &near,
                &mut actual,
                BypassReason::MissingReference
            ),
            ProcessOutcome::Bypassed(BypassReason::MissingReference)
        );
        assert_eq!(actual.map(f32::to_bits), near.map(f32::to_bits));
        assert!(
            adapter.active.is_none(),
            "matching epoch bypass must destroy current backend"
        );
    }

    #[test]
    fn missing_nonfinite_and_channel_change_require_explicit_fresh_epoch() {
        let mut adapter = AecAdapter::default();
        let near = [0.123_456_79; FRAME_SAMPLES];
        let mono = [0.0; FRAME_SAMPLES];
        let mut output = [0.0; FRAME_SAMPLES];
        let epoch = adapter.begin_epoch(RenderChannels::Mono).unwrap();
        assert_eq!(
            adapter.process_paired(&epoch, &near, None, &mut output),
            ProcessOutcome::Bypassed(BypassReason::MissingReference)
        );
        assert_eq!(near.map(f32::to_bits), output.map(f32::to_bits));
        assert_eq!(
            adapter.process_paired(&epoch, &near, Some(FloatRender::Mono(&mono)), &mut output),
            ProcessOutcome::Bypassed(BypassReason::Inactive)
        );
        let epoch = adapter.begin_epoch(RenderChannels::Mono).unwrap();
        let mut bad_render = mono;
        bad_render[43] = f32::NAN;
        assert_eq!(
            adapter.process_paired(
                &epoch,
                &near,
                Some(FloatRender::Mono(&bad_render)),
                &mut output
            ),
            ProcessOutcome::Bypassed(BypassReason::NonFinite)
        );
        assert!(adapter.active.is_none());
        let epoch = adapter.begin_epoch(RenderChannels::Mono).unwrap();
        assert_eq!(
            adapter.process_paired(
                &epoch,
                &near,
                Some(FloatRender::Stereo(&[0.0; FRAME_SAMPLES * 2])),
                &mut output
            ),
            ProcessOutcome::Bypassed(BypassReason::ChannelMismatch)
        );
        assert!(adapter.active.is_none());
    }
}
