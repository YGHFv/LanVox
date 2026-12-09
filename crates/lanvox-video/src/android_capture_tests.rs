use super::*;
use crate::{CaptureEvent, CaptureSource, CaptureSourceKind};

fn size() -> CaptureSize {
    CaptureSize {
        width: 2,
        height: 2,
    }
}
fn layout() -> AndroidRgbaLayout {
    AndroidRgbaLayout {
        size: size(),
        row_stride: 8,
        pixel_stride: 4,
        offset: 0,
    }
}
fn pending(capturer: &mut AndroidFrameCapturer) {
    assert!(matches!(
        capturer.poll_capture().unwrap(),
        CapturePoll::Pending
    ));
}
fn ready(capturer: &mut AndroidFrameCapturer) -> CaptureSample {
    let CapturePoll::Ready(sample) = capturer.poll_capture().unwrap() else {
        panic!("expected real frame")
    };
    sample
}
fn fixture() -> (AndroidFrameCapturer, AndroidCaptureIngress, CaptureGate) {
    let (capturer, ingress, gate) = prepare_android_capture(AndroidCaptureOptions {
        max_output: CaptureSize {
            width: 1280,
            height: 720,
        },
        max_fps: 30,
    })
    .unwrap();
    let slot = ingress.slot_handle();
    gate.install_observer(Arc::new(move |_| slot.clear()))
        .unwrap();
    ingress.surface_ready(1, size()).unwrap();
    (capturer, ingress, gate)
}

#[test]
fn padded_offset_rgba_keeps_actual_colors_and_alpha_without_last_row_padding() {
    let (mut capturer, ingress, _) = fixture();
    pending(&mut capturer);
    let original = [255, 0, 0, 0, 0, 255, 0, 17, 0, 0, 255, 128, 23, 45, 67, 255];
    let mut bytes = vec![99; 3];
    bytes.extend_from_slice(&original[..8]);
    bytes.extend_from_slice(&[88; 4]);
    bytes.extend_from_slice(&original[8..]);
    let ticket = ingress.reserve_image(1).unwrap();
    let stamp = ticket.stamp.clone();
    assert!(ingress.reserve_image(1).is_none());
    assert!(ingress
        .submit_rgba_rows(
            ticket,
            AndroidRgbaLayout {
                row_stride: 12,
                offset: 3,
                ..layout()
            },
            &bytes,
            1_000_001
        )
        .unwrap());
    let sample = ready(&mut capturer);
    assert_eq!(sample.frame.rgba, original);
    assert_eq!(sample.frame.timestamp_us, 1000);
    assert_eq!(sample.stamp, Some(stamp));
    assert!(sample.timing.is_none());
    pending(&mut capturer);
}

#[test]
fn actual_ingress_rejects_truncation_stride_overflow_and_consumes_bad_ticket() {
    let (_capturer, ingress, _gate) = fixture();
    for bad in [
        AndroidRgbaLayout {
            row_stride: 7,
            ..layout()
        },
        AndroidRgbaLayout {
            pixel_stride: 8,
            ..layout()
        },
        AndroidRgbaLayout {
            offset: usize::MAX,
            ..layout()
        },
        AndroidRgbaLayout {
            row_stride: usize::MAX,
            ..layout()
        },
        AndroidRgbaLayout {
            size: CaptureSize {
                width: 1,
                height: 1,
            },
            ..layout()
        },
    ] {
        let ticket = ingress.reserve_image(1).unwrap();
        assert!(ingress.submit_rgba_rows(ticket, bad, &[0; 16], 1).is_err());
        assert!(ingress.reserve_image(1).is_some()); // ticket Drop released exact serial
    }
    assert!(ingress
        .submit_rgba_rows(ingress.reserve_image(1).unwrap(), layout(), &[0; 15], 1)
        .is_err());
    assert!(ingress
        .submit_rgba_rows(ingress.reserve_image(1).unwrap(), layout(), &[0; 16], 0)
        .is_err());
    assert!(ingress.reserve_image(1).is_some());
}

