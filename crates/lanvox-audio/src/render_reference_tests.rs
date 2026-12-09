//! Pure production-bridge tests. No device, callback timestamp or fake AEC.
use super::*;
use crate::{AudioControls, AudioPipelineConfig};

fn stamp() -> CaptureStamp {
    AudioControls::new(&AudioPipelineConfig::default())
        .capture_stamp()
        .unwrap()
}
fn format(channels: u16) -> NativeDuplexFormat {
    NativeDuplexFormat {
        input_rate_hz: 48_000,
        input_channels: 1,
        output_rate_hz: 48_000,
        output_channels: channels,
    }
}
fn paired(channels: u16, render_origin: u64) -> ReferenceEndpoints {
    ReferenceBinding::new_known_paired(
        format(channels),
        SoftwarePairingMap::Native48k {
            capture_origin: 0,
            render_origin,
        },
    )
    .unwrap()
}
fn begin(input: &mut NativeInputCursor, stamp: &CaptureStamp) -> CaptureSegment {
    let position = input.next_frame().unwrap();
    input.begin_segment(stamp, position)
}
fn context(
    input: &mut NativeInputCursor,
    segment: &CaptureSegment,
    start: u64,
) -> NativeCaptureContext {
    while input.next < start + 960 {
        input.next_frame().unwrap();
    }
    segment
        .context_for_frame(
            input,
            LinearCaptureSpan {
                native_origin: 0,
                produced_48k_start: start,
                produced_48k_end: start + 960,
                support: NativeSupport {
                    first: start.saturating_sub(1),
                    last: start + 959,
                },
                first_phase: start as f64,
                last_phase: (start + 959) as f64,
            },
        )
        .unwrap()
}
fn write<T>(writer: &mut ReferenceWriter, data: &[T], channels: u16)
where
    T: cpal::Sample,
    f32: cpal::FromSample<T>,
{
    let token = writer
        .begin_callback(data.len() / usize::from(channels))
        .unwrap();
    writer.record_final(token, data, channels);
}
fn flattened(frame: &PairedRender20ms) -> &[f32] {
    match frame.render() {
        Render20ms::Mono(samples) => samples,
        Render20ms::Stereo(samples) => samples,
    }
}
fn signal(frames: usize, channels: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|i| {
            (0..channels)
                .map(move |lane| (i % 113) as f32 * 0.003 * if lane == 0 { 1.0 } else { -1.0 })
        })
        .collect()
}

#[test]
fn exact_final_buffer_survives_irregular_callbacks_stereo_and_consumer_partial() {
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = paired(2, 0);
    let stamp = stamp();
    let segment = begin(&mut input, &stamp);
    let source = signal(1920, 2);
    let mut start = 0;
    for frames in [13, 481, 227, 2, 1197] {
        write(&mut writer, &source[start * 2..(start + frames) * 2], 2);
        start += frames;
    }
    let first = context(&mut input, &segment, 0);
    let second = context(&mut input, &segment, 960);
    let mut consumer = ReferenceConsumer::new();
    let actual = consumer.pair(&binding, &first, &stamp).unwrap();
    assert_eq!(flattened(&actual), &source[..1920]);
    assert!(actual.reference_is_current(&binding));
    let actual = consumer.pair(&binding, &second, &stamp).unwrap();
    assert_eq!(flattened(&actual), &source[1920..]);
    assert_eq!(binding.chunks.len(), 0);
}

