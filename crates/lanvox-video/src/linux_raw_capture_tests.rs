use super::*;
use crate::{CaptureEvent, LanVoxScreenCodec, ScreenSharePipeline, VideoEncoderConfig};

fn size() -> CaptureSize {
    CaptureSize {
        width: 2,
        height: 2,
    }
}
fn layout(format: LinuxRawFormat) -> LinuxRawLayout {
    LinuxRawLayout {
        size: size(),
        format,
        row_stride: 8,
        chunk_offset: 0,
        chunk_size: 16,
    }
}
fn fixture(format: LinuxRawFormat) -> (LinuxRawFrameCapturer, LinuxRawCaptureIngress, CaptureGate) {
    let (capturer, ingress, gate) = prepare_linux_raw_capture(LinuxRawCaptureOptions {
        max_native: CaptureSize {
            width: 1920,
            height: 1080,
        },
        max_fps: 30,
    })
    .unwrap();
    let slot = ingress.slot_handle();
    gate.install_observer(Arc::new(move |_| slot.clear()))
        .unwrap();
    ingress.format_ready(1, size(), format).unwrap();
    (capturer, ingress, gate)
}
fn ticket(ingress: &LinuxRawCaptureIngress, generation: u64, micros: u64) -> LinuxRawBufferTicket {
    ingress
        .reserve_at(
            generation,
            ingress.shared.origin + Duration::from_micros(micros),
        )
        .unwrap()
}
fn ready(capturer: &mut LinuxRawFrameCapturer) -> CaptureSample {
    match capturer.poll_capture().unwrap() {
        CapturePoll::Ready(sample) => sample,
        CapturePoll::Pending => panic!("missing admitted raw frame"),
    }
}
fn pending(capturer: &mut LinuxRawFrameCapturer) {
    assert!(matches!(
        capturer.poll_capture().unwrap(),
        CapturePoll::Pending
    ));
}

#[test]
fn four_colored_formats_preserve_alpha_or_fill_x_with_padded_offset_rows() {
    let colors = [
        255, 0, 13, 0, 7, 255, 19, 17, 11, 23, 255, 128, 23, 45, 67, 255,
    ];
    for format in [
        LinuxRawFormat::Rgba,
        LinuxRawFormat::Bgra,
        LinuxRawFormat::Rgbx,
        LinuxRawFormat::Bgrx,
    ] {
        let (mut capturer, ingress, _) = fixture(format);
        let mut input = colors;
        let mut expected = colors;
        for (src, dest) in input.chunks_exact_mut(4).zip(expected.chunks_exact_mut(4)) {
            if matches!(format, LinuxRawFormat::Bgra | LinuxRawFormat::Bgrx) {
                src.swap(0, 2);
            }
            if matches!(format, LinuxRawFormat::Rgbx | LinuxRawFormat::Bgrx) {
                dest[3] = 255;
            }
        }
        let mut bytes = vec![99; 3];
        bytes.extend_from_slice(&input[..8]);
        bytes.extend_from_slice(&[88; 4]);
        bytes.extend_from_slice(&input[8..]); // no final trailing padding
        let owned = ticket(&ingress, 1, 1);
        let stamp = owned.stamp.clone();
        assert!(ingress
            .submit_rows(
                owned,
                LinuxRawLayout {
                    row_stride: 12,
                    chunk_offset: 3,
                    chunk_size: 20,
                    ..layout(format)
                },
                &bytes
            )
            .unwrap());
        let sample = ready(&mut capturer);
        assert_eq!(sample.frame.rgba, expected);
        assert_eq!(sample.frame.timestamp_us, 1);
        assert_eq!(sample.stamp, Some(stamp));
        assert!(sample.timing.is_none());
        pending(&mut capturer);
    }
}

#[test]
fn invalid_layouts_fail_before_copy_and_release_ticket_without_publication() {
    let bad = [
        LinuxRawLayout {
            row_stride: -8,
            ..layout(LinuxRawFormat::Rgba)
        },
        LinuxRawLayout {
            row_stride: 0,
            ..layout(LinuxRawFormat::Rgba)
        },
        LinuxRawLayout {
            row_stride: 7,
            ..layout(LinuxRawFormat::Rgba)
        },
        LinuxRawLayout {
            chunk_offset: usize::MAX,
            ..layout(LinuxRawFormat::Rgba)
        },
        LinuxRawLayout {
            chunk_size: usize::MAX,
            chunk_offset: 1,
            ..layout(LinuxRawFormat::Rgba)
        },
        LinuxRawLayout {
            chunk_size: 15,
            ..layout(LinuxRawFormat::Rgba)
        },
        LinuxRawLayout {
            chunk_offset: 1,
            ..layout(LinuxRawFormat::Rgba)
        },
        LinuxRawLayout {
            row_stride: i32::MAX,
            ..layout(LinuxRawFormat::Rgba)
        },
        LinuxRawLayout {
            size: CaptureSize {
                width: 0,
                height: 2,
            },
            ..layout(LinuxRawFormat::Rgba)
        },
        LinuxRawLayout {
            format: LinuxRawFormat::Bgra,
            ..layout(LinuxRawFormat::Rgba)
        },
    ];
    let (mut capturer, ingress, _) = fixture(LinuxRawFormat::Rgba);
    for value in bad {
        let mut copied = false;
        assert!(ingress
            .submit_with(ticket(&ingress, 1, 1), value, &[4; 16], || copied = true)
            .is_err());
        assert!(!copied);
        pending(&mut capturer);
        assert!(ingress.shared.state.lock().unwrap().accepted.is_none());
    }
    assert!(ingress.reserve_buffer(1).is_some());
    assert!(validate_layout(
        LinuxRawLayout {
            size: CaptureSize {
                width: 8192,
                height: 8192
            },
            ..layout(LinuxRawFormat::Rgba)
        },
        usize::MAX
    )
    .is_err());
    assert!(validate_layout(
        LinuxRawLayout {
            size: CaptureSize {
                width: 8193,
                height: 1
            },
            ..layout(LinuxRawFormat::Rgba)
        },
        usize::MAX
    )
    .is_err());
}

