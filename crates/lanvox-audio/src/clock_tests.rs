use super::*;
use std::sync::{mpsc, Barrier};
use std::thread;

#[path = "render_reference_allocation_tests.rs"]
mod render_reference_allocation_tests;

// The wrapper is test-only and transparently forwards every allocation to
// System. Only this thread's explicit measurement scopes enable counters, so
// concurrently running audio/codec tests do not contaminate a measurement.
mod allocation_probe {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(super) struct Counts {
        pub allocations: u64,
        pub zeroed_allocations: u64,
        pub reallocations: u64,
        pub deallocations: u64,
    }
    thread_local! {
        // Const initialization and no destructor: entering the allocator must
        // not recursively allocate TLS state or access another thread's data.
        static COUNTS: Cell<Option<Counts>> = const { Cell::new(None) };
    }
    enum Operation {
        Allocate,
        Zeroed,
        Reallocate,
        Deallocate,
    }
    fn record(operation: Operation) {
        let _ = COUNTS.try_with(|cell| {
            if let Some(mut counts) = cell.get() {
                let counter = match operation {
                    Operation::Allocate => &mut counts.allocations,
                    Operation::Zeroed => &mut counts.zeroed_allocations,
                    Operation::Reallocate => &mut counts.reallocations,
                    Operation::Deallocate => &mut counts.deallocations,
                };
                *counter = counter.saturating_add(1);
                cell.set(Some(counts));
            }
        });
    }
    struct ThreadCountingAllocator;
    // SAFETY: every pointer/layout operation is forwarded unchanged to System;
    // bookkeeping uses only const-initialized thread-local Cell arithmetic.
    unsafe impl GlobalAlloc for ThreadCountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            record(Operation::Allocate);
            // SAFETY: GlobalAlloc's caller supplies a valid layout.
            unsafe { System.alloc(layout) }
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            record(Operation::Zeroed);
            // SAFETY: same valid layout, with System's zeroing guarantee.
            unsafe { System.alloc_zeroed(layout) }
        }
        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            record(Operation::Reallocate);
            // SAFETY: forward the caller's allocated pointer and layout.
            unsafe { System.realloc(pointer, layout, size) }
        }
        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            record(Operation::Deallocate);
            // SAFETY: forward the original allocation's pointer and layout.
            unsafe { System.dealloc(pointer, layout) }
        }
    }
    #[global_allocator]
    static ALLOCATOR: ThreadCountingAllocator = ThreadCountingAllocator;

    struct Scope;
    impl Drop for Scope {
        fn drop(&mut self) {
            // Also disable measurement if the observed operation unwinds.
            let _ = COUNTS.try_with(|cell| cell.set(None));
        }
    }
    pub(super) fn measure(operation: impl FnOnce()) -> Counts {
        // Initialize and reject nested scopes before enabling measurement.
        COUNTS.with(|cell| assert!(cell.get().is_none()));
        COUNTS.with(|cell| cell.set(Some(Counts::default())));
        let scope = Scope;
        operation();
        let counts = COUNTS.with(|cell| cell.get().unwrap());
        drop(scope);
        counts
    }
}

fn event(at: Instant, callback_ns: i128, device_ns: i128) -> ClockEvent {
    ClockEvent {
        entered: at,
        exited: at + Duration::from_micros(30),
        timestamp: ClockTimestamp::Normalized {
            callback_ns,
            device_ns,
        },
        sample_count: 960,
        channels: 2,
        sample_rate_hz: 48_000,
        active: true,
        deafened: false,
    }
}
fn binding() -> (Arc<BindingClock>, ClockWriter, ClockWriter) {
    BindingClock::with_relation(AudioClockRelation::WasapiReportedEstimate)
}
fn snapshot(binding: &BindingClock, now: Instant) -> AudioDeviceClockSnapshot {
    binding.snapshot_at(|| now, || {}).unwrap()
}

