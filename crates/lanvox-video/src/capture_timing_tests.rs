use super::*;
use std::time::Duration;

#[test]
fn qpc_conversion_floors_fractional_ticks_at_non_ten_megahertz() {
    // Three ticks per second makes the fractional remainder observable.
    assert_eq!(raw_qpc_to_100ns(1, 3), Some(3_333_333));
    assert_eq!(raw_qpc_to_100ns(2, 3), Some(6_666_666));
    assert_eq!(raw_qpc_to_100ns(3, 3), Some(10_000_000));
    assert_eq!(raw_qpc_to_100ns(4, 3), Some(13_333_333));
    // A 24 MHz counter retains floor semantics even below one 100ns tick.
    assert_eq!(raw_qpc_to_100ns(1, 24_000_000), Some(0));
    assert_eq!(raw_qpc_to_100ns(2, 24_000_000), Some(0));
    assert_eq!(raw_qpc_to_100ns(3, 24_000_000), Some(1));
    assert_eq!(raw_qpc_to_100ns(24_000_000, 24_000_000), Some(10_000_000));
    assert_eq!(raw_qpc_to_100ns(123_456_789, 10_000_000), Some(123_456_789));
}

#[test]
fn invalid_and_unrepresentable_qpc_observations_remain_unavailable() {
    assert_eq!(raw_qpc_to_100ns(0, 1), Some(0));
    assert_eq!(raw_qpc_to_100ns(-1, 10_000_000), None);
    assert_eq!(raw_qpc_to_100ns(i64::MIN, 10_000_000), None);
    assert_eq!(raw_qpc_to_100ns(123, 0), None);
    assert_eq!(raw_qpc_to_100ns(123, -1), None);
    assert_eq!(raw_qpc_to_100ns(i64::MAX, 1), None);
    // The intermediate product overflows u64, while the final result fits.
    assert_eq!(
        raw_qpc_to_100ns(i64::MAX, 10_000_000),
        Some(i64::MAX as u64)
    );
    assert_eq!(raw_qpc_to_100ns(i64::MAX, i64::MAX), Some(10_000_000));
    let mut tracker = CaptureTimingTracker::default();
    let observed = tracker.observe(
        CaptureTimeOrigin::WgcCompositor,
        raw_qpc_to_100ns(-1, 10_000_000),
        raw_qpc_to_100ns(123, 0),
        raw_qpc_to_100ns(i64::MAX, 1),
    );
    assert_eq!(observed.quality, CaptureTimeQuality::Unavailable);
    assert_eq!(observed.source_qpc_100ns, None);
    assert_eq!(observed.acquired_qpc_100ns, None);
    assert_eq!(observed.ready_qpc_100ns, None);
    assert_eq!(observed.readback_duration(), None);
    assert_eq!(observed.source_age(), None);
}

#[test]
fn durations_preserve_submicrosecond_precision_and_do_not_multiply_overflow() {
    assert_eq!(duration_100ns(8, 8), Some(Duration::ZERO));
    assert_eq!(duration_100ns(8, 9), Some(Duration::from_nanos(100)));
    assert_eq!(duration_100ns(8, 10_000_009), Some(Duration::new(1, 100)));
    assert_eq!(duration_100ns(9, 8), None);
    assert_eq!(
        duration_100ns(0, u64::MAX),
        Some(Duration::new(1_844_674_407_370, 955_161_500)),
    );
    assert_eq!(
        duration_100ns(u64::MAX - 1, u64::MAX),
        Some(Duration::from_nanos(100))
    );
}