#[test]
fn observer_readiness_options_and_generation_boundaries() {
    for options in [
        LinuxRawCaptureOptions {
            max_native: CaptureSize {
                width: 0,
                height: 2,
            },
            max_fps: 30,
        },
        LinuxRawCaptureOptions {
            max_native: CaptureSize {
                width: 8193,
                height: 2,
            },
            max_fps: 30,
        },
        LinuxRawCaptureOptions {
            max_native: size(),
            max_fps: 0,
        },
        LinuxRawCaptureOptions {
            max_native: size(),
            max_fps: 31,
        },
    ] {
        assert!(prepare_linux_raw_capture(options).is_err());
    }
    let (mut capturer, ingress, gate) = prepare_linux_raw_capture(LinuxRawCaptureOptions {
        max_native: size(),
        max_fps: 30,
    })
    .unwrap();
    assert!(ingress.reserve_buffer(1).is_none());
    assert!(ingress
        .format_ready(1, size(), LinuxRawFormat::Rgba)
        .is_err());
    let slot = ingress.slot_handle();
    gate.install_observer(Arc::new(move |_| slot.clear()))
        .unwrap();
    assert!(ingress
        .format_ready(2, size(), LinuxRawFormat::Rgba)
        .is_err());
    assert!(ingress
        .format_ready(
            1,
            CaptureSize {
                width: 3,
                height: 1
            },
            LinuxRawFormat::Rgba
        )
        .is_err());
    ingress
        .format_ready(1, size(), LinuxRawFormat::Rgba)
        .unwrap();
    assert!(ingress
        .format_ready(1, size(), LinuxRawFormat::Bgra)
        .is_err());
    assert!(ingress.reserve_buffer(2).is_none());
    assert!(ingress.begin_resize(2).is_none());
    assert!(matches!(
        capturer.capture_frame(),
        Err(VideoError::CapturePending)
    ));
    pending(&mut capturer);
}

#[test]
fn foreign_ticket_never_releases_other_ingress_reservation() {
    let (_a, ingress_a, _) = fixture(LinuxRawFormat::Rgba);
    let (mut b, ingress_b, _) = fixture(LinuxRawFormat::Rgba);
    let a_ticket = ticket(&ingress_a, 1, 1);
    let b_ticket = ticket(&ingress_b, 1, 1);
    assert!(!ingress_b
        .submit_rows(a_ticket, layout(LinuxRawFormat::Rgba), &[1; 16])
        .unwrap());
    assert!(ingress_b.reserve_buffer(1).is_none());
    assert!(ingress_a.reserve_buffer(1).is_some());
    assert!(ingress_b
        .submit_rows(b_ticket, layout(LinuxRawFormat::Rgba), &[2; 16])
        .unwrap());
    assert_eq!(ready(&mut b).frame.rgba, vec![2; 16]);
}

#[test]
fn latest_slot_replaces_once_and_only_accepted_frames_advance_timeline() {
    let (mut capturer, ingress, _) = fixture(LinuxRawFormat::Rgba);
    assert!(ingress
        .submit_rows(
            ticket(&ingress, 1, 100_000),
            layout(LinuxRawFormat::Rgba),
            &[1; 16]
        )
        .unwrap());
    for micros in [100_000, 100_001, 133_333] {
        assert!(!ingress
            .submit_rows(
                ticket(&ingress, 1, micros),
                layout(LinuxRawFormat::Rgba),
                &[9; 16]
            )
            .unwrap());
    }
    assert!(ingress
        .submit_rows(
            ticket(&ingress, 1, 133_334),
            layout(LinuxRawFormat::Rgba),
            &[2; 16]
        )
        .unwrap());
    assert_eq!(ready(&mut capturer).frame.rgba, vec![2; 16]);
    pending(&mut capturer);
    let old = ingress
        .shared
        .origin
        .checked_sub(Duration::from_micros(1))
        .unwrap();
    assert!(ingress
        .submit_rows(
            ingress.reserve_at(1, old).unwrap(),
            layout(LinuxRawFormat::Rgba),
            &[3; 16]
        )
        .is_err());
    assert_eq!(
        ingress.shared.state.lock().unwrap().accepted.unwrap().1,
        133_334
    );
    // Quantization equality must not be hidden by a fabricated +1 timestamp.
    let same_micro =
        ingress.shared.origin + Duration::from_micros(133_334) + Duration::from_nanos(999);
    assert!(!ingress
        .submit_rows(
            ingress.reserve_at(1, same_micro).unwrap(),
            layout(LinuxRawFormat::Rgba),
            &[4; 16]
        )
        .unwrap());
}