#[test]
fn two_directions_have_distinct_estimates_and_native_frame_units() {
    let (clock, mut input, mut output) = binding();
    let start = Instant::now();
    input.record(event(start, 5_000_000, 2_000_000));
    output.record(event(start, 5_000_000, 9_000_000));
    let next = start + Duration::from_millis(10);
    input.record(event(next, 15_000_000, 12_000_000));
    output.record(event(next, 15_000_000, 19_000_000));
    let actual = snapshot(&clock, next + Duration::from_millis(2));
    assert_eq!(actual.input.observed_callbacks, 2);
    assert_eq!(actual.input.observed_native_frames, 960);
    assert_eq!(actual.input.last_callback_work_ns, Some(30_000));
    assert_eq!(actual.input.last_callback_interval_ns, Some(10_000_000));
    assert_eq!(actual.input.last_observation_age_ns, Some(2_000_000));
    assert_eq!(actual.input.cpal_reported_capture_age_ns, Some(3_000_000));
    assert_eq!(actual.input.cpal_reported_playback_lead_ns, None);
    assert_eq!(
        actual.output.cpal_reported_playback_lead_ns,
        Some(4_000_000)
    );
    assert_eq!(actual.output.cpal_reported_capture_age_ns, None);
    assert!(actual.input.continuity && actual.output.continuity);
    assert_eq!(
        snapshot(&clock, next + Duration::from_millis(3))
            .input
            .observed_callbacks,
        2
    );
}

#[test]
fn inactive_callbacks_do_not_prime_active_progress_or_intervals() {
    let (clock, mut writer, _) = binding();
    let start = Instant::now();
    let mut inactive = event(start, 100, 90);
    inactive.active = false;
    writer.record(inactive);
    let pending = snapshot(&clock, start);
    assert_eq!(pending.input.inactive_callbacks, 1);
    assert_eq!(pending.input.observed_callbacks, 0);
    assert_eq!(pending.input.last_callback_work_ns, None);
    assert_eq!(pending.input.last_observation_age_ns, None);
    writer.record(event(start + Duration::from_secs(9), 200, 190));
    let first = snapshot(&clock, start + Duration::from_secs(10));
    assert_eq!(first.input.observed_callbacks, 1);
    assert_eq!(first.input.last_callback_interval_ns, None);
    assert!(!first.input.continuity);
}

#[test]
fn frame_rate_channels_tail_and_deafen_are_passive_counts() {
    let (clock, mut writer, _) = binding();
    let start = Instant::now();
    let mut observed = event(start, 100, 90);
    observed.sample_count = 883;
    observed.sample_rate_hz = 44_100;
    observed.deafened = true;
    writer.record(observed);
    let actual = snapshot(&clock, start);
    assert_eq!(actual.input.observed_native_frames, 441);
    assert_eq!(actual.input.tail_samples, 1);
    assert_eq!(actual.input.sample_rate_hz, Some(44_100));
    assert_eq!(actual.input.channels, Some(2));
    assert_eq!(actual.input.deafened_callbacks, 1);
    let mut empty = event(start + Duration::from_millis(10), 200, 190);
    empty.sample_count = 0;
    writer.record(empty);
    assert_eq!(snapshot(&clock, start).input.observed_native_frames, 441);
}

#[test]
fn unsupported_backend_never_subtracts_different_timestamp_epochs() {
    let (clock, mut input, mut output) =
        BindingClock::with_relation(AudioClockRelation::UnsupportedBackendDomain);
    let start = Instant::now();
    // Oboe callback elapsed and monotonic device time can differ by days.
    input.record(event(start, 1_000, 9_000_000_000_000));
    output.record(event(start, 1_000, 9_000_000_000_000));
    let actual = snapshot(&clock, start);
    for direction in [actual.input, actual.output] {
        assert_eq!(
            direction.timestamp_relation,
            AudioClockRelation::UnsupportedBackendDomain
        );
        assert_eq!(direction.cpal_reported_capture_age_ns, None);
        assert_eq!(direction.cpal_reported_playback_lead_ns, None);
        assert_eq!(direction.invalid_observations, 0);
    }
}

#[test]
fn negative_and_unrepresentable_relations_do_not_turn_into_normal_latency() {
    let (clock, mut input, mut output) = binding();
    let start = Instant::now();
    input.record(event(start, 10, 20));
    output.record(event(start, 20, 10));
    let negative = snapshot(&clock, start);
    assert_eq!(negative.input.cpal_reported_capture_age_ns, Some(-10));
    assert_eq!(negative.output.cpal_reported_playback_lead_ns, Some(-10));
    assert_eq!(negative.input.invalid_observations, 1);
    assert!(!negative.input.continuity);
    input.record(event(start, i128::MAX, i128::MIN));
    assert_eq!(
        snapshot(&clock, start).input.cpal_reported_capture_age_ns,
        None
    );
    assert_eq!(duration_ns(Duration::MAX), None);
    assert_eq!(duration_ns(Duration::ZERO), Some(0));
    assert_eq!(duration_ns(Duration::from_nanos(u64::MAX)), Some(u64::MAX));
}

