//! Passive callback observations, scoped to one native input/output binding.
//! No observation is a permission, device presentation receipt, or media clock.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_queue::ArrayQueue;

const CLOCK_QUEUE_CAPACITY: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioClockRelation {
    WasapiReportedEstimate,
    UnsupportedBackendDomain,
}
impl AudioClockRelation {
    fn current_backend() -> Self {
        // device.rs opens CPAL's default WASAPI host on Windows. Oboe 0.15.3
        // callback and device fields have different epochs; other hosts unreviewed.
        if cfg!(windows) {
            Self::WasapiReportedEstimate
        } else {
            Self::UnsupportedBackendDomain
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioCallbackClockSnapshot {
    pub observed_callbacks: u64,
    pub observed_native_frames: u64,
    pub inactive_callbacks: u64,
    pub deafened_callbacks: u64,
    pub sample_rate_hz: Option<u32>,
    pub channels: Option<u16>,
    pub tail_samples: u64,
    pub last_callback_work_ns: Option<u64>,
    pub max_callback_work_ns: Option<u64>,
    pub last_callback_interval_ns: Option<u64>,
    pub max_callback_interval_ns: Option<u64>,
    pub dropped_observations: u64,
    pub sequence_gaps: u64,
    pub timestamp_duplicates: u64,
    pub timestamp_regressions: u64,
    pub invalid_observations: u64,
    pub continuity: bool,
    pub sequence_exhausted: bool,
    /// Age of the latest active event with a valid, nonregressed Rust entry.
    /// Ring loss resets continuity, not freshness; inactive clears freshness.
    /// CPAL raw timestamp anomalies do not make the Rust entry disappear.
    pub last_observation_age_ns: Option<u64>,
    pub timestamp_relation: AudioClockRelation,
    pub cpal_reported_capture_age_ns: Option<i64>,
    pub cpal_reported_playback_lead_ns: Option<i64>,
}
impl AudioCallbackClockSnapshot {
    fn empty(relation: AudioClockRelation) -> Self {
        Self {
            observed_callbacks: 0,
            observed_native_frames: 0,
            inactive_callbacks: 0,
            deafened_callbacks: 0,
            sample_rate_hz: None,
            channels: None,
            tail_samples: 0,
            last_callback_work_ns: None,
            max_callback_work_ns: None,
            last_callback_interval_ns: None,
            max_callback_interval_ns: None,
            dropped_observations: 0,
            sequence_gaps: 0,
            timestamp_duplicates: 0,
            timestamp_regressions: 0,
            invalid_observations: 0,
            continuity: false,
            sequence_exhausted: false,
            last_observation_age_ns: None,
            timestamp_relation: relation,
            cpal_reported_capture_age_ns: None,
            cpal_reported_playback_lead_ns: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDeviceClockSnapshot {
    pub input: AudioCallbackClockSnapshot,
    pub output: AudioCallbackClockSnapshot,
}

#[derive(Clone, Copy)]
pub(crate) enum ClockTimestamp {
    Input(cpal::InputStreamTimestamp),
    Output(cpal::OutputStreamTimestamp),
    // Pure arithmetic tests never construct CPAL's private callback info or
    // StreamInstant representation. This variant cannot exist in production.
    #[cfg(test)]
    Normalized {
        callback_ns: i128,
        device_ns: i128,
    },
    #[cfg(test)]
    Missing,
}
#[derive(Clone, Copy)]
pub(crate) struct ClockEvent {
    pub(crate) entered: Instant,
    pub(crate) exited: Instant,
    pub(crate) timestamp: ClockTimestamp,
    pub(crate) sample_count: usize,
    pub(crate) channels: u16,
    pub(crate) sample_rate_hz: u32,
    pub(crate) active: bool,
    pub(crate) deafened: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Input,
    Output,
}
#[derive(Clone, Copy)]
struct QueuedEvent {
    seq: u64,
    event: ClockEvent,
}
struct DirectionQueue {
    events: ArrayQueue<QueuedEvent>,
    dropped: AtomicU64,
    exhausted: AtomicBool,
}
impl DirectionQueue {
    fn new() -> Self {
        Self {
            events: ArrayQueue::new(CLOCK_QUEUE_CAPACITY),
            dropped: AtomicU64::new(0),
            exhausted: AtomicBool::new(false),
        }
    }
}

pub(crate) struct BindingClock {
    retired: AtomicBool,
    input: DirectionQueue,
    output: DirectionQueue,
    aggregate: Mutex<Aggregate>,
}
// Deliberately not Clone. Only new() can issue each direction's sole writer.
pub(crate) struct ClockWriter {
    binding: Arc<BindingClock>,
    direction: Direction,
    sequence: u64,
    dropped: u64,
}
impl ClockWriter {
    /// Caller supplies stack-only timestamps and counts. No lock, allocation,
    /// formatting, callback, or application retry occurs on this path.
    pub(crate) fn record(&mut self, event: ClockEvent) {
        if self.binding.retired.load(Ordering::Acquire) {
            return;
        }
        let queue = self.binding.queue(self.direction);
        let Some(next) = self.sequence.checked_add(1) else {
            queue.exhausted.store(true, Ordering::Release);
            return;
        };
        self.sequence = next;
        if next == u64::MAX {
            queue.exhausted.store(true, Ordering::Release);
        }
        if queue.events.push(QueuedEvent { seq: next, event }).is_err() {
            self.dropped = self.dropped.saturating_add(1);
            queue.dropped.store(self.dropped, Ordering::Release);
        }
    }
}
impl BindingClock {
    pub(crate) fn new() -> (Arc<Self>, ClockWriter, ClockWriter) {
        Self::with_relation(AudioClockRelation::current_backend())
    }
    fn with_relation(relation: AudioClockRelation) -> (Arc<Self>, ClockWriter, ClockWriter) {
        let binding = Arc::new(Self {
            retired: AtomicBool::new(false),
            input: DirectionQueue::new(),
            output: DirectionQueue::new(),
            aggregate: Mutex::new(Aggregate {
                input: DirectionAggregate::new(relation),
                output: DirectionAggregate::new(relation),
            }),
        });
        let input = ClockWriter {
            binding: binding.clone(),
            direction: Direction::Input,
            sequence: 0,
            dropped: 0,
        };
        let output = ClockWriter {
            binding: binding.clone(),
            direction: Direction::Output,
            sequence: 0,
            dropped: 0,
        };
        (binding, input, output)
    }
    fn queue(&self, direction: Direction) -> &DirectionQueue {
        match direction {
            Direction::Input => &self.input,
            Direction::Output => &self.output,
        }
    }
    pub(crate) fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }
    /// Noncallback consumer. A snapshot is current at its final retired load;
    /// callers needing ordering against rebind hold their existing runtime lock.
    pub(crate) fn snapshot(&self) -> Option<AudioDeviceClockSnapshot> {
        self.snapshot_with(|| {})
    }
    fn snapshot_with(&self, after_drain: impl FnOnce()) -> Option<AudioDeviceClockSnapshot> {
        self.snapshot_at(Instant::now, after_drain)
    }
    fn snapshot_at(
        &self,
        now: impl FnOnce() -> Instant,
        after_drain: impl FnOnce(),
    ) -> Option<AudioDeviceClockSnapshot> {
        self.snapshot_before_lock(now, || {}, after_drain)
    }
    fn snapshot_before_lock(
        &self,
        now: impl FnOnce() -> Instant,
        before_lock: impl FnOnce(),
        after_drain: impl FnOnce(),
    ) -> Option<AudioDeviceClockSnapshot> {
        if self.retired.load(Ordering::Acquire) {
            return None;
        }
        before_lock();
        // A poisoned measurement must not affect audio or invoke panic recovery
        // on the data callback. No partially updated aggregate is projected.
        let mut aggregate = self.aggregate.lock().ok()?;
        if self.retired.load(Ordering::Acquire) {
            return None;
        }
        aggregate.input.drain(&self.input, Direction::Input);
        aggregate.output.drain(&self.output, Direction::Output);
        after_drain();
        let now = now();
        let snapshot = AudioDeviceClockSnapshot {
            input: aggregate.input.snapshot(now),
            output: aggregate.output.snapshot(now),
        };
        if self.retired.load(Ordering::Acquire) {
            None
        } else {
            Some(snapshot)
        }
    }
}
struct Aggregate {
    input: DirectionAggregate,
    output: DirectionAggregate,
}
#[derive(Clone, Copy)]
enum ClockValue {
    Cpal(cpal::StreamInstant),
    #[cfg(test)]
    Normalized(i128),
}
impl ClockValue {
    fn delta(self, earlier: Self) -> Option<i128> {
        match (self, earlier) {
            (Self::Cpal(now), Self::Cpal(old)) => {
                if now >= old {
                    now.duration_since(&old).map(|d| d.as_nanos() as i128)
                } else {
                    old.duration_since(&now).map(|d| -(d.as_nanos() as i128))
                }
            }
            #[cfg(test)]
            (Self::Normalized(now), Self::Normalized(old)) => now.checked_sub(old),
            #[cfg(test)]
            _ => None,
        }
    }
}
fn duration_ns(duration: Duration) -> Option<u64> {
    u64::try_from(duration.as_nanos()).ok()
}
fn checked_interval(now: Instant, earlier: Instant) -> Option<u64> {
    duration_ns(now.checked_duration_since(earlier)?)
}
fn signed_relation(later: ClockValue, earlier: ClockValue) -> Option<i64> {
    i64::try_from(later.delta(earlier)?).ok()
}
fn maximum(old: Option<u64>, next: Option<u64>) -> Option<u64> {
    match (old, next) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}
struct DirectionAggregate {
    stats: AudioCallbackClockSnapshot,
    last_seq: Option<u64>,
    last_entry: Option<Instant>,
    last_observed_entry: Option<Instant>,
    last_callback: Option<ClockValue>,
    last_device: Option<ClockValue>,
    previous_valid: bool,
}
impl DirectionAggregate {
    fn new(relation: AudioClockRelation) -> Self {
        Self {
            stats: AudioCallbackClockSnapshot::empty(relation),
            last_seq: None,
            last_entry: None,
            last_observed_entry: None,
            last_callback: None,
            last_device: None,
            previous_valid: false,
        }
    }
    fn clear_window(&mut self) {
        self.last_entry = None;
        self.last_callback = None;
        self.last_device = None;
        self.stats.continuity = false;
        self.stats.last_callback_interval_ns = None;
        self.previous_valid = false;
    }
    fn drain(&mut self, queue: &DirectionQueue, direction: Direction) {
        for _ in 0..CLOCK_QUEUE_CAPACITY {
            let Some(event) = queue.events.pop() else {
                break;
            };
            self.observe(event, direction);
        }
        let dropped = queue.dropped.load(Ordering::Acquire);
        if dropped != self.stats.dropped_observations {
            self.clear_window();
        }
        self.stats.dropped_observations = dropped;
        self.stats.sequence_exhausted = queue.exhausted.load(Ordering::Acquire);
        if self.stats.sequence_exhausted {
            self.stats.continuity = false;
        }
    }
    fn observe(&mut self, queued: QueuedEvent, direction: Direction) {
        let ClockEvent {
            entered,
            exited,
            timestamp,
            sample_count,
            channels,
            sample_rate_hz,
            active,
            deafened,
        } = queued.event;
        let consecutive = self.last_seq.and_then(|v| v.checked_add(1)) == Some(queued.seq);
        if self.last_seq.is_some() && !consecutive {
            self.stats.sequence_gaps = self.stats.sequence_gaps.saturating_add(1);
            self.clear_window();
        }
        self.last_seq = Some(queued.seq);
        if !active {
            self.stats.inactive_callbacks = self.stats.inactive_callbacks.saturating_add(1);
            self.clear_window();
            // A previously active event no longer describes this direction's
            // current activity. Loss alone does not have this meaning.
            self.last_observed_entry = None;
            return;
        }
        self.stats.observed_callbacks = self.stats.observed_callbacks.saturating_add(1);
        self.stats.deafened_callbacks =
            self.stats
                .deafened_callbacks
                .saturating_add(if deafened { 1 } else { 0 });
        self.stats.cpal_reported_capture_age_ns = None;
        self.stats.cpal_reported_playback_lead_ns = None;
        self.stats.last_callback_work_ns = checked_interval(exited, entered);
        if self.stats.last_callback_work_ns.is_some()
            && self.last_observed_entry.is_none_or(|old| entered >= old)
        {
            self.last_observed_entry = Some(entered);
        }
        self.stats.max_callback_work_ns = maximum(
            self.stats.max_callback_work_ns,
            self.stats.last_callback_work_ns,
        );
        let mut valid =
            self.stats.last_callback_work_ns.is_some() && channels != 0 && sample_rate_hz != 0;
        if channels != 0 {
            self.stats.observed_native_frames = self
                .stats
                .observed_native_frames
                .saturating_add((sample_count / usize::from(channels)) as u64);
            self.stats.tail_samples = self
                .stats
                .tail_samples
                .saturating_add((sample_count % usize::from(channels)) as u64);
        }
        self.stats.sample_rate_hz = (sample_rate_hz != 0).then_some(sample_rate_hz);
        self.stats.channels = (channels != 0).then_some(channels);
        let pair = match (direction, timestamp) {
            (Direction::Input, ClockTimestamp::Input(t)) => {
                Some((ClockValue::Cpal(t.callback), ClockValue::Cpal(t.capture)))
            }
            (Direction::Output, ClockTimestamp::Output(t)) => {
                Some((ClockValue::Cpal(t.callback), ClockValue::Cpal(t.playback)))
            }
            #[cfg(test)]
            (
                _,
                ClockTimestamp::Normalized {
                    callback_ns,
                    device_ns,
                },
            ) => Some((
                ClockValue::Normalized(callback_ns),
                ClockValue::Normalized(device_ns),
            )),
            _ => None,
        };
        self.stats.last_callback_interval_ns = self
            .last_entry
            .and_then(|old| checked_interval(entered, old));
        if self.last_entry.is_some() && self.stats.last_callback_interval_ns.is_none() {
            valid = false;
        }
        self.stats.max_callback_interval_ns = maximum(
            self.stats.max_callback_interval_ns,
            self.stats.last_callback_interval_ns,
        );
        if let Some((callback, device)) = pair {
            for (value, previous) in [(callback, self.last_callback), (device, self.last_device)] {
                if let Some(previous) = previous {
                    match value.delta(previous) {
                        Some(0) => {
                            self.stats.timestamp_duplicates =
                                self.stats.timestamp_duplicates.saturating_add(1);
                            valid = false;
                        }
                        Some(delta) if delta < 0 => {
                            self.stats.timestamp_regressions =
                                self.stats.timestamp_regressions.saturating_add(1);
                            valid = false;
                        }
                        None => valid = false,
                        _ => {}
                    }
                }
            }
            if self.stats.timestamp_relation == AudioClockRelation::WasapiReportedEstimate {
                let relation = match direction {
                    Direction::Input => signed_relation(callback, device),
                    Direction::Output => signed_relation(device, callback),
                };
                if relation.is_none_or(|ns| ns < 0) {
                    valid = false;
                }
                match direction {
                    Direction::Input => self.stats.cpal_reported_capture_age_ns = relation,
                    Direction::Output => self.stats.cpal_reported_playback_lead_ns = relation,
                }
            }
            self.last_callback = Some(callback);
            self.last_device = Some(device);
        } else {
            valid = false;
            self.last_callback = None;
            self.last_device = None;
        }
        if !valid {
            self.stats.invalid_observations = self.stats.invalid_observations.saturating_add(1);
        }
        self.stats.continuity =
            valid && self.previous_valid && consecutive && self.last_entry.is_some();
        self.previous_valid = valid;
        self.last_entry = Some(entered);
    }
    fn snapshot(&self, now: Instant) -> AudioCallbackClockSnapshot {
        let mut stats = self.stats.clone();
        stats.last_observation_age_ns = self
            .last_observed_entry
            .and_then(|entry| checked_interval(now, entry));
        stats
    }
}

#[cfg(test)]
#[path = "clock_tests.rs"]
mod tests;