#[test]
fn native_readback_and_source_age_measure_separate_intervals() {
    let mut tracker = CaptureTimingTracker::default();
    let timing = tracker.observe(
        CaptureTimeOrigin::WgcCompositor,
        Some(10_000),
        Some(30_000),
        Some(60_000),
    );
    assert_eq!(timing.quality, CaptureTimeQuality::Native);
    assert_eq!(timing.source_age(), Some(Duration::from_millis(2)));
    assert_eq!(timing.readback_duration(), Some(Duration::from_millis(3)));
    assert_eq!(timing.source_qpc_100ns, Some(10_000));
    assert_eq!(timing.acquired_qpc_100ns, Some(30_000));
    assert_eq!(timing.ready_qpc_100ns, Some(60_000));
    let reused = CaptureTiming {
        quality: CaptureTimeQuality::ReusedImage,
        acquired_qpc_100ns: Some(90_000),
        ready_qpc_100ns: Some(100_000),
        ..timing
    };
    assert_eq!(reused.quality, CaptureTimeQuality::ReusedImage);
    assert_eq!(reused.source_age(), Some(Duration::from_millis(8)));
    assert_eq!(reused.readback_duration(), Some(Duration::from_millis(1)));
    // Reuse keeps the original image's source clock, not the new acquire time.
    assert_eq!(reused.source_qpc_100ns, timing.source_qpc_100ns);
}

#[test]
fn source_or_acquisition_regression_is_visible_without_clamping_raw_values() {
    for (source, acquired, ready) in [(99, 210, 220), (101, 199, 220)] {
        let mut tracker = CaptureTimingTracker::default();
        tracker.observe(
            CaptureTimeOrigin::DxgiDesktopUpdate,
            Some(100),
            Some(200),
            Some(205),
        );
        let timing = tracker.observe(
            CaptureTimeOrigin::DxgiDesktopUpdate,
            Some(source),
            Some(acquired),
            Some(ready),
        );
        assert_eq!(timing.quality, CaptureTimeQuality::Regressed);
        assert_eq!(timing.source_qpc_100ns, Some(source));
        assert_eq!(timing.acquired_qpc_100ns, Some(acquired));
        assert_eq!(timing.ready_qpc_100ns, Some(ready));
        assert_eq!(timing.source_age(), None);
        assert_eq!(timing.readback_duration(), None);
    }
}

#[test]
fn impossible_intrasample_order_is_unknown_and_equal_instants_are_valid() {
    for (source, acquired, ready) in [(30, 20, 40), (10, 30, 20)] {
        let timing = CaptureTimingTracker::default().observe(
            CaptureTimeOrigin::WgcCompositor,
            Some(source),
            Some(acquired),
            Some(ready),
        );
        assert_eq!(timing.quality, CaptureTimeQuality::Regressed);
        assert_eq!(timing.source_age(), None);
        assert_eq!(timing.readback_duration(), None);
    }
    let mut tracker = CaptureTimingTracker::default();
    for _ in 0..2 {
        let equal = tracker.observe(
            CaptureTimeOrigin::WgcCompositor,
            Some(10),
            Some(10),
            Some(10),
        );
        assert_eq!(equal.quality, CaptureTimeQuality::Native);
        assert_eq!(equal.source_age(), Some(Duration::ZERO));
        assert_eq!(equal.readback_duration(), Some(Duration::ZERO));
    }
}

#[test]
fn explicit_reset_and_backend_origin_change_start_fresh_comparison_windows() {
    let mut tracker = CaptureTimingTracker::default();
    tracker.observe(
        CaptureTimeOrigin::WgcCompositor,
        Some(1_000),
        Some(2_000),
        Some(3_000),
    );
    tracker.reset();
    let fresh = tracker.observe(CaptureTimeOrigin::WgcCompositor, Some(1), Some(2), Some(3));
    assert_eq!(fresh.quality, CaptureTimeQuality::Native);
    tracker.observe(
        CaptureTimeOrigin::WgcCompositor,
        Some(1_000),
        Some(2_000),
        Some(3_000),
    );
    let other_backend = tracker.observe(
        CaptureTimeOrigin::DxgiDesktopUpdate,
        Some(4),
        Some(5),
        Some(6),
    );
    assert_eq!(other_backend.quality, CaptureTimeQuality::Native);
    assert_eq!(other_backend.origin, CaptureTimeOrigin::DxgiDesktopUpdate);
    let original_backend =
        tracker.observe(CaptureTimeOrigin::WgcCompositor, Some(1), Some(2), Some(3));
    assert_eq!(original_backend.quality, CaptureTimeQuality::Native);
}