#[test]
fn duplicate_and_regressed_raw_fields_remain_visible_then_recover() {
    let (clock, mut input, _) = binding();
    let start = Instant::now();
    input.record(event(start, 100, 90));
    input.record(event(start + Duration::from_millis(1), 100, 90));
    let duplicate = snapshot(&clock, start);
    assert_eq!(duplicate.input.timestamp_duplicates, 2);
    assert!(!duplicate.input.continuity);
    input.record(event(start + Duration::from_millis(2), 80, 70));
    let regressed = snapshot(&clock, start);
    assert_eq!(regressed.input.timestamp_regressions, 2);
    assert!(!regressed.input.continuity);
    input.record(event(start + Duration::from_millis(3), 81, 71));
    assert!(!snapshot(&clock, start).input.continuity);
    input.record(event(start + Duration::from_millis(4), 82, 72));
    let recovered = snapshot(&clock, start);
    assert!(recovered.input.continuity);
    assert_eq!(recovered.input.timestamp_regressions, 2);
}

#[test]
fn queue_overflow_is_visible_before_another_successful_event() {
    let (clock, mut input, _) = binding();
    let start = Instant::now();
    for index in 0..=CLOCK_QUEUE_CAPACITY {
        input.record(event(
            start + Duration::from_millis(index as u64),
            index as i128 + 10,
            index as i128,
        ));
    }
    assert_eq!(clock.input.events.len(), CLOCK_QUEUE_CAPACITY);
    let full = snapshot(&clock, start + Duration::from_secs(1));
    assert_eq!(full.input.observed_callbacks, 128);
    assert_eq!(full.input.dropped_observations, 1);
    assert!(!full.input.continuity);
    assert_eq!(full.input.last_observation_age_ns, Some(873_000_000));
    assert_eq!(clock.input.events.len(), 0);
    input.record(event(start + Duration::from_secs(2), 1_000, 990));
    let resumed = snapshot(&clock, start + Duration::from_secs(2));
    assert_eq!(resumed.input.sequence_gaps, 1);
    assert_eq!(resumed.input.last_callback_interval_ns, None);
    assert!(!resumed.input.continuity);
    input.record(event(start + Duration::from_secs(3), 2_000, 1_990));
    assert!(
        snapshot(&clock, start + Duration::from_secs(3))
            .input
            .continuity
    );
}

#[test]
fn writer_identity_is_fixed_when_a_successor_binding_is_created() {
    let (old, mut old_input, _) = binding();
    let (new, mut new_input, _) = binding();
    assert!(!Arc::ptr_eq(&old, &new));
    let start = Instant::now();
    old_input.record(event(start, 100, 90));
    new_input.record(event(start, 200, 190));
    old_input.record(event(start, 300, 290));
    assert_eq!(snapshot(&old, start).input.observed_callbacks, 2);
    assert_eq!(snapshot(&new, start).input.observed_callbacks, 1);
    old.retire();
    old_input.record(event(start, 400, 390));
    assert!(old.snapshot().is_none());
    new_input.record(event(start, 500, 490));
    assert_eq!(snapshot(&new, start).input.observed_callbacks, 2);
}

#[test]
fn retirement_during_snapshot_drain_prevents_its_projection() {
    let (clock, mut input, _) = binding();
    let start = Instant::now();
    input.record(event(start, 100, 90));
    let drained = Arc::new(Barrier::new(2));
    let resume = Arc::new(Barrier::new(2));
    let snapshot_clock = clock.clone();
    let snapshot_drained = drained.clone();
    let snapshot_resume = resume.clone();
    let worker = thread::spawn(move || {
        snapshot_clock.snapshot_at(
            || start,
            || {
                snapshot_drained.wait();
                snapshot_resume.wait();
            },
        )
    });
    drained.wait();
    clock.retire(); // Does not need the aggregate lock held by the getter.
    resume.wait();
    assert!(worker.join().unwrap().is_none());
}

#[test]
fn retirement_after_getter_reaches_contended_aggregate_lock_prevents_drain() {
    let (clock, mut input, _) = binding();
    let start = Instant::now();
    input.record(event(start, 100, 90));
    let guard = clock.aggregate.lock().unwrap();
    let at_lock = Arc::new(Barrier::new(2));
    let resume = Arc::new(Barrier::new(2));
    let getter_clock = clock.clone();
    let getter_at_lock = at_lock.clone();
    let getter_resume = resume.clone();
    let worker = thread::spawn(move || {
        getter_clock.snapshot_before_lock(
            || start,
            || {
                // This hook runs after the initial retired check, immediately
                // before the real lock. Prove contention rather than assuming
                // the spawned getter has already been scheduled.
                assert!(matches!(
                    getter_clock.aggregate.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                ));
                getter_at_lock.wait();
                getter_resume.wait();
            },
            || panic!("retired binding must be rejected before draining"),
        )
    });
    at_lock.wait();
    clock.retire();
    drop(guard);
    resume.wait();
    assert!(worker.join().unwrap().is_none());
    assert_eq!(clock.input.events.len(), 1);
}