#[test]
fn resize_reentry_retires_original_before_notification_and_keeps_copy_occupied() {
    let (mut capturer, ingress, gate) = prepare_linux_raw_capture(LinuxRawCaptureOptions {
        max_native: size(),
        max_fps: 30,
    })
    .unwrap();
    let callback = Arc::downgrade(&ingress.shared);
    let slot = ingress.slot_handle();
    gate.install_observer(Arc::new(move |event| {
        slot.clear();
        if let CaptureEvent::EpochRetired(stamp) = event {
            let callback = LinuxRawCaptureIngress {
                shared: callback.upgrade().unwrap(),
            };
            assert!(!stamp.is_current());
            assert!(callback.reserve_buffer(1).is_none());
            assert!(callback
                .format_ready(2, size(), LinuxRawFormat::Bgra)
                .is_err());
        }
    }))
    .unwrap();
    ingress
        .format_ready(1, size(), LinuxRawFormat::Rgba)
        .unwrap();
    let owned = ticket(&ingress, 1, 100_000);
    let old = owned.stamp.clone();
    assert!(!ingress
        .submit_with(owned, layout(LinuxRawFormat::Rgba), &[1; 16], || {
            assert_eq!(ingress.begin_resize(1), Some(2));
            assert!(!old.is_current());
            ingress
                .format_ready(2, size(), LinuxRawFormat::Bgra)
                .unwrap();
            assert!(ingress.reserve_buffer(2).is_none());
        })
        .unwrap());
    pending(&mut capturer);
    // Discarded old copy did not consume timeline or relabel its pixels.
    let owned = ticket(&ingress, 2, 1);
    let next = owned.stamp.clone();
    assert_ne!(old, next);
    assert!(ingress
        .submit_rows(
            owned,
            layout(LinuxRawFormat::Bgra),
            &[11, 22, 33, 44].repeat(4)
        )
        .unwrap());
    let sample = ready(&mut capturer);
    assert_eq!(sample.frame.rgba, [33, 22, 11, 44].repeat(4));
    assert_eq!(sample.stamp, Some(next));
}

#[test]
fn copy_barrier_cross_thread_resize_never_admits_retired_pixels() {
    let (mut capturer, ingress, _) = fixture(LinuxRawFormat::Rgba);
    let worker = ingress.clone();
    let owned = ticket(&ingress, 1, 1);
    let old = owned.stamp.clone();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let copy_barrier = barrier.clone();
    let handle = std::thread::spawn(move || {
        worker.submit_with(owned, layout(LinuxRawFormat::Rgba), &[1; 16], || {
            copy_barrier.wait();
            copy_barrier.wait();
        })
    });
    barrier.wait();
    assert_eq!(ingress.begin_resize(1), Some(2));
    ingress
        .format_ready(2, size(), LinuxRawFormat::Rgba)
        .unwrap();
    assert!(!old.is_current());
    assert!(ingress.reserve_buffer(2).is_none());
    barrier.wait();
    assert!(!handle.join().unwrap().unwrap());
    pending(&mut capturer);
    assert!(ingress.reserve_buffer(2).is_some());
}

#[test]
fn different_native_size_resize_rejects_old_layout_and_retires_captured_sample() {
    let (mut capturer, ingress, _) = fixture(LinuxRawFormat::Rgba);
    assert!(ingress
        .submit_rows(
            ticket(&ingress, 1, 1),
            layout(LinuxRawFormat::Rgba),
            &[1; 16],
        )
        .unwrap());
    let previous = ready(&mut capturer);
    let previous_stamp = previous.stamp.as_ref().unwrap();
    assert!(previous_stamp.is_current());
    assert_eq!(ingress.begin_resize(1), Some(2));
    assert!(!previous_stamp.is_current());
    assert_eq!(previous.frame.rgba, vec![1; 16]);
    pending(&mut capturer);
    assert!(ingress.reserve_buffer(2).is_none());
    let next_size = CaptureSize {
        width: 3,
        height: 1,
    };
    ingress
        .format_ready(2, next_size, LinuxRawFormat::Rgba)
        .unwrap();
    pending(&mut capturer);
    assert!(ingress
        .submit_rows(
            ticket(&ingress, 2, 50_000),
            layout(LinuxRawFormat::Rgba),
            &[9; 16],
        )
        .is_err());
    pending(&mut capturer);
    let pixels = [255, 0, 0, 17, 0, 255, 0, 128, 0, 0, 255, 255];
    assert!(ingress
        .submit_rows(
            ticket(&ingress, 2, 50_000),
            LinuxRawLayout {
                size: next_size,
                row_stride: 12,
                chunk_size: 12,
                ..layout(LinuxRawFormat::Rgba)
            },
            &pixels,
        )
        .unwrap());
    let next = ready(&mut capturer);
    let next_stamp = next.stamp.as_ref().unwrap();
    assert_ne!(previous_stamp, next_stamp);
    assert!(next_stamp.is_current());
    assert_eq!(next_stamp.native_size(), next_size);
    assert_eq!((next.frame.width, next.frame.height), (3, 1));
    assert_eq!(next.frame.rgba, pixels);
    assert_eq!(next.frame.timestamp_us, 50_000);
    pending(&mut capturer);
}

