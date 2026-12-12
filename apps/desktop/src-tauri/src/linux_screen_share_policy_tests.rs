use super::*;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Mutex,
};
#[derive(Debug)]
struct Port {
    state: Arc<Mutex<OriginalCleanup>>,
    stops: Arc<AtomicUsize>,
}
impl sealed::Sealed for Port {}
impl OriginalLifecycle for Port {
    fn request_stop(&mut self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
    }
    fn cleanup_snapshot(&self) -> OriginalCleanup {
        *self.state.lock().unwrap()
    }
}
fn port() -> (Port, Arc<Mutex<OriginalCleanup>>, Arc<AtomicUsize>) {
    let state = Arc::new(Mutex::new(OriginalCleanup::Pending));
    let stops = Arc::new(AtomicUsize::new(0));
    (
        Port {
            state: state.clone(),
            stops: stops.clone(),
        },
        state,
        stops,
    )
}
#[test]
fn duplicate_start_and_stopped_late_attach_never_revive() {
    let mut m = Manager::default();
    let lease = m.begin().unwrap();
    let key = lease.callback_key();
    assert_eq!(m.begin().unwrap_err(), BeginError::Occupied);
    assert!(m.stop(&key));
    let (p, state, stops) = port();
    assert_eq!(m.attach(lease, p).unwrap(), Phase::Stopping);
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert!(!m.poll_cleanup(&key));
    *state.lock().unwrap() = OriginalCleanup::Confirmed;
    assert!(m.poll_cleanup(&key));
    assert_eq!(m.snapshot().cleanup, Cleanup::Confirmed);
    assert!(!m.stop(&key));
}
#[test]
fn equal_numeric_foreign_key_cannot_stop_or_clear() {
    let mut a: Manager<Port> = Manager::default();
    let mut b: Manager<Port> = Manager::default();
    let lease = a.begin().unwrap();
    let foreign = b.begin().unwrap().callback_key();
    let key = lease.callback_key();
    let (p, state, stops) = port();
    a.attach(lease, p).unwrap();
    assert!(!a.stop(&foreign));
    *state.lock().unwrap() = OriginalCleanup::Confirmed;
    assert!(!a.poll_cleanup(&foreign));
    assert_eq!(stops.load(Ordering::SeqCst), 0);
    assert!(a.poll_cleanup(&key));
    assert_eq!(stops.load(Ordering::SeqCst), 1);
}
#[test]
fn rejected_attach_returns_original_bundle_and_lease() {
    let mut a: Manager<Port> = Manager::default();
    let mut b = Manager::default();
    let lease = a.begin().unwrap();
    let key = lease.callback_key();
    let (p, _, stops) = port();
    let (lease, p) = b.attach(lease, p).unwrap_err().into_original();
    assert_eq!(stops.load(Ordering::SeqCst), 0);
    a.attach(lease, p).unwrap();
    a.stop(&key);
    assert_eq!(stops.load(Ordering::SeqCst), 1);
}
#[test]
fn cleanup_unknown_is_sticky_and_blocks_next_start() {
    let mut m = Manager::default();
    let lease = m.begin().unwrap();
    let key = lease.callback_key();
    let (p, state, _) = port();
    m.attach(lease, p).unwrap();
    *state.lock().unwrap() = OriginalCleanup::Unconfirmed;
    assert!(!m.poll_cleanup(&key));
    assert_eq!(m.snapshot().phase, Phase::Blocked);
    *state.lock().unwrap() = OriginalCleanup::Confirmed;
    assert!(!m.poll_cleanup(&key));
    assert_eq!(m.begin().unwrap_err(), BeginError::Occupied);
}
#[test]
fn old_callback_cannot_touch_successor() {
    let mut m = Manager::default();
    let lease = m.begin().unwrap();
    let old = lease.callback_key();
    m.finish_unstarted(lease).unwrap();
    assert_eq!(m.snapshot().cleanup, Cleanup::NotStarted);
    let next = m.begin().unwrap();
    let key = next.callback_key();
    let (p, _, stops) = port();
    m.attach(next, p).unwrap();
    assert!(!m.stop(&old));
    assert!(!m.fail(&old));
    assert!(!m.poll_cleanup(&old));
    assert_eq!(stops.load(Ordering::SeqCst), 0);
    assert!(m.stop(&key));
}
#[test]
fn drop_revoke_once_does_not_claim_cleanup() {
    let stops;
    {
        let mut m = Manager::default();
        let lease = m.begin().unwrap();
        let key = lease.callback_key();
        let (p, _, s) = port();
        stops = s;
        m.attach(lease, p).unwrap();
        m.fail(&key);
        m.stop(&key);
        assert_eq!(m.snapshot().cleanup, Cleanup::Pending);
    }
    assert_eq!(stops.load(Ordering::SeqCst), 1);
}
#[test]
fn exhausted_operation_counter_is_terminal_without_reuse() {
    let mut m: Manager<Port> = Manager::default();
    m.next_sequence = Some(u64::MAX);
    let lease = m.begin().unwrap();
    assert_eq!(lease.callback_key().sequence(), u64::MAX);
    m.finish_unstarted(lease).unwrap();
    assert_eq!(m.begin().unwrap_err(), BeginError::Exhausted);
}

#[test]
fn original_coordinator_error_only_restricts_and_never_clears_slot() {
    let mut m = Manager::default();
    let lease = m.begin().unwrap();
    let key = lease.callback_key();
    m.original_coordinator_failed(&key);
    let (p, state, stops) = port();
    assert_eq!(m.attach(lease, p).unwrap(), Phase::Blocked);
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    *state.lock().unwrap() = OriginalCleanup::Confirmed;
    assert!(!m.poll_cleanup(&key));
    assert_eq!(m.begin().unwrap_err(), BeginError::Occupied);
    assert_eq!(m.snapshot().cleanup, Cleanup::Unconfirmed);
}

#[test]
fn blocked_original_prepare_cannot_be_relabelled_not_started() {
    let mut manager: Manager<Port> = Manager::default();
    let lease = manager.begin().unwrap();
    let key = lease.callback_key();
    manager.original_coordinator_failed(&key);
    let returned = manager.finish_unstarted(lease).unwrap_err();
    assert!(returned.callback_key().matches(&key));
    assert_eq!(manager.snapshot().phase, Phase::Blocked);
    assert_eq!(manager.snapshot().cleanup, Cleanup::Unconfirmed);
    assert_eq!(manager.begin().unwrap_err(), BeginError::Occupied);
}
