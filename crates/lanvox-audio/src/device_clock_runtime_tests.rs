use super::*;
use crate::clock::{ClockEvent, ClockTimestamp, ClockWriter};

fn observation(writer: &mut ClockWriter, active: bool, sample_count: usize, tick: u32) {
    let entered = Instant::now();
    writer.record(ClockEvent {
        entered,
        exited: entered + Duration::from_micros(125),
        timestamp: ClockTimestamp::Normalized {
            callback_ns: i128::from(tick) * 20_000_000,
            device_ns: i128::from(tick) * 20_000_000,
        },
        sample_count,
        channels: 2,
        sample_rate_hz: 44_100,
        active,
        deafened: false,
    });
}

fn no_worker_runtime(host: &LoopbackAudioHarness) -> AudioRuntime {
    AudioRuntime {
        channels: host.channels.clone(),
        stopped: Arc::new(AtomicBool::new(false)),
        worker: None,
        devices: None,
        active_selection: None,
        reference_id: None,
    }
}

#[test]
fn populated_device_clock_survives_failed_prepare_then_rebind_detach_and_stop_are_exact() {
    let host = LoopbackAudioHarness::new(AudioPipelineConfig::default()).unwrap();
    let mut runtime = no_worker_runtime(&host);
    let selection = AudioDeviceSelection::default();
    assert!(runtime.device_clock_snapshot().is_none());

    let old_active = Arc::new(AtomicBool::new(false));
    let (old, mut old_input, mut old_output) =
        DeviceAudioStream::virtual_stream_with_clock(old_active.clone());
    runtime
        .rebind_devices_with(Some(selection.clone()), |_, _| Ok(old))
        .unwrap();
    assert!(old_active.load(Ordering::Acquire));
    observation(&mut old_input, true, 1_764, 1);
    observation(&mut old_output, true, 882, 1);
    let first = runtime.device_clock_snapshot().unwrap();
    assert_eq!(first.input.observed_callbacks, 1);
    assert_eq!(first.input.observed_native_frames, 882);
    assert_eq!(first.output.observed_native_frames, 441);
    assert_eq!(first.input.sample_rate_hz, Some(44_100));
    assert_eq!(first.input.last_callback_work_ns, Some(125_000));

    let pending_active = Arc::new(AtomicBool::new(false));
    let failed = runtime.rebind_devices_with(Some(selection.clone()), |_, _| {
        let (pending, mut pending_input, _) =
            DeviceAudioStream::virtual_stream_with_clock(pending_active.clone());
        observation(&mut pending_input, false, 1_764, 1);
        let staged = pending.clock_snapshot().unwrap();
        assert_eq!(staged.input.inactive_callbacks, 1);
        assert_eq!(staged.input.observed_callbacks, 0);
        assert_eq!(staged.input.last_callback_interval_ns, None);
        assert!(old_active.load(Ordering::Acquire));
        drop(pending);
        observation(&mut pending_input, true, 1_764, 2);
        Err(AudioError::Device("test pending prepare failed".into()))
    });
    assert!(failed.is_err());
    assert!(!pending_active.load(Ordering::Acquire));
    assert!(old_active.load(Ordering::Acquire));
    let preserved = runtime.device_clock_snapshot().unwrap();
    assert_eq!(
        preserved.input.observed_callbacks,
        first.input.observed_callbacks
    );
    assert_eq!(
        preserved.input.observed_native_frames,
        first.input.observed_native_frames
    );
    assert_eq!(preserved.input.inactive_callbacks, 0);
    assert_eq!(
        preserved.output.observed_callbacks,
        first.output.observed_callbacks
    );
    assert_eq!(runtime.active_device_selection(), Some(selection.clone()));
    // The retained old binding still receives actual observations after failure.
    observation(&mut old_input, true, 882, 2);
    assert_eq!(
        runtime
            .device_clock_snapshot()
            .unwrap()
            .input
            .observed_callbacks,
        2
    );

    // Same configuration must still allocate an independent binding.
    let new_active = Arc::new(AtomicBool::new(false));
    let (replacement, mut new_input, mut new_output) =
        DeviceAudioStream::virtual_stream_with_clock(new_active.clone());
    runtime
        .rebind_devices_with(Some(selection.clone()), |_, _| Ok(replacement))
        .unwrap();
    assert!(!old_active.load(Ordering::Acquire));
    assert!(new_active.load(Ordering::Acquire));
    let fresh = runtime.device_clock_snapshot().unwrap();
    assert_eq!(fresh.input.observed_callbacks, 0);
    assert_eq!(fresh.output.observed_callbacks, 0);
    assert_eq!(fresh.input.sample_rate_hz, None);
    assert_eq!(fresh.input.last_callback_work_ns, None);
    observation(&mut old_input, true, 1_764, 3);
    observation(&mut old_output, true, 1_764, 2);
    assert_eq!(runtime.device_clock_snapshot(), Some(fresh));
    observation(&mut new_input, true, 882, 1);
    observation(&mut new_output, true, 1_764, 1);
    let current = runtime.device_clock_snapshot().unwrap();
    assert_eq!(current.input.observed_callbacks, 1);
    assert_eq!(current.input.observed_native_frames, 441);
    assert_eq!(current.output.observed_callbacks, 1);
    assert_eq!(current.output.observed_native_frames, 882);

    runtime.rebind_devices(None).unwrap();
    assert!(!new_active.load(Ordering::Acquire));
    observation(&mut new_input, true, 882, 2);
    assert!(runtime.device_clock_snapshot().is_none());

    let stop_active = Arc::new(AtomicBool::new(false));
    let (last, mut last_input, _) =
        DeviceAudioStream::virtual_stream_with_clock(stop_active.clone());
    runtime
        .rebind_devices_with(Some(selection), |_, _| Ok(last))
        .unwrap();
    observation(&mut last_input, true, 882, 1);
    assert_eq!(
        runtime
            .device_clock_snapshot()
            .unwrap()
            .input
            .observed_callbacks,
        1
    );
    runtime.stop();
    assert!(!stop_active.load(Ordering::Acquire));
    observation(&mut last_input, true, 882, 2);
    assert!(runtime.device_clock_snapshot().is_none());
    assert!(runtime.active_device_selection().is_none());
}
