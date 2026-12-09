//! Exact processor/slot lifecycle tests; no native devices or clock qualification.
use super::*;
use crate::render_reference::{
    CaptureSegment, LinearCaptureSpan, NativeDuplexFormat, NativeInputCursor, NativeSupport,
    ReferenceEndpoints, ReferenceWriter, SoftwarePairingMap,
};

fn config() -> AudioPipelineConfig {
    AudioPipelineConfig {
        noise_suppression: NoiseSuppressionMode::Off,
        agc_enabled: false,
        dtx_enabled: false,
        ..Default::default()
    }
}
fn endpoints(known: bool) -> ReferenceEndpoints {
    let format = NativeDuplexFormat {
        input_rate_hz: 48_000,
        input_channels: 1,
        output_rate_hz: 48_000,
        output_channels: 2,
    };
    if known {
        ReferenceBinding::new_known_paired(
            format,
            SoftwarePairingMap::Native48k {
                capture_origin: 0,
                render_origin: 0,
            },
        )
        .unwrap()
    } else {
        ReferenceBinding::new_unaligned(format).unwrap()
    }
}
fn segment(input: &mut NativeInputCursor, stamp: &CaptureStamp) -> CaptureSegment {
    let position = input.next_frame().unwrap();
    input.begin_segment(stamp, position)
}
fn context(
    input: &mut NativeInputCursor,
    segment: &CaptureSegment,
    start: u64,
) -> NativeCaptureContext {
    // First frame's position 0 was consumed when opening the segment.
    let extra = if start == 0 { 959 } else { 960 };
    for _ in 0..extra {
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
fn render(writer: &mut ReferenceWriter) {
    let reservation = writer.begin_callback(960).unwrap();
    writer.record_final(reservation, &[0.125f32; 1920], 2);
}
fn raw() -> AudioFrame {
    AudioFrame {
        samples: std::array::from_fn(|n| if n % 2 == 0 { -0.0 } else { 0.123_456_79 }),
    }
}
fn bits(frame: &AudioFrame) -> [u32; FRAME_SAMPLES] {
    frame.samples.map(f32::to_bits)
}

#[test]
fn no_context_and_unaligned_keep_every_near_bit_and_real_tick_encodes() {
    let config = config();
    let controls = AudioControls::new(&config);
    let mut processor = AudioProcessor::new(&config, controls.clone()).unwrap();
    let channels = processor.channels();
    let stamp = controls.capture_stamp().unwrap();
    let mut no_context = raw();
    let original = bits(&no_context);
    assert!(!processor.apply_reference_aec(&mut no_context, &stamp, None));
    assert_eq!(bits(&no_context), original);
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = endpoints(false);
    assert!(channels.install_reference_binding(binding.clone()));
    let segment = segment(&mut input, &stamp);
    render(&mut writer);
    let context = context(&mut input, &segment, 0);
    channels.push_capture_native(raw(), stamp, context);
    processor.process_tick(Instant::now());
    let tap = processor.take_aec_test_tap().unwrap();
    assert!(!tap.cancelled);
    assert_eq!(tap.original.map(f32::to_bits), original);
    assert_eq!(tap.processed.map(f32::to_bits), original);
    let packet = channels.try_encoded_authorized().unwrap();
    assert!(channels.permits_encoded(&packet));
    // Unaligned reference failure never blocks the ordinary voice packet.
    assert_eq!(packet.variants.legacy.codec, CodecKind::ImaAdpcm);
}

#[test]
fn stale_context_and_exact_cleanup_cannot_relabel_or_remove_replacement() {
    let config = config();
    let controls = AudioControls::new(&config);
    let mut processor = AudioProcessor::new(&config, controls.clone()).unwrap();
    let channels = processor.channels();
    let stamp = controls.capture_stamp().unwrap();
    let ReferenceEndpoints {
        binding: old,
        mut writer,
        mut input,
    } = endpoints(true);
    let segment = segment(&mut input, &stamp);
    render(&mut writer);
    let old_context = context(&mut input, &segment, 0);
    assert!(channels.install_reference_binding(old.clone()));
    let replacement = endpoints(true).binding;
    assert!(channels.install_reference_binding(replacement.clone()));
    assert!(!old.is_current());
    channels.clear_reference_binding(old.id());
    assert!(channels
        .reference_install_slot
        .resolve(replacement.id())
        .is_some());
    let mut frame = raw();
    let original = bits(&frame);
    assert!(!processor.apply_reference_aec(&mut frame, &stamp, Some(old_context)));
    assert_eq!(bits(&frame), original);
    assert!(replacement.is_current());
    channels.clear_reference_binding(replacement.id());
    assert!(!replacement.is_current());
    assert!(channels
        .reference_install_slot
        .resolve(replacement.id())
        .is_none());
}

#[test]
fn missing_reference_never_becomes_a_zero_reference() {
    let config = config();
    let controls = AudioControls::new(&config);
    let mut processor = AudioProcessor::new(&config, controls.clone()).unwrap();
    let stamp = controls.capture_stamp().unwrap();
    let ReferenceEndpoints {
        binding, mut input, ..
    } = endpoints(true);
    processor.channels.install_reference_binding(binding);
    let segment = segment(&mut input, &stamp);
    let context = context(&mut input, &segment, 0);
    let mut frame = raw();
    let original = bits(&frame);
    assert!(!processor.apply_reference_aec(&mut frame, &stamp, Some(context)));
    assert_eq!(bits(&frame), original);
    #[cfg(feature = "aec-speex")]
    assert!(processor.aec_epoch.is_none());
}

#[test]
fn worker_constructor_error_is_returned_without_hardware() {
    let config = AudioPipelineConfig {
        sample_rate_hz: 44_100,
        ..config()
    };
    let controls = AudioControls::new(&config);
    assert!(matches!(
        AudioRuntime::start(&config, controls.clone()),
        Err(AudioError::UnsupportedConfiguration)
    ));
    assert!(!controls.telemetry().running);
}

#[test]
fn runtime_failed_prepare_keeps_old_and_success_detach_stop_clear_exact_ids() {
    let host = LoopbackAudioHarness::new(config()).unwrap();
    let mut runtime = AudioRuntime {
        channels: host.channels.clone(),
        stopped: Arc::new(AtomicBool::new(false)),
        worker: None,
        devices: None,
        active_selection: None,
        reference_id: None,
    };
    let old = endpoints(false).binding;
    let old_active = Arc::new(AtomicBool::new(false));
    let old_stream =
        DeviceAudioStream::virtual_stream_with_reference(old_active.clone(), old.clone());
    runtime
        .rebind_devices_with(Some(AudioDeviceSelection::default()), |_, _| Ok(old_stream))
        .unwrap();
    assert!(old_active.load(Ordering::Acquire));
    assert_eq!(runtime.reference_id, Some(old.id()));
    let pending = endpoints(false).binding;
    let pending_active = Arc::new(AtomicBool::new(false));
    assert!(runtime
        .rebind_devices_with(Some(AudioDeviceSelection::default()), |_, _| {
            let pending_stream = DeviceAudioStream::virtual_stream_with_reference(
                pending_active.clone(),
                pending.clone(),
            );
            assert!(old.is_current());
            assert!(old_active.load(Ordering::Acquire));
            drop(pending_stream);
            Err(AudioError::Device("staged output failed".into()))
        })
        .is_err());
    assert!(!pending.is_current());
    assert!(!pending_active.load(Ordering::Acquire));
    assert!(old.is_current());
    assert!(runtime
        .channels
        .reference_install_slot
        .resolve(old.id())
        .is_some());
    let replacement = endpoints(false).binding;
    let replacement_active = Arc::new(AtomicBool::new(false));
    let next = DeviceAudioStream::virtual_stream_with_reference(
        replacement_active.clone(),
        replacement.clone(),
    );
    runtime
        .rebind_devices_with(Some(AudioDeviceSelection::default()), |_, _| Ok(next))
        .unwrap();
    assert!(!old_active.load(Ordering::Acquire));
    assert!(!old.is_current());
    assert!(replacement_active.load(Ordering::Acquire));
    assert_eq!(runtime.reference_id, Some(replacement.id()));
    runtime.channels.clear_reference_binding(old.id());
    assert!(runtime
        .channels
        .reference_install_slot
        .resolve(replacement.id())
        .is_some());
    // Device error retires the Arc before its getter/stop can observe it.
    replacement.retire();
    assert!(runtime
        .devices
        .as_ref()
        .unwrap()
        .reference_binding()
        .is_none());
    runtime.rebind_devices(None).unwrap();
    assert!(runtime.reference_id.is_none());
    assert!(!replacement_active.load(Ordering::Acquire));
    let last = endpoints(false).binding;
    let last_active = Arc::new(AtomicBool::new(false));
    let final_stream =
        DeviceAudioStream::virtual_stream_with_reference(last_active.clone(), last.clone());
    runtime
        .rebind_devices_with(Some(AudioDeviceSelection::default()), |_, _| {
            Ok(final_stream)
        })
        .unwrap();
    runtime.stop();
    assert!(!last.is_current());
    assert!(!last_active.load(Ordering::Acquire));
    assert!(runtime.reference_id.is_none());
    assert!(runtime
        .channels
        .reference_install_slot
        .resolve(last.id())
        .is_none());
}

#[cfg(feature = "aec-speex")]
#[test]
fn native_without_metadata_and_real_backlog_discard_retire_c_history() {
    let config = config();
    let controls = AudioControls::new(&config);
    let mut processor = AudioProcessor::new(&config, controls.clone()).unwrap();
    let stamp = controls.capture_stamp().unwrap();
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = endpoints(true);
    processor.channels.install_reference_binding(binding);
    let segment = segment(&mut input, &stamp);
    render(&mut writer);
    let context = context(&mut input, &segment, 0);
    processor
        .channels
        .push_capture_native(raw(), stamp.clone(), context);
    processor.process_tick(Instant::now());
    assert!(processor.take_aec_test_tap().unwrap().cancelled);
    assert!(processor.aec_epoch.is_some());
    // Existing trim policy discards a genuine backlog, not ordinary two-block
    // callback bursts. Resetting only AEC must leave voice producing a frame.
    for _ in 0..5 {
        processor
            .channels
            .push_capture_stamped(raw(), stamp.clone());
    }
    processor.process_tick(Instant::now());
    let tap = processor.take_aec_test_tap().unwrap();
    assert!(!tap.cancelled);
    assert_eq!(
        tap.original.map(f32::to_bits),
        tap.processed.map(f32::to_bits)
    );
    assert!(processor.aec_epoch.is_none());
    assert_eq!(processor.channels.capture.len(), 1);
    assert!(processor.channels.try_encoded_authorized().is_some());
}

#[cfg(feature = "aec-speex")]
#[test]
fn successful_halves_commit_together_and_bad_second_half_preserves_all_bits() {
    let config = config();
    let controls = AudioControls::new(&config);
    let mut processor = AudioProcessor::new(&config, controls.clone()).unwrap();
    let stamp = controls.capture_stamp().unwrap();
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = endpoints(true);
    assert!(processor
        .channels
        .install_reference_binding(binding.clone()));
    let segment = segment(&mut input, &stamp);
    render(&mut writer);
    let first_context = context(&mut input, &segment, 0);
    let mut frame = raw();
    assert!(processor.apply_reference_aec(&mut frame, &stamp, Some(first_context)));
    assert!(processor.aec_epoch.is_some());
    assert_ne!(
        bits(&frame),
        bits(&raw()),
        "real C quantization has reached both halves"
    );
    render(&mut writer);
    let second_context = context(&mut input, &segment, 960);
    let mut malformed = raw();
    malformed.samples[800] = f32::from_bits(0x7fc0_0042);
    let original = bits(&malformed);
    assert!(!processor.apply_reference_aec(&mut malformed, &stamp, Some(second_context)));
    assert_eq!(
        bits(&malformed),
        original,
        "the successful first 480 must not leak into a failed 960"
    );
    assert!(processor.aec_epoch.is_none());
    assert!(processor.aec_context.is_none());
}

#[cfg(feature = "aec-speex")]
#[test]
fn explicit_off_and_retired_original_stamp_never_invoke_c() {
    let config = AudioPipelineConfig {
        enable_aec: false,
        ..config()
    };
    let controls = AudioControls::new(&config);
    let mut processor = AudioProcessor::new(&config, controls.clone()).unwrap();
    let stamp = controls.capture_stamp().unwrap();
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = endpoints(true);
    assert!(processor.channels.install_reference_binding(binding));
    let segment = segment(&mut input, &stamp);
    render(&mut writer);
    let context = context(&mut input, &segment, 0);
    let mut frame = raw();
    let original = bits(&frame);
    assert!(!processor.apply_reference_aec(&mut frame, &stamp, Some(context)));
    assert_eq!(bits(&frame), original);
    assert!(processor.aec_epoch.is_none());
    controls.set_audio_state(true, false, NoiseSuppressionMode::Off);
    controls.set_audio_state(false, false, NoiseSuppressionMode::Off);
    processor.aec_enabled = true;
    assert!(!processor.apply_reference_aec(&mut frame, &stamp, Some(context)));
    assert_eq!(bits(&frame), original);
    assert!(processor.aec_epoch.is_none());
}

#[cfg(feature = "aec-speex")]
#[test]
fn original_reference_permission_or_gap_changed_between_halves_rolls_back_full_frame() {
    for boundary in 0..3 {
        let config = config();
        let controls = AudioControls::new(&config);
        let mut processor = AudioProcessor::new(&config, controls.clone()).unwrap();
        let stamp = controls.capture_stamp().unwrap();
        let ReferenceEndpoints {
            binding,
            mut writer,
            mut input,
        } = endpoints(true);
        processor
            .channels
            .install_reference_binding(binding.clone());
        let segment = segment(&mut input, &stamp);
        render(&mut writer);
        let context = context(&mut input, &segment, 0);
        let revoke_controls = controls.clone();
        processor.aec_after_first_half = Some(Box::new(move || {
            if boundary == 0 {
                binding.retire();
            } else if boundary == 1 {
                revoke_controls.set_audio_state(true, false, NoiseSuppressionMode::Off);
            } else {
                for _ in 0..65 {
                    let token = writer.begin_callback(240).unwrap();
                    writer.record_final(token, &[0.0f32; 480], 2);
                }
            }
        }));
        let mut frame = raw();
        let original = bits(&frame);
        assert!(!processor.apply_reference_aec(&mut frame, &stamp, Some(context)));
        assert!(
            processor.aec_after_first_half.is_none(),
            "barrier must execute after real first C call"
        );
        assert_eq!(bits(&frame), original);
        assert!(processor.aec_epoch.is_none());
        assert!(processor.aec_context.is_none());
    }
}

#[cfg(not(feature = "aec-speex"))]
#[test]
fn known_software_pair_stays_bit_exact_without_c_feature() {
    let config = config();
    let controls = AudioControls::new(&config);
    let mut processor = AudioProcessor::new(&config, controls.clone()).unwrap();
    let stamp = controls.capture_stamp().unwrap();
    let ReferenceEndpoints {
        binding,
        mut writer,
        mut input,
    } = endpoints(true);
    processor.channels.install_reference_binding(binding);
    let segment = segment(&mut input, &stamp);
    render(&mut writer);
    let context = context(&mut input, &segment, 0);
    let mut frame = raw();
    let original = bits(&frame);
    assert!(!processor.apply_reference_aec(&mut frame, &stamp, Some(context)));
    assert_eq!(bits(&frame), original);
}

#[cfg(feature = "aec-speex")]
#[test]
fn real_tick_withdrawal_rejects_encoding_and_regrant_recreates_trained_c_history() {
    use crate::aec_test_fixture::{fixture, RATE};
    for gate_epoch in [false, true] {
        let signal = fixture(RenderChannels::Stereo);
        let config = config();
        let (gate, controller) = AudioTransmitGate::new_closed(Instant::now());
        let controller = Arc::new(Mutex::new(controller));
        let grant = controller.lock().unwrap().begin_continuous().unwrap();
        let base = AudioControls::new(&config);
        let controls = if gate_epoch {
            base.with_transmit_gate(gate)
        } else {
            base
        };
        let mut processor = AudioProcessor::new(&config, controls.clone()).unwrap();
        let channels = processor.channels();
        let ReferenceEndpoints {
            binding,
            mut writer,
            mut input,
        } = endpoints(true);
        assert!(channels.install_reference_binding(binding));
        let stamp = controls.capture_stamp().unwrap();
        let active_segment = segment(&mut input, &stamp);
        let now = Instant::now();
        // Frozen seeded FIR source. Continuous training is a precondition, not
        // a substitute for the unchanged A 16s acoustic acceptance windows.
        let fresh_probe = |offset: usize| {
            let fresh_controls = AudioControls::new(&config);
            let mut fresh = AudioProcessor::new(&config, fresh_controls.clone()).unwrap();
            let ReferenceEndpoints {
                binding,
                mut writer,
                mut input,
            } = endpoints(true);
            fresh.channels.install_reference_binding(binding);
            let stamp = fresh_controls.capture_stamp().unwrap();
            let fresh_segment = segment(&mut input, &stamp);
            let reference: Vec<_> = (offset..offset + FRAME_SAMPLES)
                .flat_map(|i| [signal.left[i], signal.right[i]])
                .collect();
            let token = writer.begin_callback(FRAME_SAMPLES).unwrap();
            writer.record_final(token, &reference, 2);
            let context = context(&mut input, &fresh_segment, 0);
            fresh.channels.push_capture_native(
                AudioFrame {
                    samples: std::array::from_fn(|i| signal.microphone[offset + i]),
                },
                stamp,
                context,
            );
            fresh.process_tick(now);
            let tap = fresh.take_aec_test_tap().unwrap();
            assert!(tap.cancelled);
            tap
        };
        let probe_offset = 6 * RATE;
        let revoke_offset = probe_offset + FRAME_SAMPLES;
        {
            let mut feed = |processor: &mut AudioProcessor,
                            offset: usize,
                            segment: &CaptureSegment,
                            stamp: &CaptureStamp| {
                let pcm = std::array::from_fn(|i| signal.microphone[offset + i]);
                let reference: Vec<_> = (offset..offset + FRAME_SAMPLES)
                    .flat_map(|i| [signal.left[i], signal.right[i]])
                    .collect();
                let token = writer.begin_callback(FRAME_SAMPLES).unwrap();
                writer.record_final(token, &reference, 2);
                let context = context(&mut input, segment, offset as u64);
                channels.push_capture_native(AudioFrame { samples: pcm }, stamp.clone(), context);
                processor.process_tick(
                    now + Duration::from_millis((offset / FRAME_SAMPLES * 20) as u64),
                );
                processor.take_aec_test_tap().unwrap()
            };
            for offset in (0..6 * RATE).step_by(FRAME_SAMPLES) {
                assert!(feed(&mut processor, offset, &active_segment, &stamp).cancelled);
                let packet = channels.try_encoded_authorized().unwrap();
                assert!(channels.permits_encoded(&packet));
            }
            let warm = feed(&mut processor, probe_offset, &active_segment, &stamp);
            assert!(warm.cancelled);
            assert!(channels.try_encoded_authorized().is_some());
            // Compare exactly the same nonzero block against a separate fresh
            // actual processor/C path. Trained state must have observable effect.
            let untrained = fresh_probe(probe_offset);
            let warm_energy: f64 = warm.processed.iter().map(|&x| f64::from(x).powi(2)).sum();
            let fresh_energy: f64 = untrained
                .processed
                .iter()
                .map(|&x| f64::from(x).powi(2))
                .sum();
            assert!(fresh_energy > 1e-5);
            assert!(
                warm_energy < fresh_energy,
                "prior FIR training must actually cancel echo"
            );
            assert!(warm
                .processed
                .iter()
                .zip(untrained.processed)
                .any(|(&left, right)| (left - right).abs() > 0.001));

            let revoked_controls = controls.clone();
            let revoked_controller = controller.clone();
            processor.aec_after_first_half = Some(Box::new(move || {
                if gate_epoch {
                    assert!(revoked_controller.lock().unwrap().end_hold(&grant));
                } else {
                    revoked_controls.set_audio_state(true, false, NoiseSuppressionMode::Off);
                }
            }));
            let withdrawn = feed(&mut processor, revoke_offset, &active_segment, &stamp);
            assert!(processor.aec_after_first_half.is_none());
            assert!(!withdrawn.cancelled);
            assert_eq!(
                withdrawn.original.map(f32::to_bits),
                withdrawn.processed.map(f32::to_bits)
            );
            assert!(
                channels.try_encoded_authorized().is_none(),
                "real final permits_encoded must reject withdrawn stamp"
            );
            assert!(!controls.permits_capture(&stamp));
            assert!(processor.aec_epoch.is_none());
            assert!(processor.aec_context.is_none());
            // End mutable feed captures before reopening the real input segment.
        }
        if gate_epoch {
            controller.lock().unwrap().begin_continuous().unwrap();
        } else {
            controls.set_audio_state(false, false, NoiseSuppressionMode::Off);
        }
        let new_stamp = controls.capture_stamp().unwrap();
        assert!(!new_stamp.same(&stamp));
        let resumed_segment = segment(&mut input, &new_stamp);
        let resume_offset = revoke_offset + FRAME_SAMPLES;
        let reference: Vec<_> = (resume_offset..resume_offset + FRAME_SAMPLES)
            .flat_map(|i| [signal.left[i], signal.right[i]])
            .collect();
        let token = writer.begin_callback(FRAME_SAMPLES).unwrap();
        writer.record_final(token, &reference, 2);
        let context = context(&mut input, &resumed_segment, resume_offset as u64);
        channels.push_capture_native(
            AudioFrame {
                samples: std::array::from_fn(|i| signal.microphone[resume_offset + i]),
            },
            new_stamp,
            context,
        );
        processor.process_tick(now + Duration::from_secs(7));
        let resumed = processor.take_aec_test_tap().unwrap();
        assert!(resumed.cancelled);
        let clean = fresh_probe(resume_offset);
        assert_eq!(
            resumed.processed.map(f32::to_bits),
            clean.processed.map(f32::to_bits),
            "regrant must recreate the same state as a new actual C instance"
        );
        let packet = channels.try_encoded_authorized().unwrap();
        assert!(channels.permits_encoded(&packet));
    }
}
