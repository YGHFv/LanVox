//! Process-local transmit authority. Readers never lock; only the controller
//! writes epochs/deadlines. Epoch zero is closed and is never a valid stamp.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const HOLD_TTL: Duration = Duration::from_millis(100);

struct Shared {
    origin: Instant,
    epoch: AtomicU64,
    deadline: AtomicU64,
    retired: AtomicBool,
}

#[derive(Clone)]
pub struct AudioTransmitGate(Arc<Shared>);

pub struct AudioTransmitController {
    gate: AudioTransmitGate,
    next_epoch: u64,
}

#[derive(Clone)]
pub struct AudioTransmitStamp {
    shared: Arc<Shared>,
    epoch: u64,
}

impl AudioTransmitStamp {
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared) && self.epoch == other.epoch
    }
}

impl AudioTransmitGate {
    pub fn new_closed(now: Instant) -> (Self, AudioTransmitController) {
        let gate = Self(Arc::new(Shared {
            origin: now,
            epoch: AtomicU64::new(0),
            deadline: AtomicU64::new(0),
            retired: AtomicBool::new(false),
        }));
        let controller = AudioTransmitController {
            gate: gate.clone(),
            next_epoch: 0,
        };
        (gate, controller)
    }

    fn ticks(&self, now: Instant) -> Option<u64> {
        u64::try_from(now.checked_duration_since(self.0.origin)?.as_nanos()).ok()
    }

    pub fn capture_stamp_at(&self, now: Instant) -> Option<AudioTransmitStamp> {
        let epoch = self.0.epoch.load(Ordering::SeqCst);
        if epoch == 0 || self.0.retired.load(Ordering::SeqCst) {
            return None;
        }
        let deadline = self.0.deadline.load(Ordering::SeqCst);
        let ticks = self.ticks(now)?;
        if ticks >= deadline {
            // Expiry is terminal for this hold. A delayed heartbeat can never
            // resurrect an epoch already observed expired by an audio reader.
            let _ = self
                .0
                .epoch
                .compare_exchange(epoch, 0, Ordering::SeqCst, Ordering::SeqCst);
            return None;
        }
        (self.0.epoch.load(Ordering::SeqCst) == epoch && !self.0.retired.load(Ordering::SeqCst))
            .then(|| AudioTransmitStamp {
                shared: self.0.clone(),
                epoch,
            })
    }

    pub fn permits_at(&self, stamp: &AudioTransmitStamp, now: Instant) -> bool {
        Arc::ptr_eq(&self.0, &stamp.shared)
            && self
                .capture_stamp_at(now)
                .is_some_and(|current| current.same(stamp))
    }
}

impl AudioTransmitController {
    fn begin_until(&mut self, deadline: u64) -> Option<AudioTransmitStamp> {
        self.close();
        if self.gate.0.retired.load(Ordering::SeqCst) {
            return None;
        }
        self.next_epoch = match self.next_epoch.checked_add(1) {
            Some(epoch) => epoch,
            None => {
                self.retire();
                return None;
            }
        };
        // SeqCst provides one order across all three publication operations.
        // Readers check epoch twice, so an old epoch cannot use a new deadline.
        self.gate.0.deadline.store(deadline, Ordering::SeqCst);
        self.gate.0.epoch.store(self.next_epoch, Ordering::SeqCst);
        Some(AudioTransmitStamp {
            shared: self.gate.0.clone(),
            epoch: self.next_epoch,
        })
    }

    pub fn begin_hold_at(&mut self, now: Instant) -> Option<AudioTransmitStamp> {
        let deadline = self.gate.ticks(now.checked_add(HOLD_TTL)?)?;
        self.begin_until(deadline)
    }

    /// Explicit continuous/local mode; never used as a fallback for global PTT.
    pub fn begin_continuous(&mut self) -> Option<AudioTransmitStamp> {
        self.begin_until(u64::MAX)
    }

    pub fn renew_hold_at(&mut self, stamp: &AudioTransmitStamp, now: Instant) -> bool {
        if !self.gate.permits_at(stamp, now) {
            return false;
        }
        let Some(deadline) = now
            .checked_add(HOLD_TTL)
            .and_then(|end| self.gate.ticks(end))
        else {
            self.close();
            return false;
        };
        self.gate.0.deadline.store(deadline, Ordering::SeqCst);
        // Expiry can concurrently latch the epoch closed. Never reopen it.
        self.gate.0.epoch.load(Ordering::SeqCst) == stamp.epoch
    }

    pub fn end_hold(&mut self, stamp: &AudioTransmitStamp) -> bool {
        if !Arc::ptr_eq(&self.gate.0, &stamp.shared) {
            return false;
        }
        self.gate
            .0
            .epoch
            .compare_exchange(stamp.epoch, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    pub fn close(&mut self) {
        self.gate.0.epoch.store(0, Ordering::SeqCst);
    }
    pub fn retire(&mut self) {
        self.gate.0.retired.store(true, Ordering::SeqCst);
        self.close();
    }
}

impl Drop for AudioTransmitController {
    fn drop(&mut self) {
        self.retire();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadlines_are_terminal_and_old_stamps_cannot_cross_hold_or_controller_drop() {
        let now = Instant::now();
        let (gate, mut writer) = AudioTransmitGate::new_closed(now);
        assert!(gate.capture_stamp_at(now).is_none());
        let old = writer.begin_hold_at(now).unwrap();
        assert!(gate.permits_at(&old, now + Duration::from_millis(99)));
        assert!(!gate.permits_at(&old, now + Duration::from_millis(100)));
        assert!(!writer.renew_hold_at(&old, now + Duration::from_millis(101)));
        let new = writer
            .begin_hold_at(now + Duration::from_millis(102))
            .unwrap();
        assert!(!writer.end_hold(&old));
        assert!(!gate.permits_at(&old, now + Duration::from_millis(103)));
        assert!(gate.permits_at(&new, now + Duration::from_millis(103)));
        drop(writer);
        assert!(!gate.permits_at(&new, now + Duration::from_millis(104)));
    }

    #[test]
    fn identities_clock_before_origin_and_epoch_exhaustion_fail_closed() {
        let now = Instant::now();
        let (gate, mut writer) = AudioTransmitGate::new_closed(now);
        let (other, _other_writer) = AudioTransmitGate::new_closed(now);
        let stamp = writer.begin_continuous().unwrap();
        assert!(!other.permits_at(&stamp, now));
        assert!(gate
            .capture_stamp_at(now - Duration::from_millis(1))
            .is_none());
        writer.next_epoch = u64::MAX;
        assert!(writer.begin_hold_at(now).is_none());
        assert!(!gate.permits_at(&stamp, now));
        assert!(writer.begin_continuous().is_none());
    }

    #[test]
    fn concurrent_publication_never_relabels_old_epoch_with_new_deadline() {
        let now = Instant::now();
        let (gate, mut writer) = AudioTransmitGate::new_closed(now);
        let old = writer.begin_hold_at(now).unwrap();
        let reader = std::thread::spawn(move || {
            for _ in 0..20_000 {
                // Old hold expires before the time checked, even if a later
                // hold publishes a deadline beyond that instant.
                assert!(!gate.permits_at(&old, now + Duration::from_millis(200)));
            }
        });
        for _ in 0..20_000 {
            writer.begin_hold_at(now + Duration::from_millis(300));
        }
        reader.join().unwrap();
    }
}