#[test]
fn waiting_observer_size_bounds_and_strict_portrait_rectangle_are_enforced() {
    let options = AndroidCaptureOptions {
        max_output: CaptureSize {
            width: 1280,
            height: 720,
        },
        max_fps: 15,
    };
    let (mut capturer, ingress, gate) = prepare_android_capture(options).unwrap();
    pending(&mut capturer);
    assert!(ingress.reserve_image(1).is_none());
    assert!(ingress.surface_ready(1, size()).is_err());
    gate.install_observer(Arc::new(|_| {})).unwrap();
    assert!(ingress
        .surface_ready(
            1,
            CaptureSize {
                width: 720,
                height: 1280
            }
        )
        .is_err());
    assert!(ingress.surface_ready(2, size()).is_err());
    ingress
        .surface_ready(
            1,
            CaptureSize {
                width: 405,
                height: 720,
            },
        )
        .unwrap();
    assert!(ingress.surface_ready(1, size()).is_err());
    for invalid in [
        AndroidCaptureOptions {
            max_fps: 0,
            ..options
        },
        AndroidCaptureOptions {
            max_fps: 31,
            ..options
        },
        AndroidCaptureOptions {
            max_output: CaptureSize {
                width: 0,
                height: 1,
            },
            ..options
        },
        AndroidCaptureOptions {
            max_output: CaptureSize {
                width: 1281,
                height: 1,
            },
            ..options
        },
        AndroidCaptureOptions {
            max_output: CaptureSize {
                width: 1280,
                height: 1280,
            },
            ..options
        },
    ] {
        assert!(prepare_android_capture(invalid).is_err());
    }
}

#[test]
fn latest_slot_pacing_monotonicity_and_single_use_ownership() {
    let (mut capturer, ingress, _) = fixture();
    assert!(ingress
        .submit_rgba_rows(
            ingress.reserve_image(1).unwrap(),
            layout(),
            &[1; 16],
            100_000_000
        )
        .unwrap());
    assert!(!ingress
        .submit_rgba_rows(
            ingress.reserve_image(1).unwrap(),
            layout(),
            &[2; 16],
            100_000_001
        )
        .unwrap());
    assert!(ingress
        .submit_rgba_rows(
            ingress.reserve_image(1).unwrap(),
            layout(),
            &[3; 16],
            200_000_000
        )
        .unwrap());
    assert!(ingress
        .submit_rgba_rows(
            ingress.reserve_image(1).unwrap(),
            layout(),
            &[4; 16],
            150_000_000
        )
        .is_err());
    assert_eq!(ready(&mut capturer).frame.rgba, [3; 16]);
    pending(&mut capturer);
    let dropped = ingress.reserve_image(1).unwrap();
    let old_serial = dropped.serial;
    drop(dropped);
    let current = ingress.reserve_image(1).unwrap();
    assert!(current.serial > old_serial);
    assert!(ingress.reserve_image(1).is_none());
    drop(current);
    assert!(ingress.reserve_image(1).is_some());
}

#[test]
fn resize_retires_original_ticket_before_observer_and_never_relabels_old_copy() {
    let (mut capturer, ingress, gate) = prepare_android_capture(AndroidCaptureOptions {
        max_output: size(),
        max_fps: 30,
    })
    .unwrap();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let recorded = observed.clone();
    let callback = Arc::downgrade(&ingress.shared);
    gate.install_observer(Arc::new(move |event| {
        if let CaptureEvent::EpochRetired(stamp) = event {
            let callback = AndroidCaptureIngress {
                shared: callback.upgrade().unwrap(),
            };
            assert!(!stamp.is_current());
            assert!(callback.reserve_image(1).is_none());
            assert!(callback.surface_ready(2, size()).is_err());
            callback.slot_handle().clear(); // reentry, ingress lock is not held
            recorded.lock().unwrap().push(stamp);
        }
    }))
    .unwrap();
    ingress.surface_ready(1, size()).unwrap();
    let ticket = ingress.reserve_image(1).unwrap();
    let old = ticket.stamp.clone();
    assert!(!ingress
        .submit_with(ticket, layout(), &[7; 16], 100_000_000, || {
            assert_eq!(ingress.begin_resize(1), Some(2));
            assert!(!old.is_current());
            ingress.surface_ready(2, size()).unwrap();
            // Old copy owns the reservation until its real Drop, despite new epoch.
            assert!(ingress.reserve_image(2).is_none());
        })
        .unwrap());
    pending(&mut capturer);
    assert_eq!(
        observed.lock().unwrap().as_slice(),
        std::slice::from_ref(&old)
    );
    assert!(ingress.reserve_image(1).is_none());
    let new = ingress.reserve_image(2).unwrap();
    assert_ne!(new.stamp, old);
    assert!(ingress
        .submit_rgba_rows(new, layout(), &[8; 16], 200_000_000)
        .unwrap());
    assert_eq!(ready(&mut capturer).frame.rgba, [8; 16]);
}