#[test]
fn close_cancel_drop_and_weak_slot_revoke_without_fake_native_cleanup() {
    for during_copy in [false, true] {
        let (mut capturer, ingress, gate) = fixture(LinuxRawFormat::Rgba);
        let owned = ticket(&ingress, 1, 1);
        let old = owned.stamp.clone();
        if !during_copy {
            gate.cancel();
        }
        assert!(!ingress
            .submit_with(owned, layout(LinuxRawFormat::Rgba), &[1; 16], || {
                ingress.close(CaptureCloseReason::DeviceLost);
            })
            .unwrap());
        assert!(!old.is_current());
        assert!(ingress.reserve_buffer(1).is_none());
        assert!(matches!(
            capturer.poll_capture(),
            Err(VideoError::CaptureTerminated(_))
        ));
    }
    let (capturer, ingress, gate) = fixture(LinuxRawFormat::Rgba);
    let slot = ingress.slot_handle();
    let weak = Arc::downgrade(&ingress.shared);
    drop(capturer);
    assert_eq!(gate.terminal_reason(), Some(CaptureCloseReason::Cancelled));
    assert!(ingress
        .format_ready(1, size(), LinuxRawFormat::Rgba)
        .is_err());
    drop(ingress);
    assert!(weak.upgrade().is_none());
    slot.clear();
}

#[test]
fn dropping_unused_ticket_releases_reservation_and_close_clears_published_slot() {
    let (mut capturer, ingress, gate) = fixture(LinuxRawFormat::Rgba);
    let unused = ticket(&ingress, 1, 1);
    assert!(ingress.reserve_buffer(1).is_none());
    drop(unused);
    let owned = ticket(&ingress, 1, 2);
    let stamp = owned.stamp.clone();
    assert!(ingress
        .submit_rows(owned, layout(LinuxRawFormat::Rgba), &[3; 16])
        .unwrap());
    assert!(ingress.shared.state.lock().unwrap().latest.is_some());
    ingress.close(CaptureCloseReason::DeviceLost);
    assert!(!stamp.is_current());
    assert_eq!(gate.terminal_reason(), Some(CaptureCloseReason::DeviceLost));
    assert!(ingress.shared.state.lock().unwrap().latest.is_none());
    assert!(matches!(
        capturer.poll_capture(),
        Err(VideoError::CaptureTerminated(
            CaptureCloseReason::DeviceLost
        ))
    ));
    assert!(ingress.reserve_buffer(1).is_none());
}

#[test]
fn observer_panics_and_reentrant_close_fail_closed_without_ingress_lock() {
    // Separate fixture to install a callback that closes during retirement.
    let (_other, raw, gate) = prepare_linux_raw_capture(LinuxRawCaptureOptions {
        max_native: size(),
        max_fps: 30,
    })
    .unwrap();
    let reentrant = Arc::downgrade(&raw.shared);
    gate.install_observer(Arc::new(move |event| {
        if matches!(event, CaptureEvent::EpochRetired(_)) {
            let reentrant = LinuxRawCaptureIngress {
                shared: reentrant.upgrade().unwrap(),
            };
            reentrant.close(CaptureCloseReason::OwnerFailed);
            panic!("synthetic observer failure");
        }
    }))
    .unwrap();
    raw.format_ready(1, size(), LinuxRawFormat::Rgba).unwrap();
    assert!(raw.begin_resize(1).is_none());
    assert!(raw.reserve_buffer(1).is_none());
    assert_eq!(
        gate.terminal_reason(),
        Some(CaptureCloseReason::OwnerFailed)
    );
}

#[test]
fn generation_and_ticket_serial_exhaustion_permanently_close() {
    let (_capturer, ingress, gate) = fixture(LinuxRawFormat::Rgba);
    ingress.shared.state.lock().unwrap().serial = u64::MAX;
    assert!(ingress.reserve_buffer(1).is_none());
    assert_eq!(
        gate.terminal_reason(),
        Some(CaptureCloseReason::EpochExhausted)
    );
    let (_other, ingress, gate) = fixture(LinuxRawFormat::Rgba);
    ingress.shared.state.lock().unwrap().generation = u64::MAX;
    assert!(ingress.begin_resize(u64::MAX).is_none());
    assert_eq!(
        gate.terminal_reason(),
        Some(CaptureCloseReason::EpochExhausted)
    );
}