fn typed_roundtrip<T>(channels: u16)
where
    T: cpal::Sample + cpal::FromSample<f32>,
    f32: cpal::FromSample<T>,
{
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = paired(channels, 0);
    let stamp = stamp();
    let segment = begin(&mut input, &stamp);
    let count = usize::from(channels);
    let lanes = binding.layout().channels();
    let mut actual_device: Vec<T> = (0..960 * count)
        .map(|i| {
            let lane = i % count;
            let x = if lane >= 2 {
                0.0
            } else if lane == 0 {
                0.123_456_79
            } else {
                -0.234_567_9
            };
            <T as cpal::FromSample<f32>>::from_sample_(x)
        })
        .collect();
    // A noncomplete native frame is not turned into another reference frame.
    if count > 1 {
        actual_device.push(<T as cpal::FromSample<f32>>::from_sample_(0.91));
    }
    let original: Vec<f32> = actual_device
        .iter()
        .map(|&x| <f32 as cpal::FromSample<T>>::from_sample_(x))
        .collect();
    write(&mut writer, &actual_device, channels);
    let context = context(&mut input, &segment, 0);
    let actual = ReferenceConsumer::new()
        .pair(&binding, &context, &stamp)
        .unwrap();
    let expected: Vec<f32> = original[..960 * count]
        .chunks_exact(count)
        .flat_map(|frame| frame[..lanes].iter().copied())
        .collect();
    assert_eq!(flattened(&actual), expected);
    assert_eq!(
        actual_device
            .iter()
            .map(|&x| <f32 as cpal::FromSample<T>>::from_sample_(x))
            .collect::<Vec<_>>(),
        original
    );
}
#[test]
fn all_ten_native_formats_copy_postquantization_mono_stereo_and_extra_zero_lanes() {
    for channels in [1, 2, 4] {
        typed_roundtrip::<f32>(channels);
        typed_roundtrip::<f64>(channels);
        typed_roundtrip::<i8>(channels);
        typed_roundtrip::<i16>(channels);
        typed_roundtrip::<i32>(channels);
        typed_roundtrip::<i64>(channels);
        typed_roundtrip::<u8>(channels);
        typed_roundtrip::<u16>(channels);
        typed_roundtrip::<u32>(channels);
        typed_roundtrip::<u64>(channels);
    }
}

#[test]
fn inflight_old_callback_is_entirely_excluded_even_when_its_record_finishes_late() {
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = paired(1, 960);
    let old = writer.begin_callback(960).unwrap();
    let stamp = stamp();
    let segment = begin(&mut input, &stamp);
    assert_eq!(segment.floor, 960);
    writer.record_final(old, &[0.9; 960], 1);
    write(&mut writer, &[0.125; 960], 1);
    let context = context(&mut input, &segment, 0);
    let result = ReferenceConsumer::new()
        .pair(&binding, &context, &stamp)
        .unwrap();
    assert_eq!(flattened(&result), &[0.125; 960]);
}

#[test]
fn no_suffix_of_a_chunk_crossing_epoch_floor_is_salvaged() {
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = paired(1, 120);
    let stamp = stamp();
    let mut segment = begin(&mut input, &stamp);
    // Deliberately model a stale malformed range straddling the floor. The
    // actual writer floor is always a reservation boundary, never this value.
    segment.floor = 120;
    write(&mut writer, &[0.7; 1200], 1);
    let context = context(&mut input, &segment, 0);
    assert!(matches!(
        ReferenceConsumer::new().pair(&binding, &context, &stamp),
        Err(PairFailure::MissingReference)
    ));
}

#[test]
fn full_ring_preserves_bounded_history_and_unaligned_drains_even_stale_gap_context() {
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = ReferenceBinding::new_unaligned(format(2)).unwrap();
    let stamp = stamp();
    let segment = begin(&mut input, &stamp);
    let context = context(&mut input, &segment, 0);
    for _ in 0..REFERENCE_CHUNKS + 5 {
        write(&mut writer, &[0.2; 480], 2);
    }
    assert_eq!(binding.chunks.len(), REFERENCE_CHUNKS);
    assert_eq!(binding.gap.load(Ordering::Acquire), 5);
    assert_eq!(binding.chunks.pop().unwrap().sequence, 1); // no force-overwrite
    let mut consumer = ReferenceConsumer::new();
    assert!(matches!(
        consumer.pair(&binding, &context, &stamp),
        Err(PairFailure::Unaligned)
    ));
    assert_eq!(binding.chunks.len(), 0);
    assert!(!binding.consumed.load(Ordering::Acquire));
    write(&mut writer, &[0.3; 480], 2);
    assert_eq!(binding.chunks.len(), 1);
}