#[test]
fn record_adds_no_allocations_on_success_full_queue_or_retired_binding() {
    use std::alloc::{alloc, alloc_zeroed, dealloc, handle_alloc_error, realloc, Layout};
    use std::hint::black_box;

    // First prove all four hooks count real System-backed operations. Direct
    // allocation APIs plus black_box prevent an optimized-away Box false pass.
    let probe = allocation_probe::measure(|| {
        let small = Layout::from_size_align(8, 8).unwrap();
        let large = Layout::from_size_align(32, 8).unwrap();
        // SAFETY: layouts are valid; each successful allocation is deallocated
        // exactly once using its current layout after realloc.
        unsafe {
            let original = black_box(alloc(small));
            if original.is_null() {
                handle_alloc_error(small);
            }
            let grown = black_box(realloc(original, small, large.size()));
            if grown.is_null() {
                handle_alloc_error(large);
            }
            dealloc(black_box(grown), large);
            let zeroed = black_box(alloc_zeroed(small));
            if zeroed.is_null() {
                handle_alloc_error(small);
            }
            dealloc(black_box(zeroed), small);
        }
    });
    assert_eq!(
        probe,
        allocation_probe::Counts {
            allocations: 1,
            zeroed_allocations: 1,
            reallocations: 1,
            deallocations: 2,
        }
    );

    let (clock, mut input, mut output) = binding();
    let observed = event(Instant::now(), 100, 90);
    let zero = allocation_probe::Counts::default();
    let success = allocation_probe::measure(|| {
        input.record(black_box(observed));
        output.record(black_box(observed));
    });
    assert_eq!(success, zero);
    assert_eq!(clock.input.events.len(), 1);
    assert_eq!(clock.output.events.len(), 1);
    for _ in 1..CLOCK_QUEUE_CAPACITY {
        input.record(observed);
        output.record(observed);
    }
    let full = allocation_probe::measure(|| {
        input.record(black_box(observed));
        output.record(black_box(observed));
    });
    assert_eq!(full, zero);
    assert_eq!(clock.input.dropped.load(Ordering::Acquire), 1);
    assert_eq!(clock.output.dropped.load(Ordering::Acquire), 1);
    assert_eq!(clock.input.events.len(), CLOCK_QUEUE_CAPACITY);
    clock.retire();
    let last_sequence = input.sequence;
    let retired = allocation_probe::measure(|| {
        input.record(black_box(observed));
        output.record(black_box(observed));
    });
    assert_eq!(retired, zero);
    assert_eq!(input.sequence, last_sequence);
    assert_eq!(clock.input.dropped.load(Ordering::Acquire), 1);
    // Writers and binding are dropped outside the measured callback scope.
}

#[test]
fn missing_or_invalid_observation_requires_two_clean_events_to_restore_continuity() {
    for missing in [false, true] {
        let (clock, mut input, _) = binding();
        let start = Instant::now();
        input.record(event(start, 100, 90));
        input.record(event(start + Duration::from_millis(1), 200, 190));
        assert!(snapshot(&clock, start).input.continuity);
        let mut invalid = event(start + Duration::from_millis(2), 300, 290);
        if missing {
            invalid.timestamp = ClockTimestamp::Missing;
        } else {
            invalid.exited = invalid
                .entered
                .checked_sub(Duration::from_millis(1))
                .unwrap();
            assert!(invalid.exited < invalid.entered);
        }
        input.record(invalid);
        let actual = snapshot(&clock, start);
        assert!(!actual.input.continuity);
        assert_eq!(actual.input.invalid_observations, 1);
        input.record(event(start + Duration::from_millis(3), 400, 390));
        assert!(!snapshot(&clock, start).input.continuity);
        input.record(event(start + Duration::from_millis(4), 500, 490));
        let recovered = snapshot(&clock, start);
        assert!(recovered.input.continuity);
        assert_eq!(recovered.input.invalid_observations, 1);
    }
}