#[test]
fn real_pipeline_raw_ingress_encodes_colors_and_renegotiation_requires_keyframe() {
    let (capturer, ingress, gate) = fixture(LinuxRawFormat::Rgba);
    let mut pipeline = ScreenSharePipeline::new(
        Box::new(capturer),
        VideoEncoderConfig {
            width: 2,
            height: 2,
            target_fps: 30,
            ..Default::default()
        },
        3,
    )
    .unwrap();
    pipeline.set_capture_gate(gate, true);
    pipeline.set_capture_identity("linux_raw_cpu", "checked-test-operation".into());
    let now = Instant::now();
    let mut receiver = ScreenSharePipeline::new(
        Box::new(crate::SyntheticCapturer::new(2, 2).unwrap()),
        VideoEncoderConfig {
            width: 2,
            height: 2,
            target_fps: 30,
            ..Default::default()
        },
        3,
    )
    .unwrap();
    assert!(pipeline.poll_outbound_at(now).unwrap().is_none());
    assert!(pipeline.latest_preview_frame().is_none());
    assert!(pipeline.telemetry().last_error.is_none());
    assert!(ingress
        .submit_rows(
            ticket(&ingress, 1, 1),
            layout(LinuxRawFormat::Rgba),
            &[5; 16]
        )
        .unwrap());
    let packets = pipeline
        .poll_outbound_at(now + Duration::from_secs(1))
        .unwrap()
        .unwrap();
    assert!(packets[0].header.flags.is_key_frame());
    let mut decoded = None;
    for packet in &packets {
        if let Some(frame) = receiver
            .receive_packet_at(packet, now + Duration::from_secs(1))
            .unwrap()
        {
            decoded = Some(frame);
        }
    }
    assert_eq!(decoded.as_ref(), pipeline.latest_preview_frame());
    assert_eq!(pipeline.latest_preview_frame().unwrap().rgba, vec![5; 16]);
    let old = pipeline.last_outbound_capture_stamp().unwrap();
    assert_eq!(ingress.begin_resize(1), Some(2));
    assert!(pipeline.latest_preview_frame().is_none());
    ingress
        .format_ready(2, size(), LinuxRawFormat::Bgrx)
        .unwrap();
    assert!(ingress
        .submit_rows(
            ticket(&ingress, 2, 50_000),
            layout(LinuxRawFormat::Bgrx),
            &[11, 22, 33, 0].repeat(4)
        )
        .unwrap());
    let packets = pipeline
        .poll_outbound_at(now + Duration::from_secs(2))
        .unwrap()
        .unwrap();
    assert!(packets[0].header.flags.is_key_frame());
    let mut decoded = None;
    for packet in &packets {
        if let Some(frame) = receiver
            .receive_packet_at(packet, now + Duration::from_secs(2))
            .unwrap()
        {
            decoded = Some(frame);
        }
    }
    assert_eq!(decoded.as_ref(), pipeline.latest_preview_frame());
    let next = pipeline.last_outbound_capture_stamp().unwrap();
    assert_ne!(old, next);
    assert!(!old.is_current());
    assert_eq!(
        pipeline.latest_preview_frame().unwrap().rgba,
        [33, 22, 11, 255].repeat(4)
    );
    assert!(pipeline.latest_capture_observation().is_none());
    assert_eq!(pipeline.telemetry().capture_backend, "linux_raw_cpu");
}

struct CloseDuringEncode {
    codec: LanVoxScreenCodec,
    gate: CaptureGate,
}
impl crate::VideoEncoder for CloseDuringEncode {
    fn codec(&self) -> crate::VideoCodec {
        crate::VideoCodec::LanVoxScreen
    }
    fn encode(
        &mut self,
        frame: &CapturedFrame,
        force: bool,
    ) -> Result<crate::EncodedVideoFrame, VideoError> {
        let result = crate::VideoEncoder::encode(&mut self.codec, frame, force);
        self.gate.cancel();
        result
    }
}
#[test]
fn real_ingress_closed_during_codec_never_commits_packet_or_preview() {
    let (capturer, ingress, gate) = fixture(LinuxRawFormat::Rgba);
    ingress
        .submit_rows(
            ticket(&ingress, 1, 1),
            layout(LinuxRawFormat::Rgba),
            &[5; 16],
        )
        .unwrap();
    let mut pipeline = ScreenSharePipeline::with_components(
        Box::new(capturer),
        Box::new(CloseDuringEncode {
            codec: LanVoxScreenCodec::new(),
            gate: gate.clone(),
        }),
        Box::new(LanVoxScreenCodec::new()),
        VideoEncoderConfig {
            width: 2,
            height: 2,
            ..Default::default()
        },
        3,
    )
    .unwrap();
    pipeline.set_capture_gate(gate, true);
    pipeline.set_capture_identity("linux_raw_cpu", "checked-test-operation".into());
    assert!(pipeline.poll_outbound().unwrap().is_none());
    assert!(pipeline.latest_preview_frame().is_none());
    assert!(pipeline.last_outbound_frame_info().is_none());
    assert_eq!(pipeline.telemetry().packets_sent, 0);
}

// Authority tests call the same production constructor, reservations, copy path
// and pipeline used above. No parallel model of the ingress state machine.
fn authority_fixture() -> (
    crate::CaptureAuthority,
    LinuxRawFrameCapturer,
    LinuxRawCaptureIngress,
    CaptureGate,
) {
    let (authority, binding) = crate::CaptureAuthority::pair();
    let (capturer, ingress, gate) = prepare_linux_raw_capture_with_authority(
        LinuxRawCaptureOptions {
            max_native: size(),
            max_fps: 30,
        },
        binding,
    )
    .unwrap();
    let slot = ingress.slot_handle();
    gate.install_observer(Arc::new(move |_| slot.clear()))
        .unwrap();
    (authority, capturer, ingress, gate)
}

