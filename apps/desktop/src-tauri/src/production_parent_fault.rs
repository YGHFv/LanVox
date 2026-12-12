//! One actual control disconnect in one fresh qualification process.
//! cfg(test, native-frame-fixture), owner-private; never a health publisher.
use std::sync::atomic::{AtomicU8, Ordering::SeqCst};
use std::sync::{Arc, OnceLock};

static ACTIVE: OnceLock<Arc<AtomicU8>> = OnceLock::new();

pub(crate) struct ControlDisconnect(Arc<AtomicU8>);

pub(crate) fn install_control_disconnect() -> ControlDisconnect {
    let state = Arc::new(AtomicU8::new(0));
    assert!(
        ACTIVE.set(state.clone()).is_ok(),
        "one fault per fresh process"
    );
    ControlDisconnect(state)
}

impl ControlDisconnect {
    /// Fixed fault only. No authority, endpoint, callback or caller bytes.
    pub(crate) fn arm(&self) {
        assert!(self.0.compare_exchange(0, 1, SeqCst, SeqCst).is_ok());
    }
    pub(crate) fn observed_original_eof(&self) -> bool {
        self.0.load(SeqCst) == 4
    }
}

pub(super) fn take_control_disconnect() -> bool {
    ACTIVE
        .get()
        .is_some_and(|state| state.compare_exchange(1, 2, SeqCst, SeqCst).is_ok())
}

pub(super) fn actual_shutdown_succeeded() {
    assert!(ACTIVE
        .get()
        .expect("consumed fault request")
        .compare_exchange(2, 3, SeqCst, SeqCst)
        .is_ok());
}

pub(super) fn original_control_eof() {
    if let Some(state) = ACTIVE.get() {
        let _ = state.compare_exchange(3, 4, SeqCst, SeqCst);
    }
}