#[test]
fn record_does_not_need_the_snapshot_aggregate_lock() {
    let (clock, mut input, _) = binding();
    let guard = clock.aggregate.lock().unwrap();
    let start = Instant::now();
    let (sent, received) = mpsc::sync_channel(1);
    let worker = thread::spawn(move || {
        input.record(event(start, 100, 90));
        sent.send(()).unwrap();
    });
    let result = received.recv_timeout(Duration::from_secs(2));
    drop(guard); // Cleanup even when a future regression blocks the writer.
    worker.join().unwrap();
    assert!(
        result.is_ok(),
        "record depended on a noncallback aggregate lock"
    );
    assert_eq!(snapshot(&clock, start).input.observed_callbacks, 1);
}

#[test]
fn sequence_and_cumulative_counters_saturate_instead_of_reusing_identity() {
    let (clock, mut input, _) = binding();
    let start = Instant::now();
    input.sequence = u64::MAX - 1;
    input.record(event(start, 100, 90));
    input.record(event(start, 200, 190));
    assert_eq!(clock.input.events.len(), 1);
    let exhausted = snapshot(&clock, start);
    assert_eq!(exhausted.input.observed_callbacks, 1);
    assert!(exhausted.input.sequence_exhausted);
    assert!(!exhausted.input.continuity);
    let mut aggregate = clock.aggregate.lock().unwrap();
    aggregate.input.stats.observed_callbacks = u64::MAX;
    aggregate.input.stats.observed_native_frames = u64::MAX;
    aggregate.input.observe(
        QueuedEvent {
            seq: u64::MAX,
            event: event(start, 300, 290),
        },
        Direction::Input,
    );
    assert_eq!(aggregate.input.stats.observed_callbacks, u64::MAX);
    assert_eq!(aggregate.input.stats.observed_native_frames, u64::MAX);
}

#[test]
fn observation_age_uses_the_post_drain_snapshot_time() {
    let (clock, mut input, _) = binding();
    let start = Instant::now();
    input.record(event(start, 100, 90));
    let at_snapshot = start + Duration::from_millis(12);
    let actual = clock.snapshot_at(|| at_snapshot, || {}).unwrap();
    assert_eq!(actual.input.last_observation_age_ns, Some(12_000_000));
}

#[test]
fn freshness_tracks_active_rust_entry_independently_from_raw_clock_continuity() {
    let (clock, mut input, _) = binding();
    let start = Instant::now();
    input.record(event(start, 100, 90));
    // The CPAL values repeat, but a real active callback still entered later.
    input.record(event(start + Duration::from_millis(1), 100, 90));
    let anomalous = snapshot(&clock, start + Duration::from_millis(3));
    assert_eq!(anomalous.input.last_observation_age_ns, Some(2_000_000));
    assert!(!anomalous.input.continuity);
    let mut invalid_work = event(start + Duration::from_millis(2), 200, 190);
    invalid_work.exited = invalid_work
        .entered
        .checked_sub(Duration::from_millis(1))
        .unwrap();
    assert!(invalid_work.exited < invalid_work.entered);
    input.record(invalid_work);
    assert_eq!(
        snapshot(&clock, start + Duration::from_millis(4))
            .input
            .last_observation_age_ns,
        Some(3_000_000)
    );
    let mut inactive = event(start + Duration::from_millis(5), 300, 290);
    inactive.active = false;
    input.record(inactive);
    let inactive = snapshot(&clock, start + Duration::from_millis(6));
    assert_eq!(inactive.input.last_observation_age_ns, None);
    assert!(!inactive.input.continuity);
    input.record(event(start + Duration::from_millis(7), 400, 390));
    let resumed = snapshot(&clock, start + Duration::from_millis(8));
    assert_eq!(resumed.input.last_observation_age_ns, Some(1_000_000));
    assert!(!resumed.input.continuity);
}

#[test]
fn malformed_measurements_never_panic_or_divide_by_zero() {
    let (clock, mut input, _) = binding();
    let start = Instant::now();
    let mut bad = event(start, 100, 90);
    bad.channels = 0;
    bad.sample_rate_hz = 0;
    // Windows Instant uses QPC ticks; a 1ns subtraction can round to zero.
    bad.exited = start.checked_sub(Duration::from_millis(1)).unwrap();
    assert!(bad.exited < bad.entered);
    input.record(bad);
    let invalid = snapshot(&clock, start);
    assert_eq!(invalid.input.observed_callbacks, 1);
    assert_eq!(invalid.input.observed_native_frames, 0);
    assert_eq!(invalid.input.sample_rate_hz, None);
    assert_eq!(invalid.input.channels, None);
    assert_eq!(invalid.input.last_callback_work_ns, None);
    assert_eq!(invalid.input.invalid_observations, 1);
    assert_eq!(
        checked_interval(start, start + Duration::from_millis(1)),
        None
    );
}