#[test]
fn authority_prepare_rejects_revoked_binding_and_invalid_options_fail_closed() {
    let (authority, binding) = crate::CaptureAuthority::pair();
    authority.invalidate();
    assert!(matches!(
        prepare_linux_raw_capture_with_authority(
            LinuxRawCaptureOptions {
                max_native: size(),
                max_fps: 30
            },
            binding,
        ),
        Err(VideoError::CaptureTerminated(
            CaptureCloseReason::OwnerFailed
        ))
    ));
    let (authority, binding) = crate::CaptureAuthority::pair();
    assert!(prepare_linux_raw_capture_with_authority(
        LinuxRawCaptureOptions {
            max_native: size(),
            max_fps: 0
        },
        binding,
    )
    .is_err());
    assert!(!authority.is_current());
}

#[test]
fn authority_revocation_prevents_format_reservation_and_resize_recovery() {
    for before_format in [false, true] {
        let (authority, mut capturer, ingress, gate) = authority_fixture();
        if !before_format {
            ingress
                .format_ready(1, size(), LinuxRawFormat::Rgba)
                .unwrap();
        }
        authority.invalidate();
        assert!(ingress
            .format_ready(1, size(), LinuxRawFormat::Rgba)
            .is_err());
        assert!(ingress.reserve_buffer(1).is_none());
        assert!(ingress.begin_resize(1).is_none());
        assert!(ingress
            .format_ready(2, size(), LinuxRawFormat::Rgba)
            .is_err());
        assert!(ingress.reserve_buffer(2).is_none());
        assert_eq!(
            gate.terminal_reason(),
            Some(CaptureCloseReason::OwnerFailed)
        );
        assert!(matches!(
            capturer.poll_capture(),
            Err(VideoError::CaptureTerminated(
                CaptureCloseReason::OwnerFailed
            ))
        ));
    }
}

#[test]
fn authority_revocation_at_actual_pre_and_post_copy_releases_exact_ticket() {
    for during_copy in [false, true] {
        let (authority, mut capturer, ingress, gate) = authority_fixture();
        ingress
            .format_ready(1, size(), LinuxRawFormat::Rgba)
            .unwrap();
        let owned = ticket(&ingress, 1, 1);
        let stamp = owned.stamp.clone();
        let serial = owned.serial;
        assert_eq!(ingress.shared.state.lock().unwrap().inflight, Some(serial));
        if !during_copy {
            authority.invalidate();
        }
        let copies = std::cell::Cell::new(0);
        assert!(!ingress
            .submit_with(owned, layout(LinuxRawFormat::Rgba), &[1; 16], || {
                copies.set(copies.get() + 1);
                assert_eq!(ingress.shared.state.lock().unwrap().inflight, Some(serial));
                authority.invalidate();
            })
            .unwrap());
        assert_eq!(copies.get(), usize::from(during_copy));
        assert!(!stamp.is_current());
        assert!(!gate.is_current(&stamp));
        let state = ingress.shared.state.lock().unwrap();
        assert!(state.inflight.is_none());
        assert!(state.accepted.is_none());
        assert!(state.latest.is_none());
        drop(state);
        assert!(ingress.reserve_buffer(1).is_none());
        assert!(matches!(
            capturer.poll_capture(),
            Err(VideoError::CaptureTerminated(_))
        ));
    }
}

#[test]
fn authority_revokes_held_sample_and_unconsumed_slot_without_async_owner_poll() {
    for consume_before_revocation in [false, true] {
        let (authority, mut capturer, ingress, gate) = authority_fixture();
        ingress
            .format_ready(1, size(), LinuxRawFormat::Rgba)
            .unwrap();
        assert!(ingress
            .submit_rows(
                ticket(&ingress, 1, 1),
                layout(LinuxRawFormat::Rgba),
                &[7; 16]
            )
            .unwrap());
        let sample = consume_before_revocation.then(|| ready(&mut capturer));
        authority.invalidate(); // No gate.cancel, close or observer wake as a rescue.
        if let Some(sample) = sample {
            assert_eq!(sample.frame.rgba, vec![7; 16]);
            let stamp = sample.stamp.as_ref().unwrap();
            assert!(!stamp.is_current());
            assert!(!gate.is_current(stamp));
        }
        assert!(matches!(
            capturer.poll_capture(),
            Err(VideoError::CaptureTerminated(
                CaptureCloseReason::OwnerFailed
            ))
        ));
        assert!(ingress.shared.state.lock().unwrap().latest.is_none());
    }
}

struct RevokeAuthorityDuringEncode {
    codec: LanVoxScreenCodec,
    authority: crate::CaptureAuthority,
}

#[test]
fn authority_revoked_between_resize_and_format_never_installs_useful_epoch() {
    let (authority, _capturer, ingress, gate) = authority_fixture();
    ingress
        .format_ready(1, size(), LinuxRawFormat::Rgba)
        .unwrap();
    let previous = ticket(&ingress, 1, 1);
    let stamp = previous.stamp.clone();
    drop(previous);
    assert_eq!(ingress.begin_resize(1), Some(2));
    authority.invalidate();
    assert!(ingress
        .format_ready(2, size(), LinuxRawFormat::Bgra)
        .is_err());
    assert!(!stamp.is_current());
    assert!(ingress.shared.control.sample_stamp().is_none());
    assert!(ingress.reserve_buffer(2).is_none());
    assert_eq!(
        gate.terminal_reason(),
        Some(CaptureCloseReason::OwnerFailed)
    );
}
impl crate::VideoEncoder for RevokeAuthorityDuringEncode {
    fn codec(&self) -> crate::VideoCodec {
        crate::VideoCodec::LanVoxScreen
    }
    fn encode(
        &mut self,
        frame: &CapturedFrame,
        force: bool,
    ) -> Result<crate::EncodedVideoFrame, VideoError> {
        let result = crate::VideoEncoder::encode(&mut self.codec, frame, force);
        let encoded = result.as_ref().expect("actual codec must produce a frame");
        assert_eq!(encoded.codec, crate::VideoCodec::LanVoxScreen);
        assert!(!encoded.payload.is_empty());
        self.authority.invalidate();
        result
    }
}