#[test]
fn gap_invalidates_midframe_metadata_but_does_not_rewind_native_cursor() {
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = paired(1, 0);
    let stamp = stamp();
    let segment = begin(&mut input, &stamp);
    for _ in 0..REFERENCE_CHUNKS + 1 {
        write(&mut writer, &[0.1; 240], 1);
    }
    while input.next < 960 {
        input.next_frame().unwrap();
    }
    assert!(segment
        .context_for_frame(
            &input,
            LinearCaptureSpan {
                native_origin: 0,
                produced_48k_start: 0,
                produced_48k_end: 960,
                support: NativeSupport {
                    first: 0,
                    last: 959
                },
                first_phase: 0.0,
                last_phase: 959.0,
            }
        )
        .is_none());
    assert_eq!(input.next, 960);
    assert!(binding.is_current());
}

#[test]
fn gap_after_pair_revokes_original_proof_and_does_not_consume_a_successor_binding() {
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = paired(1, 0);
    let stamp = stamp();
    let segment = begin(&mut input, &stamp);
    write(&mut writer, &[0.1; 960], 1);
    let context = context(&mut input, &segment, 0);
    let mut consumer = ReferenceConsumer::new();
    let proof = consumer.pair(&binding, &context, &stamp).unwrap();
    for _ in 0..REFERENCE_CHUNKS + 1 {
        write(&mut writer, &[0.2; 240], 1);
    }
    assert!(!proof.reference_is_current(&binding));
    assert!(matches!(
        consumer.pair(&binding, &context, &stamp),
        Err(PairFailure::Gap)
    ));
    let successor = paired(1, 0);
    assert!(matches!(
        consumer.pair(&successor.binding, &context, &stamp),
        Err(PairFailure::BindingMismatch)
    ));
    assert_eq!(successor.binding.chunks.len(), 0);
}

#[test]
fn installed_slot_only_resolves_exact_original_id_and_stale_clear_cannot_remove_successor() {
    let old = paired(1, 0);
    let next = paired(1, 0);
    let slot = ReferenceInstallSlot::new();
    assert!(slot.install(old.binding.clone()));
    assert!(slot.resolve(old.binding.id()).is_some());
    assert!(slot.install(next.binding.clone()));
    assert!(!old.binding.is_current());
    assert!(slot.resolve(old.binding.id()).is_none());
    slot.clear_exact(old.binding.id());
    assert!(slot.resolve(next.binding.id()).is_some());
    assert!(!slot.install(old.binding));
    slot.clear_exact(next.binding.id());
    assert!(!next.binding.is_current());
    assert!(slot.resolve(next.binding.id()).is_none());
}

#[test]
fn native_absolute_position_does_not_restart_when_metadata_segment_changes() {
    let mut endpoints = paired(1, 0);
    let stamp = stamp();
    let mut old = begin(&mut endpoints.input, &stamp);
    for _ in 0..123 {
        endpoints.input.next_frame().unwrap();
    }
    old.invalidate();
    let position = endpoints.input.next_frame().unwrap();
    assert_eq!(position.index(), 124);
    let next = endpoints.input.begin_segment(&stamp, position);
    assert_ne!(old.run, next.run);
    assert_eq!(endpoints.input.next_frame().unwrap().index(), 125);
}

#[test]
fn metadata_rejects_wrong_cursor_invalid_span_and_retired_reference() {
    let mut old = paired(1, 0);
    let mut next = paired(1, 0);
    let stamp = stamp();
    let segment = begin(&mut old.input, &stamp);
    while old.input.next < 960 {
        old.input.next_frame().unwrap();
    }
    let span = LinearCaptureSpan {
        native_origin: 0,
        produced_48k_start: 0,
        produced_48k_end: 960,
        support: NativeSupport {
            first: 0,
            last: 959,
        },
        first_phase: 0.0,
        last_phase: 959.0,
    };
    assert!(segment.context_for_frame(&old.input, span).is_some());
    next.input.next_frame().unwrap();
    assert!(segment.context_for_frame(&next.input, span).is_none());
    assert!(segment
        .context_for_frame(
            &old.input,
            LinearCaptureSpan {
                last_phase: f64::NAN,
                ..span
            }
        )
        .is_none());
    assert!(segment
        .context_for_frame(
            &old.input,
            LinearCaptureSpan {
                produced_48k_end: 959,
                ..span
            }
        )
        .is_none());
    old.binding.retire();
    assert!(segment.context_for_frame(&old.input, span).is_none());
    assert!(old.writer.begin_callback(20).is_none());
    assert_eq!(old.binding.chunks.len(), 0);
}

