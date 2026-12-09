//! Software-only real-C resampler contracts. No device or alignment claim.
use super::*;

#[test]
fn unsupported_formats_are_rejected_before_c() {
    for rate in [0, 8_000, 44_099, 96_000, u32::MAX] {
        assert!(matches!(
            NativeRenderResampler::new(rate, 1),
            Err(ResampleError::UnsupportedInputRate)
        ));
    }
    for channels in [0, 3, u32::MAX] {
        assert!(matches!(
            NativeRenderResampler::new(44_100, channels),
            Err(ResampleError::UnsupportedChannels)
        ));
    }
}

#[cfg(not(feature = "aec-speex"))]
#[test]
fn feature_off_has_no_c_backend() {
    // Private synthetic owner exercises only the compiled no-C stub path;
    // production new() above still cannot construct an available backend.
    let mut stub = NativeRenderResampler {
        channels: 1,
        latency: ResampleLatency {
            input_frames: 0,
            output_frames: 0,
        },
        _worker_only: PhantomData,
    };
    let mut output = [17.0; 1];
    assert_eq!(
        stub.process(&[0.25], &mut output),
        Err(ResampleError::BackendUnavailable)
    );
    assert_eq!(output, [17.0; 1]);
    assert_eq!(
        stub.latency(),
        ResampleLatency {
            input_frames: 0,
            output_frames: 0
        }
    );
    for rate in [44_100, 48_000] {
        for channels in [1, 2] {
            assert!(matches!(
                NativeRenderResampler::new(rate, channels),
                Err(ResampleError::BackendUnavailable)
            ));
        }
    }
}

#[cfg(feature = "aec-speex")]
mod actual_c {
    use super::*;

    // Never derive progress from a ratio. Keep the exact unconsumed suffix and
    // append only C's returned prefix; guard every loop by bounded progress.
    fn convert(
        rate: u32,
        channels: usize,
        input: &[f32],
        chunk: usize,
        capacity: usize,
    ) -> Vec<f32> {
        assert_eq!(input.len() % channels, 0);
        let mut owner = NativeRenderResampler::new(rate, channels as u32).unwrap();
        let mut result = Vec::new();
        for block in input.chunks(chunk * channels) {
            let mut consumed = 0;
            let mut iterations = 0;
            while consumed < block.len() / channels {
                iterations += 1;
                assert!(
                    iterations <= block.len() * 4 + 32,
                    "C must make bounded progress"
                );
                let mut output = vec![12345.0; capacity * channels];
                let progress = owner
                    .process(&block[consumed * channels..], &mut output)
                    .unwrap();
                assert!(progress.input_frames <= block.len() / channels - consumed);
                assert!(progress.output_frames <= capacity);
                assert!(progress.input_frames != 0 || progress.output_frames != 0);
                let produced_samples = progress.output_frames * channels;
                assert!(output[produced_samples..]
                    .iter()
                    .all(|&sample| sample == 12345.0));
                result.extend_from_slice(&output[..produced_samples]);
                consumed += progress.input_frames;
            }
        }
        assert!(!result.is_empty());
        result
    }