#[test]
fn missing_fields_never_become_zero_duration_or_native_quality() {
    for (source, acquired, ready) in [
        (None, Some(20), Some(30)),
        (Some(10), None, Some(30)),
        (Some(10), Some(20), None),
        (None, None, None),
    ] {
        let observed = CaptureTimingTracker::default().observe(
            CaptureTimeOrigin::DxgiDesktopUpdate,
            source,
            acquired,
            ready,
        );
        assert_eq!(observed.quality, CaptureTimeQuality::Unavailable);
        assert_eq!(observed.source_qpc_100ns, source);
        assert_eq!(observed.acquired_qpc_100ns, acquired);
        assert_eq!(observed.ready_qpc_100ns, ready);
        assert_eq!(observed.source_age(), None);
        assert_eq!(observed.readback_duration(), None);
    }
}

#[test]
fn missing_observations_preserve_regression_anchors_until_reset() {
    for (source, acquired, ready) in [(99, 210, 220), (101, 199, 220)] {
        let mut tracker = CaptureTimingTracker::default();
        tracker.observe(
            CaptureTimeOrigin::WgcCompositor,
            Some(100),
            Some(200),
            Some(205),
        );
        let gap = tracker.observe(CaptureTimeOrigin::WgcCompositor, None, None, None);
        assert_eq!(gap.quality, CaptureTimeQuality::Unavailable);
        let resumed = tracker.observe(
            CaptureTimeOrigin::WgcCompositor,
            Some(source),
            Some(acquired),
            Some(ready),
        );
        assert_eq!(resumed.quality, CaptureTimeQuality::Regressed);
        // The low but real raw value becomes the new baseline; regression is
        // reported, never hidden by replacing raw values with a running max.
        let next = tracker.observe(
            CaptureTimeOrigin::WgcCompositor,
            Some(source + 1),
            Some(acquired + 1),
            Some(ready + 1),
        );
        assert_eq!(next.quality, CaptureTimeQuality::Native);
        tracker.reset();
        assert_eq!(
            tracker
                .observe(CaptureTimeOrigin::WgcCompositor, Some(1), Some(2), Some(3))
                .quality,
            CaptureTimeQuality::Native
        );
    }
}

#[test]
fn gdi_is_acquisition_only_and_does_not_invent_a_source_clock() {
    let timing = CaptureTimingTracker::default().observe(
        CaptureTimeOrigin::GdiAcquisition,
        None,
        Some(1_000),
        Some(21_000),
    );
    assert_eq!(timing.quality, CaptureTimeQuality::AcquisitionOnly);
    assert_eq!(timing.source_qpc_100ns, None);
    assert_eq!(timing.source_age(), None);
    assert_eq!(timing.readback_duration(), Some(Duration::from_millis(2)));
    // Even an injected source field is not sufficient to label GDI native.
    let injected = CaptureTimingTracker::default().observe(
        CaptureTimeOrigin::GdiAcquisition,
        Some(500),
        Some(1_000),
        Some(21_000),
    );
    assert_eq!(injected.quality, CaptureTimeQuality::AcquisitionOnly);
    assert_eq!(injected.source_age(), None);
}

#[cfg(windows)]
#[test]
fn native_qpc_observation_is_optional_and_nondecreasing_when_available() {
    // QPC only: no host, adapter, texture, capture session, or device is opened.
    let first = qpc_now_100ns();
    let second = qpc_now_100ns();
    if let (Some(first), Some(second)) = (first, second) {
        assert!(second >= first);
    }
}