#[test]
fn duplicate_consumer_cannot_drain_or_release_the_current_consumer_claim() {
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = paired(1, 0);
    let stamp = stamp();
    let segment = begin(&mut input, &stamp);
    write(&mut writer, &[0.1; 1920], 1);
    let first = context(&mut input, &segment, 0);
    let second = context(&mut input, &segment, 960);
    let mut owner = ReferenceConsumer::new();
    let mut duplicate = ReferenceConsumer::new();
    owner.pair(&binding, &first, &stamp).unwrap();
    assert!(matches!(
        duplicate.pair(&binding, &second, &stamp),
        Err(PairFailure::ConsumerBusy)
    ));
    assert!(binding.consumed.load(Ordering::Acquire));
    assert_eq!(
        flattened(&owner.pair(&binding, &second, &stamp).unwrap()),
        &[0.1; 960]
    );
    owner.reset();
    assert!(!binding.consumed.load(Ordering::Acquire));
}

#[test]
fn uncompleted_ticket_and_position_overflow_retire_only_the_bridge() {
    let mut a = paired(1, 0);
    let _first = a.writer.begin_callback(1).unwrap();
    assert!(a.writer.begin_callback(1).is_none());
    assert!(!a.binding.is_current());
    let mut b = paired(1, 0);
    b.writer.end = u64::MAX;
    assert!(b.writer.begin_callback(1).is_none());
    assert!(!b.binding.is_current());
    let mut c = paired(1, 0);
    c.input.next = u64::MAX;
    assert!(c.input.next_frame().is_none());
    assert!(!c.binding.is_current());
}

#[test]
fn missing_reference_never_manufactures_silence_and_reset_releases_cached_history() {
    let ReferenceEndpoints {
        binding, mut input, ..
    } = paired(1, 0);
    let stamp = stamp();
    let segment = begin(&mut input, &stamp);
    let context = context(&mut input, &segment, 0);
    let mut consumer = ReferenceConsumer::new();
    assert!(matches!(
        consumer.pair(&binding, &context, &stamp),
        Err(PairFailure::MissingReference)
    ));
    assert!(consumer.pending.is_none() && consumer.converted.is_none());
    assert!(!binding.consumed.load(Ordering::Acquire));
}

#[test]
fn producer_buffer_reuse_cannot_change_already_copied_pcm_or_retire_its_proof() {
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = paired(1, 0);
    let stamp = stamp();
    let segment = begin(&mut input, &stamp);
    let mut native = [0.125; 960];
    write(&mut writer, &native, 1);
    native.fill(-0.875);
    let context = context(&mut input, &segment, 0);
    let actual = ReferenceConsumer::new()
        .pair(&binding, &context, &stamp)
        .unwrap();
    assert_eq!(flattened(&actual), &[0.125; 960]);
    assert!(actual.reference_is_current(&binding));
    binding.retire();
    assert!(!actual.reference_is_current(&binding));
    assert_eq!(native, [-0.875; 960]);
}

#[test]
fn original_stamp_rotation_expires_old_metadata_and_partial_reference_history() {
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = paired(1, 960);
    let original_stamp = stamp();
    let original = begin(&mut input, &original_stamp);
    let old_context = context(&mut input, &original, 0);
    write(&mut writer, &[0.75; 960], 1);
    let next_stamp = stamp(); // different original lineage, no numeric forging
    let position = input.next_frame().unwrap();
    let next = input.begin_segment(&next_stamp, position);
    while input.next < 1920 {
        input.next_frame().unwrap();
    }
    let span = LinearCaptureSpan {
        native_origin: 960,
        produced_48k_start: 0,
        produced_48k_end: 960,
        support: NativeSupport {
            first: 960,
            last: 1919,
        },
        first_phase: 0.0,
        last_phase: 959.0,
    };
    assert!(original.context_for_frame(&input, span).is_none());
    let current = next.context_for_frame(&input, span).unwrap();
    assert!(!old_context.same_segment(&current));
    assert_eq!(current.floor, 960);
    write(&mut writer, &[0.125; 960], 1);
    // Explicit known map would target render_origin + native input 960 =1920.
    // Queued old origin960 PCM cannot be relabeled to fill the missing target.
    assert!(matches!(
        ReferenceConsumer::new().pair(&binding, &current, &next_stamp),
        Err(PairFailure::MissingReference)
    ));
}

