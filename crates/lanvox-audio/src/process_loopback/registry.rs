#![cfg_attr(not(any(windows, test)), allow(dead_code))]
use super::*;
/// One process reservation, including a dropped owner whose thread has not exited.
#[derive(Default)]
pub(super) struct Registry {
    entry: Mutex<Option<Entry>>,
}
struct Entry {
    identity: Arc<()>,
    orphan: Option<JoinHandle<()>>,
}
type FinishedOwner = (Arc<()>, JoinHandle<()>);
pub(super) struct Ticket {
    registry: Arc<Registry>,
    identity: Arc<()>,
    release: bool,
}
impl Registry {
    #[cfg(any(windows, test))]
    fn take_finished(&self) -> Result<Option<FinishedOwner>, LoopbackError> {
        let mut entry = self.entry.lock().unwrap_or_else(|e| e.into_inner());
        match entry.as_mut() {
            Some(value) if value.orphan.as_ref().is_some_and(JoinHandle::is_finished) => {
                Ok(Some((
                    value.identity.clone(),
                    value.orphan.take().expect("finished worker"),
                )))
            }
            // An orphan temporarily taken by another reaper is still reserved.
            Some(_) => Err(LoopbackError::Busy),
            None => Ok(None),
        }
    }

    #[cfg(any(windows, test))]
    fn finish_reap(&self, identity: &Arc<()>) -> bool {
        let mut entry = self.entry.lock().unwrap_or_else(|e| e.into_inner());
        if entry
            .as_ref()
            .is_some_and(|value| Arc::ptr_eq(&value.identity, identity))
        {
            *entry = None;
        }
        entry.is_none()
    }

    /// A query may join an already finished orphan, never a live owner. Keep
    /// its identity reserved during the lock-free join so another caller cannot
    /// replace it before native cleanup has actually been confirmed.
    #[cfg(any(windows, test))]
    pub(super) fn cleanup_confirmed(&self) -> bool {
        let Ok(finished) = self.take_finished() else {
            return false;
        };
        if let Some((identity, worker)) = finished {
            if worker.join().is_err() {
                tracing::error!("quarantined process-loopback owner panicked");
            }
            return self.finish_reap(&identity);
        }
        true
    }

    #[cfg(any(windows, test))]
    pub(super) fn reserve(self: &Arc<Self>) -> Result<Ticket, LoopbackError> {
        if !self.cleanup_confirmed() {
            return Err(LoopbackError::Busy);
        }
        let mut entry = self.entry.lock().unwrap_or_else(|e| e.into_inner());
        if entry.is_some() {
            return Err(LoopbackError::Busy);
        }
        let identity = Arc::new(());
        *entry = Some(Entry {
            identity: identity.clone(),
            orphan: None,
        });
        Ok(Ticket {
            registry: self.clone(),
            identity,
            release: true,
        })
    }
}
impl Ticket {
    pub(super) fn quarantine(mut self, worker: JoinHandle<()>) {
        let mut entry = self
            .registry
            .entry
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Reservation cannot be replaced until this unique ticket is released.
        let Some(owner) = entry
            .as_mut()
            .filter(|owner| Arc::ptr_eq(&owner.identity, &self.identity))
        else {
            std::process::abort();
        };
        owner.orphan = Some(worker);
        self.release = false;
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        if self.release {
            let mut entry = self
                .registry
                .entry
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if entry
                .as_ref()
                .is_some_and(|v| Arc::ptr_eq(&v.identity, &self.identity))
            {
                *entry = None;
            }
        }
    }
}
#[cfg(windows)]
pub(super) fn production_registry() -> &'static Arc<Registry> {
    static REGISTRY: std::sync::OnceLock<Arc<Registry>> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| Arc::new(Registry::default()))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn wait_finished(registry: &Registry) {
        let start = Instant::now();
        loop {
            let finished = registry
                .entry
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|entry| entry.orphan.as_ref().is_some_and(JoinHandle::is_finished));
            if finished {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::yield_now();
        }
    }

    #[test]
    fn cleanup_query_does_not_release_live_reservation_or_live_orphan() {
        let registry = Arc::new(Registry::default());
        assert!(registry.cleanup_confirmed());
        let ticket = registry.reserve().unwrap();
        assert!(!registry.cleanup_confirmed());
        assert!(matches!(registry.reserve(), Err(LoopbackError::Busy)));
        let (tx, rx) = std::sync::mpsc::channel();
        ticket.quarantine(std::thread::spawn(move || {
            rx.recv().unwrap();
        }));
        assert!(!registry.cleanup_confirmed());
        assert!(matches!(registry.reserve(), Err(LoopbackError::Busy)));
        tx.send(()).unwrap();
        wait_finished(&registry);
        assert!(registry.cleanup_confirmed());
        assert!(registry.entry.lock().unwrap().is_none());
        assert!(registry.cleanup_confirmed());
        assert!(registry.reserve().is_ok());
    }

    #[test]
    fn cleanup_joins_finished_orphan_before_reporting_empty() {
        struct OnThreadExit(Arc<AtomicBool>);
        impl Drop for OnThreadExit {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let registry = Arc::new(Registry::default());
        let ticket = registry.reserve().unwrap();
        let destroyed = Arc::new(AtomicBool::new(false));
        let worker_destroyed = destroyed.clone();
        ticket.quarantine(std::thread::spawn(move || {
            let _guard = OnThreadExit(worker_destroyed);
        }));
        wait_finished(&registry);
        assert!(registry.cleanup_confirmed());
        assert!(destroyed.load(Ordering::Acquire));
        assert!(registry.entry.lock().unwrap().is_none());
    }

    #[test]
    fn reaper_reservation_survives_parallel_query_and_old_identity_cannot_clear_successor() {
        let registry = Arc::new(Registry::default());
        registry
            .reserve()
            .unwrap()
            .quarantine(std::thread::spawn(|| {}));
        wait_finished(&registry);
        // Pause the real reaping protocol between take and join: the slot must
        // remain busy even though its unique handle is temporarily out of it.
        let (identity, worker) = registry.take_finished().unwrap().unwrap();
        let concurrent = registry.clone();
        std::thread::spawn(move || {
            assert!(!concurrent.cleanup_confirmed());
            assert!(matches!(concurrent.reserve(), Err(LoopbackError::Busy)));
        })
        .join()
        .unwrap();
        worker.join().unwrap();
        assert!(registry.finish_reap(&identity));
        let concurrent = registry.clone();
        let successor = std::thread::spawn(move || concurrent.reserve().unwrap())
            .join()
            .unwrap();
        assert!(!Arc::ptr_eq(&identity, &successor.identity));
        assert!(!registry.finish_reap(&identity));
        assert!(!registry.cleanup_confirmed());
        drop(successor);
        assert!(registry.cleanup_confirmed());
    }

    #[test]
    fn reservation_survives_drop_and_reaps_only_finished_worker() {
        let registry = Arc::new(Registry::default());
        let ticket = registry.reserve().unwrap();
        assert!(matches!(registry.reserve(), Err(LoopbackError::Busy)));
        let (tx, rx) = std::sync::mpsc::channel();
        ticket.quarantine(std::thread::spawn(move || {
            rx.recv().unwrap();
        }));
        assert!(matches!(registry.reserve(), Err(LoopbackError::Busy)));
        tx.send(()).unwrap();
        let start = Instant::now();
        let ticket = loop {
            if let Ok(ticket) = registry.reserve() {
                break ticket;
            }
            assert!(start.elapsed() < Duration::from_secs(1));
            std::thread::yield_now();
        };
        drop(ticket);
        assert!(registry.reserve().is_ok());
    }
}