#[test]
fn authority_during_real_codec_rejects_pipeline_packet_and_preview_commit() {
    let (authority, capturer, ingress, gate) = authority_fixture();
    ingress
        .format_ready(1, size(), LinuxRawFormat::Rgba)
        .unwrap();
    assert!(ingress
        .submit_rows(
            ticket(&ingress, 1, 1),
            layout(LinuxRawFormat::Rgba),
            &[5; 16]
        )
        .unwrap());
    let mut pipeline = ScreenSharePipeline::with_components(
        Box::new(capturer),
        Box::new(RevokeAuthorityDuringEncode {
            codec: LanVoxScreenCodec::new(),
            authority: authority.clone(),
        }),
        Box::new(LanVoxScreenCodec::new()),
        VideoEncoderConfig {
            width: 2,
            height: 2,
            ..Default::default()
        },
        3,
    )
    .unwrap();
    pipeline.set_capture_gate(gate, true);
    assert!(pipeline.poll_outbound().unwrap().is_none());
    assert!(!authority.is_current());
    assert!(pipeline.latest_preview_frame().is_none());
    assert!(pipeline.last_outbound_frame_info().is_none());
    assert_eq!(pipeline.telemetry().packets_sent, 0);
}

#[test]
fn raw_owner_drop_revokes_original_authority_before_terminal_observer() {
    let (authority, binding) = crate::CaptureAuthority::pair();
    let (capturer, ingress, gate) = prepare_linux_raw_capture_with_authority(
        LinuxRawCaptureOptions {
            max_native: size(),
            max_fps: 30,
        },
        binding,
    )
    .unwrap();
    let observed = authority.clone();
    let events = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = events.clone();
    gate.install_observer(Arc::new(move |event| {
        assert!(!observed.is_current());
        assert!(matches!(
            event,
            CaptureEvent::Closed(CaptureCloseReason::Cancelled)
        ));
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }))
    .unwrap();
    ingress
        .format_ready(1, size(), LinuxRawFormat::Rgba)
        .unwrap();
    let owned = ticket(&ingress, 1, 1);
    let stamp = owned.stamp.clone();
    drop(capturer);
    assert!(!authority.is_current());
    assert!(!stamp.is_current());
    assert_eq!(events.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(!ingress
        .submit_rows(owned, layout(LinuxRawFormat::Rgba), &[1; 16])
        .unwrap());
    assert!(ingress.shared.state.lock().unwrap().inflight.is_none());
}

#[test]
fn checked_cancel_exact_ticket_releases_only_reservation_without_pixels_or_time() {
    let (mut capturer, ingress, gate) = fixture(LinuxRawFormat::Bgrx);
    let owned = ticket(&ingress, 1, 1);
    assert!(ingress.cancel_reserved_buffer(owned).is_ok());
    assert!(gate.terminal_reason().is_none());
    {
        let state = ingress.shared.state.lock().unwrap();
        assert!(state.inflight.is_none());
        assert!(state.accepted.is_none());
        assert!(state.latest.is_none());
    }
    pending(&mut capturer);
    let replacement = ticket(&ingress, 1, 2);
    assert!(ingress
        .submit_rows(replacement, layout(LinuxRawFormat::Bgrx), &[17; 16])
        .unwrap());
    let sample = ready(&mut capturer);
    assert_eq!(sample.frame.timestamp_us, 2);
    assert_eq!(sample.frame.rgba, [17, 17, 17, 255].repeat(4));
}

#[test]
fn checked_cancel_foreign_ticket_returns_same_original_without_releasing_either() {
    let (_first_capture, first, _) = fixture(LinuxRawFormat::Rgbx);
    let (_second_capture, second, _) = fixture(LinuxRawFormat::Rgbx);
    let owned = ticket(&first, 1, 1);
    let serial = owned.serial;
    let other = ticket(&second, 1, 1);
    let returned = second.cancel_reserved_buffer(owned).err().unwrap();
    assert_eq!(returned.serial, serial);
    assert!(Weak::ptr_eq(
        &returned.shared,
        &Arc::downgrade(&first.shared)
    ));
    assert_eq!(first.shared.state.lock().unwrap().inflight, Some(serial));
    assert_eq!(
        second.shared.state.lock().unwrap().inflight,
        Some(other.serial)
    );
    assert!(first.cancel_reserved_buffer(returned).is_ok());
    assert!(second.cancel_reserved_buffer(other).is_ok());
}

#[test]
fn checked_cancel_contended_state_returns_original_for_custody_then_can_retire() {
    let (_capturer, ingress, _) = fixture(LinuxRawFormat::Rgba);
    let owned = ticket(&ingress, 1, 1);
    let serial = owned.serial;
    let held = ingress.shared.state.lock().unwrap();
    let returned = ingress.cancel_reserved_buffer(owned).err().unwrap();
    assert_eq!(returned.serial, serial);
    assert_eq!(held.inflight, Some(serial));
    drop(held);
    assert!(ingress.cancel_reserved_buffer(returned).is_ok());
}

#[test]
fn checked_cancel_revoked_or_resized_ticket_never_reports_success_or_loses_custody() {
    for revoke in [true, false] {
        let (_capturer, ingress, gate) = fixture(LinuxRawFormat::Rgba);
        let owned = ticket(&ingress, 1, 1);
        let serial = owned.serial;
        if revoke {
            gate.cancel();
        } else {
            assert_eq!(ingress.begin_resize(1), Some(2));
        }
        let returned = ingress.cancel_reserved_buffer(owned).err().unwrap();
        assert_eq!(returned.serial, serial);
        assert_eq!(ingress.shared.state.lock().unwrap().inflight, Some(serial));
        assert!(ingress.reserve_buffer(if revoke { 1 } else { 2 }).is_none());
        drop(returned); // actual test teardown, not a successful NoFrame receipt
        assert!(ingress.shared.state.lock().unwrap().inflight.is_none());
    }
}

#[test]
fn checked_cancel_keeps_previous_accepted_sample_and_its_time() {
    let (mut capturer, ingress, _) = fixture(LinuxRawFormat::Rgba);
    let first = ticket(&ingress, 1, 1);
    assert!(ingress
        .submit_rows(first, layout(LinuxRawFormat::Rgba), &[23; 16])
        .unwrap());
    let empty = ticket(&ingress, 1, 40_000);
    assert!(ingress.cancel_reserved_buffer(empty).is_ok());
    let sample = ready(&mut capturer);
    assert_eq!(sample.frame.timestamp_us, 1);
    assert_eq!(sample.frame.rgba, [23; 16]);
    assert_eq!(ingress.shared.state.lock().unwrap().accepted.unwrap().1, 1);
    pending(&mut capturer);
}

#[test]
fn checked_cancel_poison_returns_original_and_does_not_recover_into_success() {
    let (_capturer, ingress, _) = fixture(LinuxRawFormat::Rgba);
    let owned = ticket(&ingress, 1, 1);
    let serial = owned.serial;
    let shared = ingress.shared.clone();
    assert!(std::thread::spawn(move || {
        let _held = shared.state.lock().unwrap();
        panic!("controlled raw-state poison");
    })
    .join()
    .is_err());
    let returned = ingress.cancel_reserved_buffer(owned).err().unwrap();
    assert_eq!(returned.serial, serial);
    assert_eq!(
        ingress
            .shared
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .inflight,
        Some(serial)
    );
    drop(returned); // original fallback Drop policy only during test teardown
}

#[test]
fn checked_cancel_original_atomic_authority_revocation_preserves_pending_ticket() {
    let (authority, _capturer, ingress, _) = authority_fixture();
    ingress
        .format_ready(1, size(), LinuxRawFormat::Rgba)
        .unwrap();
    let owned = ticket(&ingress, 1, 1);
    let serial = owned.serial;
    authority.invalidate();
    let returned = ingress.cancel_reserved_buffer(owned).err().unwrap();
    assert_eq!(returned.serial, serial);
    assert!(!authority.is_current());
    assert_eq!(ingress.shared.state.lock().unwrap().inflight, Some(serial));
    assert!(ingress.reserve_buffer(1).is_none());
    drop(returned); // final custody teardown only; no successful cancellation
    assert!(ingress.shared.state.lock().unwrap().inflight.is_none());
}

#[test]
fn observation_tracks_only_original_ready_format_and_never_grants_a_ticket() {
    let (capturer, ingress, gate) = prepare_linux_raw_capture(LinuxRawCaptureOptions {
        max_native: size(),
        max_fps: 15,
    })
    .unwrap();
    assert_eq!(capturer.format_observation(), None);
    let clear = ingress.slot_handle();
    gate.install_observer(Arc::new(move |_| clear.clear()))
        .unwrap();
    ingress
        .format_ready(1, size(), LinuxRawFormat::Rgbx)
        .unwrap();
    assert_eq!(capturer.format_observation(), Some((1, size())));
    assert!(ingress.shared.state.lock().unwrap().inflight.is_none());
    let next = ingress.begin_resize(1).unwrap();
    assert_eq!(capturer.format_observation(), None);
    ingress
        .format_ready(next, size(), LinuxRawFormat::Bgrx)
        .unwrap();
    assert_eq!(capturer.format_observation(), Some((next, size())));
    gate.cancel();
    assert_eq!(capturer.format_observation(), None);
}

#[test]
fn poisoned_original_format_cannot_be_observed_as_ready() {
    let (capturer, ingress, _) = fixture(LinuxRawFormat::Bgrx);
    let original = ingress.shared.clone();
    assert!(std::thread::spawn(move || {
        let _held = original.state.lock().unwrap();
        panic!("original format poison");
    })
    .join()
    .is_err());
    assert_eq!(capturer.format_observation(), None);
}