#[test]
fn native_44100_positions_are_observations_not_automatic_pairing() {
    let mut f = format(2);
    f.input_rate_hz = 44_100;
    f.output_rate_hz = 44_100;
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = ReferenceBinding::new_unaligned(f).unwrap();
    let stamp = stamp();
    let segment = begin(&mut input, &stamp);
    while input.next < 883 {
        input.next_frame().unwrap();
    }
    let context = segment
        .context_for_frame(
            &input,
            LinearCaptureSpan {
                native_origin: 0,
                produced_48k_start: 0,
                produced_48k_end: 960,
                support: NativeSupport {
                    first: 0,
                    last: 882,
                },
                first_phase: 0.0,
                last_phase: 881.08125,
            },
        )
        .unwrap();
    write(&mut writer, &[0.25; 1764], 2);
    assert!(matches!(
        ReferenceConsumer::new().pair(&binding, &context, &stamp),
        Err(PairFailure::Unaligned)
    ));
    assert_eq!(binding.chunks.len(), 0);
}

#[cfg(not(feature = "aec-speex"))]
#[test]
fn known_44100_without_backend_fails_honestly_instead_of_substituting_linear_pcm() {
    let mut f = format(2);
    f.output_rate_hz = 44_100;
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = ReferenceBinding::new_known_paired(
        f,
        SoftwarePairingMap::Resampled {
            capture_native_origin: 0,
            capture_48k_origin: 0,
            render_native_origin: 0,
            render_48k_origin: 0,
            paired_render_48k_origin: 0,
            latency_native_frames: 0,
            latency_48k_frames: 0,
        },
    )
    .unwrap();
    let stamp = stamp();
    let segment = begin(&mut input, &stamp);
    write(&mut writer, &[0.2; 1920], 2);
    let context = context(&mut input, &segment, 0);
    assert!(matches!(
        ReferenceConsumer::new().pair(&binding, &context, &stamp),
        Err(PairFailure::BackendUnavailable)
    ));
    assert!(!binding.consumed.load(Ordering::Acquire));
}

#[cfg(feature = "aec-speex")]
#[test]
fn known_44100_uses_actual_c_progress_and_explicit_latency_for_both_channels() {
    let source = signal(1600, 2);
    let mut direct = NativeRenderResampler::new(44_100, 2).unwrap();
    let latency = direct.latency();
    let mut expected = Vec::new();
    // Independent large, unequal partitions versus the ring's <=240 frames.
    let mut offset = 0;
    for length in [887, 713] {
        let end = offset + length;
        while offset < end {
            let mut buffer = [f32::NAN; 3840];
            let progress = direct
                .process(&source[offset * 2..end * 2], &mut buffer)
                .unwrap();
            assert!(progress.input_frames > 0 || progress.output_frames > 0);
            offset += progress.input_frames;
            expected.extend_from_slice(&buffer[..progress.output_frames * 2]);
        }
    }
    let mut f = format(2);
    f.output_rate_hz = 44_100;
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = ReferenceBinding::new_known_paired(
        f,
        SoftwarePairingMap::Resampled {
            capture_native_origin: 0,
            capture_48k_origin: 0,
            render_native_origin: 0,
            render_48k_origin: 0,
            paired_render_48k_origin: u64::from(latency.output_frames),
            latency_native_frames: latency.input_frames,
            latency_48k_frames: latency.output_frames,
        },
    )
    .unwrap();
    let stamp = stamp();
    let segment = begin(&mut input, &stamp);
    write(&mut writer, &source, 2);
    let context = context(&mut input, &segment, 0);
    let actual = ReferenceConsumer::new()
        .pair(&binding, &context, &stamp)
        .unwrap();
    let start = latency.output_frames as usize * 2;
    assert!(expected.len() >= start + 1920);
    for (a, b) in flattened(&actual)
        .iter()
        .zip(&expected[start..start + 1920])
    {
        assert!(
            (a - b).abs() < 1e-6,
            "actual C stream partition mismatch: {a} vs {b}"
        );
    }
    assert!(flattened(&actual)
        .chunks_exact(2)
        .any(|pair| pair[0].abs() > 0.01 && pair[1] < -0.01));
}