    fn signal(frames: usize, channels: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let left = (i as f32 * 0.071).sin() * 0.3;
                let right = (i as f32 * 0.193).cos() * 0.17;
                if channels == 1 {
                    vec![left]
                } else {
                    vec![left, right]
                }
            })
            .collect()
    }

    fn close(actual: &[f32], expected: &[f32]) {
        assert_eq!(actual.len(), expected.len());
        for (i, (&actual, &expected)) in actual.iter().zip(expected).enumerate() {
            assert!(
                (actual - expected).abs() <= 0.000_002,
                "sample {i}: actual={actual} expected={expected}"
            );
        }
    }

    #[test]
    fn rates_have_actual_positive_delay_without_skip_zeros() {
        for rate in [44_100, 48_000] {
            for channels in [1, 2] {
                let owner = NativeRenderResampler::new(rate, channels).unwrap();
                let delay = owner.latency();
                assert!(delay.input_frames > 0);
                assert!(delay.output_frames > 0);
                // Q5 has a finite short filter. Bound capacity, do not invent a
                // queue timestamp or replace the returned delay by a ratio.
                assert!(delay.input_frames < MAX_INPUT_FRAMES as u32);
                assert!(delay.output_frames < MAX_OUTPUT_FRAMES as u32);
                let mut native_input = 0;
                let mut native_output = 0;
                // SAFETY: this live unique owner supplies valid scalar results.
                let status = unsafe {
                    ffi::lanvox_resampler_latency(
                        owner.state.unwrap().as_ptr(),
                        &mut native_input,
                        &mut native_output,
                    )
                };
                assert_eq!(status, 0);
                assert_eq!(
                    delay,
                    ResampleLatency {
                        input_frames: native_input,
                        output_frames: native_output
                    }
                );
            }
        }
    }

    #[test]
    fn actual_stereo_channels_match_separate_mono_and_do_not_crossfeed() {
        for rate in [44_100, 48_000] {
            let interleaved = signal(9_600, 2);
            let left: Vec<_> = interleaved.chunks_exact(2).map(|pair| pair[0]).collect();
            let right: Vec<_> = interleaved.chunks_exact(2).map(|pair| pair[1]).collect();
            let stereo = convert(rate, 2, &interleaved, 240, 257);
            let mono_left = convert(rate, 1, &left, 240, 257);
            let mono_right = convert(rate, 1, &right, 240, 257);
            close(
                &stereo.iter().step_by(2).copied().collect::<Vec<_>>(),
                &mono_left,
            );
            close(
                &stereo
                    .iter()
                    .skip(1)
                    .step_by(2)
                    .copied()
                    .collect::<Vec<_>>(),
                &mono_right,
            );
            // An independent right-channel impulse can never enter left.
            let mut right_only = vec![0.0; 1_920 * 2];
            right_only[1] = 0.5;
            let output = convert(rate, 2, &right_only, 240, 256);
            assert!(output.iter().step_by(2).all(|&sample| sample == 0.0));
            assert!(output
                .iter()
                .skip(1)
                .step_by(2)
                .any(|sample| sample.abs() > 0.1));
        }
    }

    #[test]
    fn impulse_peak_tracks_reported_output_latency_and_startup_is_not_skipped() {
        for rate in [44_100, 48_000] {
            let owner = NativeRenderResampler::new(rate, 1).unwrap();
            let latency = owner.latency();
            let mut input = vec![0.0; 1_920];
            input[0] = 1.0;
            let output = convert(rate, 1, &input, 137, 71);
            let (peak, value) = output
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                .unwrap();
            assert!(value.abs() > 0.5);
            assert!(
                peak.abs_diff(latency.output_frames as usize) <= 1,
                "rate={rate}, peak={peak}, C delay={latency:?}"
            );
            assert!(peak > 0, "no skip_zeros or discarded startup delay");
            assert!(output[0].abs() < 0.01);
        }
    }

    #[test]
    fn constant_stereo_retains_dc_gain_and_sign_after_actual_delay() {
        for rate in [44_100, 48_000] {
            let input: Vec<_> = (0..9_600).flat_map(|_| [0.25, -0.4]).collect();
            let output = convert(rate, 2, &input, 240, 256);
            let start = NativeRenderResampler::new(rate, 2)
                .unwrap()
                .latency()
                .output_frames as usize
                + 240;
            let steady = &output[start * 2..];
            assert!(steady.len() > 960);
            for pair in steady.chunks_exact(2) {
                assert!((pair[0] - 0.25).abs() < 0.002);
                assert!((pair[1] + 0.4).abs() < 0.002);
            }
        }
    }

    #[test]
    fn arbitrary_splits_and_backpressure_preserve_the_same_stream() {
        for rate in [44_100, 48_000] {
            for channels in [1, 2] {
                let input = signal(3_001, channels);
                let baseline = convert(rate, channels, &input, 960, 1_920);
                for (chunk, capacity) in [(1, 1), (137, 17), (240, 71), (959, 256)] {
                    let actual = convert(rate, channels, &input, chunk, capacity);
                    close(&actual, &baseline);
                }
            }
        }
    }

    #[test]
    fn bounded_progress_and_samples_match_direct_c_under_backpressure() {
        for rate in [44_100, 48_000] {
            for channels in [1, 2] {
                let mut checked = NativeRenderResampler::new(rate, channels).unwrap();
                let direct = NativeRenderResampler::new(rate, channels).unwrap();
                let channels = channels as usize;
                let input = signal(500, channels);
                let mut offset = 0;
                let mut saw_partial = false;
                let mut saw_produced_without_consuming = false;
                for _ in 0..300 {
                    let end = (offset + 80).min(500);
                    let offered = &input[offset * channels..end * channels];
                    let mut actual = [99.0; 2];
                    let mut expected = [99.0; 2];
                    let mut consumed = 0;
                    let mut produced = 0;
                    let progress = checked.process(offered, &mut actual[..channels]).unwrap();
                    // SAFETY: live separate unique state, bounded valid slice
                    // lengths, disjoint storage, writable scalar outputs.
                    let status = unsafe {
                        ffi::lanvox_resampler_process(
                            direct.state.unwrap().as_ptr(),
                            offered.as_ptr(),
                            offered.len() as i32,
                            expected.as_mut_ptr(),
                            channels as i32,
                            &mut consumed,
                            &mut produced,
                        )
                    };
                    assert_eq!(status, 0);
                    assert_eq!(
                        progress,
                        ResampleProgress {
                            input_frames: consumed as usize,
                            output_frames: produced as usize
                        }
                    );
                    assert!(progress.input_frames <= end - offset);
                    assert!(progress.output_frames <= 1);
                    assert!(progress.input_frames > 0 || progress.output_frames > 0);
                    assert_eq!(actual.map(f32::to_bits), expected.map(f32::to_bits));
                    saw_partial |= progress.input_frames < end - offset;
                    saw_produced_without_consuming |=
                        progress.input_frames == 0 && progress.output_frames > 0;
                    offset += progress.input_frames;
                }
                assert!(saw_partial, "one-frame capacity must exert backpressure");
                if rate == 44_100 {
                    assert!(
                        saw_produced_without_consuming,
                        "upsampling progress cannot be replaced by an integer ratio"
                    );
                }
                assert!(offset > 0 && offset < 500);
            }
        }
    }
    #[test]
    fn validation_errors_zero_capacity_and_empty_input_preserve_history_and_output() {
        for rate in [44_100, 48_000] {
            let mut owner = NativeRenderResampler::new(rate, 2).unwrap();
            let mut fresh = NativeRenderResampler::new(rate, 2).unwrap();
            let mut output = [7.0; 128];
            assert_eq!(
                owner.process(&[0.0], &mut output),
                Err(ResampleError::InputLength)
            );
            assert_eq!(
                owner.process(&[0.0; 2], &mut output[..3]),
                Err(ResampleError::OutputLength)
            );
            assert_eq!(
                owner.process(&[0.0; (MAX_INPUT_FRAMES + 1) * 2], &mut output),
                Err(ResampleError::InputTooLarge)
            );
            assert_eq!(
                owner.process(&[0.0; 2], &mut [0.0; (MAX_OUTPUT_FRAMES + 1) * 2]),
                Err(ResampleError::OutputTooLarge)
            );
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert_eq!(
                    owner.process(&[0.0, bad], &mut output),
                    Err(ResampleError::NonFiniteInput)
                );
            }
            assert_eq!(
                owner.process(&[], &mut output),
                Ok(ResampleProgress {
                    input_frames: 0,
                    output_frames: 0
                })
            );
            assert_eq!(
                owner.process(&[0.2; 2], &mut []),
                Ok(ResampleProgress {
                    input_frames: 0,
                    output_frames: 0
                })
            );
            assert!(output.iter().all(|&sample| sample == 7.0));
            let input = signal(64, 2);
            let mut expected = [7.0; 128];
            let actual_progress = owner.process(&input, &mut output).unwrap();
            let expected_progress = fresh.process(&input, &mut expected).unwrap();
            assert_eq!(actual_progress, expected_progress);
            close(&output, &expected);
        }
    }

    #[test]
    fn drop_recreate_clears_nonzero_right_channel_filter_history() {
        for rate in [44_100, 48_000] {
            let mut trained = NativeRenderResampler::new(rate, 2).unwrap();
            let history: Vec<_> = (0..960).flat_map(|_| [0.0, 0.7]).collect();
            let mut discarded = [0.0; MAX_OUTPUT_FRAMES * 2];
            for _ in 0..4 {
                trained.process(&history, &mut discarded).unwrap();
            }
            let probe = signal(240, 2);
            let mut warm_output = [0.0; 1_024];
            let mut fresh_output = [0.0; 1_024];
            let mut fresh = NativeRenderResampler::new(rate, 2).unwrap();
            let warm_progress = trained.process(&probe, &mut warm_output).unwrap();
            let fresh_progress = fresh.process(&probe, &mut fresh_output).unwrap();
            // The probe catches retained coefficients/history; prior training
            // must have a visible right-channel effect before claiming reset.
            let shared = warm_progress
                .output_frames
                .min(fresh_progress.output_frames);
            assert!(shared > 40);
            assert!(
                (0..shared).any(|i| (warm_output[i * 2 + 1] - fresh_output[i * 2 + 1]).abs() > 0.1)
            );
            drop(trained);
            let mut recreated = NativeRenderResampler::new(rate, 2).unwrap();
            let mut second_fresh = NativeRenderResampler::new(rate, 2).unwrap();
            let mut actual = [0.0; 1_024];
            let mut expected = [0.0; 1_024];
            assert_eq!(
                recreated.process(&probe, &mut actual).unwrap(),
                second_fresh.process(&probe, &mut expected).unwrap()
            );
            assert_eq!(actual.map(f32::to_bits), expected.map(f32::to_bits));
            assert_eq!(recreated.latency(), second_fresh.latency());
        }
    }

    #[test]
    fn malformed_c_arguments_are_rejected_without_modifying_output() {
        use std::ptr::{null, null_mut};
        // SAFETY: nulls/invalid scalar lengths are rejected before dereference;
        // every nonnull storage pointer below has the claimed valid extent.
        unsafe {
            let mut error = 123;
            assert!(ffi::lanvox_resampler_create(44_100, 1, null_mut()).is_null());
            for (rate, channels) in [(0, 1), (96_000, 1), (44_100, 0), (44_100, 3)] {
                assert!(ffi::lanvox_resampler_create(rate, channels, &mut error).is_null());
                assert_eq!(error, -1);
            }
            let state = ffi::lanvox_resampler_create(44_100, 2, &mut error);
            assert!(!state.is_null());
            assert_eq!(error, 0);
            let input = [0.0; 2];
            let mut output = [77.0; 2];
            let mut consumed = 55;
            let mut produced = 66;
            for length in [i32::MIN, -1, 1, 1_922, i32::MAX] {
                assert_eq!(
                    ffi::lanvox_resampler_process(
                        state,
                        input.as_ptr(),
                        length,
                        output.as_mut_ptr(),
                        2,
                        &mut consumed,
                        &mut produced
                    ),
                    -1
                );
                assert_eq!((consumed, produced), (0, 0));
            }
            for length in [i32::MIN, -1, 1, 3_842, i32::MAX] {
                assert_eq!(
                    ffi::lanvox_resampler_process(
                        state,
                        input.as_ptr(),
                        2,
                        output.as_mut_ptr(),
                        length,
                        &mut consumed,
                        &mut produced
                    ),
                    -1
                );
            }
            assert_eq!(
                ffi::lanvox_resampler_process(
                    null_mut(),
                    input.as_ptr(),
                    2,
                    output.as_mut_ptr(),
                    2,
                    &mut consumed,
                    &mut produced
                ),
                -1
            );
            assert_eq!(
                ffi::lanvox_resampler_process(
                    state,
                    null(),
                    2,
                    output.as_mut_ptr(),
                    2,
                    &mut consumed,
                    &mut produced
                ),
                -1
            );
            assert_eq!(
                ffi::lanvox_resampler_process(
                    state,
                    input.as_ptr(),
                    2,
                    null_mut(),
                    2,
                    &mut consumed,
                    &mut produced
                ),
                -1
            );
            assert_eq!(
                ffi::lanvox_resampler_process(
                    state,
                    input.as_ptr(),
                    2,
                    output.as_mut_ptr(),
                    2,
                    null_mut(),
                    &mut produced
                ),
                -1
            );
            assert_eq!(
                ffi::lanvox_resampler_process(
                    state,
                    input.as_ptr(),
                    2,
                    output.as_mut_ptr(),
                    2,
                    &mut consumed,
                    null_mut()
                ),
                -1
            );
            assert_eq!(
                ffi::lanvox_resampler_latency(null(), &mut consumed, &mut produced),
                -1
            );
            assert_eq!(
                ffi::lanvox_resampler_latency(state, null_mut(), &mut produced),
                -1
            );
            assert_eq!(
                ffi::lanvox_resampler_latency(state, &mut consumed, null_mut()),
                -1
            );
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let nonfinite = [0.0, bad];
                assert_eq!(
                    ffi::lanvox_resampler_process(
                        state,
                        nonfinite.as_ptr(),
                        2,
                        output.as_mut_ptr(),
                        2,
                        &mut consumed,
                        &mut produced
                    ),
                    -1
                );
            }
            assert_eq!(
                ffi::lanvox_resampler_process(
                    state,
                    input.as_ptr(),
                    0,
                    output.as_mut_ptr(),
                    2,
                    &mut consumed,
                    &mut produced
                ),
                0
            );
            assert_eq!((consumed, produced), (0, 0));
            assert_eq!(
                ffi::lanvox_resampler_process(
                    state,
                    input.as_ptr(),
                    2,
                    output.as_mut_ptr(),
                    0,
                    &mut consumed,
                    &mut produced
                ),
                0
            );
            assert_eq!((consumed, produced), (0, 0));
            assert_eq!(output, [77.0; 2]);
            ffi::lanvox_resampler_destroy(state);
            ffi::lanvox_resampler_destroy(null_mut());
        }
    }

    #[test]
    fn invalidated_owner_cannot_process_even_an_empty_block() {
        let mut owner = NativeRenderResampler::new(48_000, 1).unwrap();
        owner.destroy();
        let mut output = [77.0; 64];
        assert_eq!(
            owner.process(&[0.1; 64], &mut output),
            Err(ResampleError::Invalidated)
        );
        assert_eq!(
            owner.process(&[], &mut output),
            Err(ResampleError::Invalidated)
        );
        assert_eq!(output, [77.0; 64]);
        owner.destroy(); // Double retirement is safe; Drop is also idempotent.
    }
}