#[test]
fn close_or_gate_cancel_after_copy_revokes_original_before_sample_admission() {
    for external_gate in [false, true] {
        let (mut capturer, ingress, gate) = fixture();
        let ticket = ingress.reserve_image(1).unwrap();
        let stamp = ticket.stamp.clone();
        assert!(!ingress
            .submit_with(ticket, layout(), &[1; 16], 100_000_000, || {
                if external_gate {
                    gate.cancel();
                } else {
                    ingress.close(CaptureCloseReason::Cancelled);
                }
                assert!(!stamp.is_current());
            })
            .unwrap());
        assert!(matches!(
            capturer.poll_capture(),
            Err(VideoError::CaptureTerminated(_))
        ));
        assert!(ingress.reserve_image(1).is_none());
        assert!(ingress.begin_resize(1).is_none());
        assert!(ingress.surface_ready(1, size()).is_err());
    }
}

#[test]
fn foreign_ticket_does_not_release_other_binding_or_supply_its_pixels() {
    let (mut old_capturer, old, _) = fixture();
    let (mut new_capturer, new, _) = fixture();
    let old_ticket = old.reserve_image(1).unwrap();
    let new_ticket = new.reserve_image(1).unwrap();
    assert!(!new
        .submit_rgba_rows(old_ticket, layout(), &[4; 16], 100_000_000)
        .unwrap());
    assert!(new.reserve_image(1).is_none());
    assert!(old.reserve_image(1).is_some());
    pending(&mut old_capturer);
    pending(&mut new_capturer);
    assert!(new
        .submit_rgba_rows(new_ticket, layout(), &[5; 16], 200_000_000)
        .unwrap());
    assert_eq!(ready(&mut new_capturer).frame.rgba, [5; 16]);
}

#[test]
fn actual_resize_changes_dimensions_and_retires_already_taken_sample() {
    let (mut capturer, ingress, gate) = fixture();
    assert!(ingress
        .submit_rgba_rows(
            ingress.reserve_image(1).unwrap(),
            layout(),
            &[9; 16],
            100_000_000
        )
        .unwrap());
    let taken = ready(&mut capturer);
    let old_stamp = taken.stamp.unwrap();
    assert_eq!(ingress.begin_resize(1), Some(2));
    assert!(!gate.is_current(&old_stamp));
    pending(&mut capturer);
    let new_size = CaptureSize {
        width: 3,
        height: 1,
    };
    ingress.surface_ready(2, new_size).unwrap();
    let new_layout = AndroidRgbaLayout {
        size: new_size,
        row_stride: 12,
        pixel_stride: 4,
        offset: 0,
    };
    assert!(ingress
        .submit_rgba_rows(
            ingress.reserve_image(2).unwrap(),
            new_layout,
            &[8; 12],
            200_000_000
        )
        .unwrap());
    let current = ready(&mut capturer);
    assert_eq!(current.stamp.unwrap().native_size(), new_size);
    assert_eq!((current.frame.width, current.frame.height), (3, 1));
    assert_eq!(current.frame.rgba, [8; 12]);
}

#[test]
fn identity_counters_fail_closed_and_stale_drop_cannot_clear_new_serial() {
    let (_capturer, ingress, gate) = fixture();
    let ticket = ingress.reserve_image(1).unwrap();
    // Synthetic stale completion exercises the exact-serial release policy.
    ingress.shared.state.lock().unwrap().inflight = Some(ticket.serial + 1);
    drop(ticket);
    assert_eq!(ingress.shared.state.lock().unwrap().inflight, Some(2));
    {
        let mut state = ingress.shared.state.lock().unwrap();
        state.inflight = None;
        state.serial = u64::MAX;
    }
    assert!(ingress.reserve_image(1).is_none());
    assert_eq!(
        gate.terminal_reason(),
        Some(CaptureCloseReason::EpochExhausted)
    );
    let (_next_capturer, next, next_gate) = fixture();
    next.shared.state.lock().unwrap().generation = u64::MAX;
    assert!(next.begin_resize(u64::MAX).is_none());
    assert_eq!(
        next_gate.terminal_reason(),
        Some(CaptureCloseReason::EpochExhausted)
    );
}

#[test]
fn capturer_drop_permanently_closes_original_source_and_descriptor_is_not_a_grant() {
    let (capturer, ingress, _) = fixture();
    let ticket = ingress.reserve_image(1).unwrap();
    let stamp = ticket.stamp.clone();
    let descriptor = crate::CaptureSourceDescriptor {
        id: "android-projection:opaque-operation".into(),
        kind: CaptureSourceKind::AndroidProjection,
        title: "Android screen".into(),
        width: 2,
        height: 2,
        is_primary: false,
        source: CaptureSource::AndroidProjection {
            operation_id: "opaque-operation".into(),
        },
    };
    assert_eq!(descriptor.kind, CaptureSourceKind::AndroidProjection);
    drop(capturer);
    assert!(!stamp.is_current());
    assert!(!ingress
        .submit_rgba_rows(ticket, layout(), &[1; 16], 1)
        .unwrap());
    assert!(ingress.reserve_image(1).is_none());
}
