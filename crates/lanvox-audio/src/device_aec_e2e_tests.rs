//! Candidate child module of `device`; no CPAL host/device is opened.
//! Requires the real pipeline test tap and the unchanged A acoustic fixture.
use super::*;
use crate::aec_backend::RenderChannels;
use crate::aec_test_fixture::{assert_evaluation, fixture, Signal, TOTAL};
use crate::dsp::CaptureDsp;
use crate::pipeline::AudioProcessor;
use crate::render_reference::{ReferenceEndpoints, SoftwarePairingMap};
use crate::{AudioControls, AudioPipelineConfig, CodecKind, NoiseSuppressionMode};
use std::time::{Duration, Instant};

fn configuration(aec: bool) -> AudioPipelineConfig {
    AudioPipelineConfig {
        enable_aec: aec,
        noise_suppression: NoiseSuppressionMode::Off,
        agc_enabled: false,
        dtx_enabled: false,
        ..Default::default()
    }
}

// The software source occupies the existing cursor's original 960-frame source
// storage. It does not enter the reference ring except via render_output_buffer.
// At 48k/phase0 the extra source lookahead after the final returned sample is
// discarded when installing the next software source block. No input/reference
// position, floor, pairing result, AEC outcome or codec output is synthesized.
fn fixture_cursor(
    channels: &AudioChannels,
    signal: &Signal,
    start: usize,
    layout: RenderChannels,
    near_only: bool,
) -> OutputCursor {
    let samples = std::array::from_fn(|i| {
        if near_only {
            [0.0; 2]
        } else if layout == RenderChannels::Stereo {
            [signal.left[start + i], signal.right[start + i]]
        } else {
            [signal.left[start + i]; 2]
        }
    });
    OutputCursor {
        frame: crate::StereoAudioFrame { samples },
        sources: vec![],
        game: None,
        revision: Some(channels.controls().playback_revision()),
        cursor: 2,
        phase: 0.0,
        a: samples[0],
        b: samples[1],
        primed: true,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReferenceCase {
    Qualified,
    AecOff,
    Unaligned,
    NativeMissing,
}

struct PathRun {
    processed: Vec<f32>,
    original: Vec<f32>,
}

fn run_real_path(
    layout: RenderChannels,
    signal: &Signal,
    near_only: bool,
    case: ReferenceCase,
) -> PathRun {
    let qualified = case != ReferenceCase::Unaligned;
    let native_metadata = case != ReferenceCase::NativeMissing;
    let expect_cancel = case == ReferenceCase::Qualified;
    let config = configuration(case != ReferenceCase::AecOff);
    let controls = AudioControls::new(&config);
    // The processor/C owners remain on this test thread throughout.
    let mut processor = AudioProcessor::new(&config, controls).unwrap();
    let channels = processor.channels();
    let lanes = if layout == RenderChannels::Mono { 1 } else { 2 };
    let format = NativeDuplexFormat {
        input_rate_hz: 48_000,
        input_channels: 1,
        output_rate_hz: 48_000,
        output_channels: lanes,
    };
    let endpoints = if qualified {
        ReferenceBinding::new_known_paired(
            format,
            SoftwarePairingMap::Native48k {
                capture_origin: 0,
                render_origin: 0,
            },
        )
    } else {
        ReferenceBinding::new_unaligned(format)
    };
    let ReferenceEndpoints {
        binding,
        mut writer,
        input,
    } = endpoints.unwrap();
    assert!(channels.install_reference_binding(binding.clone()));
    let mut framer = InputFramer::with_reference(48_000, Some(input));
    let microphone = if near_only {
        &signal.near
    } else {
        &signal.microphone
    };
    let mut output = Vec::with_capacity(TOTAL);
    let mut original = Vec::with_capacity(TOTAL);
    let mut expected_dsp = CaptureDsp::new(NoiseSuppressionMode::Off);
    let mut expected_codec = CodecKind::ImaAdpcm.create().unwrap();
    let mut expected_opus = channels.opus_available().then(|| {
        crate::OpusCodec::new_with_fec(config.voice_bitrate_kbps, config.enable_opus_fec).unwrap()
    });
    let mut cancelled_frames = 0;
    let now = Instant::now();

    // Establish the real original capture segment and Acquire floor=0 BEFORE
    // reserving/rendering the first callback. No manufactured context/floor.
    framer.push_with(microphone[0], &channels, |_, _, _| {
        panic!("one input sample cannot complete a 960-sample frame")
    });
    assert_eq!(framer.cursor, 1);
    assert!(framer.segment.is_some());

    for start in (0..TOTAL).step_by(FRAME_SAMPLES) {
        let mut cursor = fixture_cursor(&channels, signal, start, layout, near_only);
        let mut final_pcm = vec![f32::NAN; FRAME_SAMPLES * usize::from(lanes)];
        render_output_buffer(
            &mut final_pcm,
            &channels,
            &mut cursor,
            lanes,
            48_000,
            [true, false],
            Some(&mut writer),
        );
        // Positive witness of the actual typed device buffer, independently of
        // what the ring consumer/processor subsequently reports.
        for (i, frame) in final_pcm.chunks_exact(usize::from(lanes)).enumerate() {
            let expected_left = if near_only {
                0.0
            } else {
                signal.left[start + i]
            };
            assert_eq!(frame[0].to_bits(), expected_left.to_bits());
            if lanes == 2 {
                let expected_right = if near_only {
                    0.0
                } else {
                    signal.right[start + i]
                };
                assert_eq!(frame[1].to_bits(), expected_right.to_bits());
            }
        }
        let first = if start == 0 { 1 } else { start };
        let mut emitted = 0;
        let mut emitted_pcm = None;
        for &sample in &microphone[first..start + FRAME_SAMPLES] {
            framer.push_with(sample, &channels, |frame, stamp, context| {
                emitted += 1;
                emitted_pcm = Some(frame.samples);
                if native_metadata {
                    let context = context.expect("the original InputFramer must supply context");
                    assert_eq!(context.binding_id(), binding.id());
                    channels.push_capture_native(frame, stamp, context);
                } else {
                    // No consumer sees these contexts; the ring eventually
                    // fills and metadata can become None. This must neither
                    // reset the near framer nor invent a replacement context.
                    channels.push_capture_stamped(frame, stamp);
                }
            });
        }
        assert_eq!(emitted, 1);
        processor.process_tick(now + Duration::from_millis((start / FRAME_SAMPLES * 20) as u64));
        let tap = processor.take_aec_test_tap().expect("actual pre-DSP tap");
        assert_eq!(
            tap.original.map(f32::to_bits),
            emitted_pcm.unwrap().map(f32::to_bits),
            "the processor must use the actual original device frame"
        );
        // Original InputFramer's previous + 1*(sample-previous) interpolation
        // can round by a few float LSBs even at 48k. Do not rewrite the frozen
        // microphone data or claim bit identity across that original operation.
        for (&actual, &frozen) in tap
            .original
            .iter()
            .zip(&microphone[start..start + FRAME_SAMPLES])
        {
            assert!((actual - frozen).abs() <= 2.0 * f32::EPSILON);
        }
        original.extend_from_slice(&tap.original);
        assert_eq!(
            tap.cancelled, expect_cancel,
            "no bypass may pass acoustic proof"
        );
        cancelled_frames += usize::from(tap.cancelled);
        if !tap.cancelled {
            assert_eq!(
                tap.original.map(f32::to_bits),
                tap.processed.map(f32::to_bits)
            );
        }
        assert!(tap
            .processed
            .iter()
            .all(|x| x.is_finite() && x.abs() < 0.999));
        output.extend_from_slice(&tap.processed);

        // Run an independent copy of the original DSP/codec over the actual C
        // result. This checks that the tap is the real PCM subsequently encoded.
        let mut expected_frame = AudioFrame {
            samples: tap.processed,
        };
        expected_dsp.process_with_options(
            &mut expected_frame,
            100,
            NoiseSuppressionMode::Off,
            false,
            false,
        );
        let packet = channels
            .try_encoded_authorized()
            .expect("actual authorized codec output");
        assert!(channels.permits_encoded(&packet));
        assert_eq!(
            packet.variants.legacy.sequence,
            (start / FRAME_SAMPLES) as u16
        );
        assert_eq!(packet.variants.legacy.timestamp, start as u32);
        assert_eq!(
            packet.variants.legacy.payload,
            expected_codec.encode(&expected_frame).unwrap()
        );
        let decoded = CodecKind::ImaAdpcm
            .create()
            .unwrap()
            .decode(&packet.variants.legacy.payload)
            .unwrap();
        assert!(decoded.samples.iter().all(|s| s.is_finite()));
        if let Some(codec) = &mut expected_opus {
            use crate::VoiceCodec;
            let opus = packet
                .variants
                .opus
                .as_ref()
                .expect("real enabled Opus output");
            assert_eq!(opus.payload, codec.encode(&expected_frame).unwrap());
        } else {
            assert!(packet.variants.opus.is_none());
        }
        assert!(channels.try_encoded_authorized().is_none());
    }
    assert_eq!(
        cancelled_frames,
        if expect_cancel {
            TOTAL / FRAME_SAMPLES
        } else {
            0
        }
    );
    channels.clear_reference_binding(binding.id());
    assert!(!binding.is_current());
    PathRun {
        processed: output,
        original,
    }
}

#[test]
fn actual_final_buffer_ring_input_processor_c_dsp_codec_mono_fixed_acoustics() {
    let signal = fixture(RenderChannels::Mono);
    let result = run_real_path(
        RenderChannels::Mono,
        &signal,
        false,
        ReferenceCase::Qualified,
    );
    let baseline = run_real_path(
        RenderChannels::Mono,
        &signal,
        true,
        ReferenceCase::Qualified,
    );
    assert_evaluation(
        RenderChannels::Mono,
        &signal,
        &result.processed,
        &baseline.processed,
    );
}

#[test]
fn actual_final_buffer_ring_input_processor_c_dsp_codec_stereo_fixed_acoustics() {
    let signal = fixture(RenderChannels::Stereo);
    let result = run_real_path(
        RenderChannels::Stereo,
        &signal,
        false,
        ReferenceCase::Qualified,
    );
    let baseline = run_real_path(
        RenderChannels::Stereo,
        &signal,
        true,
        ReferenceCase::Qualified,
    );
    assert_evaluation(
        RenderChannels::Stereo,
        &signal,
        &result.processed,
        &baseline.processed,
    );
}

#[test]
fn actual_processor_off_missing_native_and_unaligned_preserve_original_pre_dsp_bits() {
    let signal = fixture(RenderChannels::Stereo);
    for case in [
        ReferenceCase::AecOff,
        ReferenceCase::Unaligned,
        ReferenceCase::NativeMissing,
    ] {
        let result = run_real_path(RenderChannels::Stereo, &signal, false, case);
        assert_eq!(
            result
                .processed
                .iter()
                .map(|x| x.to_bits())
                .collect::<Vec<_>>(),
            result
                .original
                .iter()
                .map(|x| x.to_bits())
                .collect::<Vec<_>>()
        );
    }
}
