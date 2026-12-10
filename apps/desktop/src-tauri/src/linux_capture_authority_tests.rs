use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

struct Work {
    authority: CaptureAuthority,
    dropped: Arc<AtomicBool>,
}

impl Future for Work {
    type Output = ();
    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        Poll::Pending
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        assert!(!self.authority.is_current());
        self.dropped.store(true, Ordering::SeqCst);
    }
}

struct Completion {
    authority: CaptureAuthority,
    work_dropped: Arc<AtomicBool>,
}

impl Drop for Completion {
    fn drop(&mut self) {
        assert!(!self.authority.is_current());
        assert!(self.work_dropped.load(Ordering::SeqCst));
    }
}

#[test]
fn unpolled_wrapper_revokes_before_work_and_completion_drop() {
    let (authority, _binding) = CaptureAuthority::pair();
    let dropped = Arc::new(AtomicBool::new(false));
    let work = Work {
        authority: authority.clone(),
        dropped: dropped.clone(),
    };
    let completion = Completion {
        authority: authority.clone(),
        work_dropped: dropped.clone(),
    };
    let wrapped = AuthorityFuture::new(Some(authority.clone()), work, completion);
    assert!(authority.is_current());
    drop(wrapped);
    assert!(!authority.is_current());
    assert!(dropped.load(Ordering::SeqCst));
}

#[test]
fn old_construction_guard_cannot_revoke_new_operation() {
    let (old, _old_binding) = CaptureAuthority::pair();
    let (fresh, _fresh_binding) = CaptureAuthority::pair();
    drop(AuthorityGuard::new(Some(old.clone())));
    assert!(!old.is_current());
    assert!(fresh.is_current());
    AuthorityGuard::new(Some(fresh.clone())).disarm();
    assert!(fresh.is_current());
}
