//! Process-local, one-way authority for a capture source and its share epochs.
//! Commit locks protect only a single poll of Quinn's backpressured future.
use std::future::{poll_fn, Future};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use crate::TransportError;

struct Node {
    open: AtomicBool,
    commit: Mutex<Option<[u8; 16]>>,
    closed: watch::Sender<bool>,
}

impl Node {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            open: AtomicBool::new(true),
            commit: Mutex::new(None),
            closed: watch::channel(false).0,
        })
    }

    fn retire(&self) {
        let transaction = self.commit.lock().unwrap_or_else(|p| p.into_inner());
        self.open.store(false, Ordering::Release);
        drop(transaction);
        // Publish outside commit: waking a task must never hold a commit lock.
        self.closed.send_replace(true);
    }
}

/// Only roots can create children. No operation can reopen either identity.
pub struct MediaSendAuthority {
    fence: MediaSendFence,
}

#[derive(Clone)]
pub struct MediaSendFence {
    root: Arc<Node>,
    child: Option<Arc<Node>>,
}

impl std::fmt::Debug for MediaSendFence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaSendFence")
            .field("child", &self.is_child())
            .field("current", &self.is_current())
            .finish()
    }
}

impl Default for MediaSendAuthority {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaSendAuthority {
    pub fn new() -> Self {
        Self {
            fence: MediaSendFence {
                root: Node::new(),
                child: None,
            },
        }
    }

    pub fn child(&self) -> Result<Self, TransportError> {
        if self.fence.is_child() {
            return Err(TransportError::Protocol(
                "media authority depth exceeded".into(),
            ));
        }
        let Some(child) = self.fence.commit_if_current(|| Self {
            fence: MediaSendFence {
                root: self.fence.root.clone(),
                child: Some(Node::new()),
            },
        }) else {
            return Err(TransportError::Closed);
        };
        Ok(child)
    }

    pub fn fence(&self) -> MediaSendFence {
        self.fence.clone()
    }

    pub fn revoke(&self) {
        self.fence.retire();
    }
}

impl MediaSendFence {
    pub fn is_current(&self) -> bool {
        self.root.open.load(Ordering::Acquire)
            && self
                .child
                .as_ref()
                .is_none_or(|node| node.open.load(Ordering::Acquire))
    }

    pub fn is_child(&self) -> bool {
        self.child.is_some()
    }

    pub fn same_source(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.root, &other.root)
    }

    pub fn same_authority(&self, other: &Self) -> bool {
        self.same_source(other)
            && match (&self.child, &other.child) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }

    /// Internal core bridge: bind this source once to an actual engine room
    /// generation. Call only with the native generation held by core state,
    /// never with a client-provided identifier. A source cannot change rooms.
    #[doc(hidden)]
    pub fn bind_scope(&self, room_generation: [u8; 16]) -> bool {
        let mut scope = match self.root.commit.lock() {
            Ok(scope) => scope,
            Err(poison) => {
                self.root.open.store(false, Ordering::Release);
                drop(poison.into_inner());
                self.root.closed.send_replace(true);
                return false;
            }
        };
        if !self.is_current() {
            return false;
        }
        match *scope {
            Some(current) => current == room_generation,
            None => {
                *scope = Some(room_generation);
                true
            }
        }
    }

    pub fn retire(&self) {
        self.child.as_ref().unwrap_or(&self.root).retire();
    }

    // No media/recovery/core locks or awaits are permitted in this closure.
    fn commit_if_current<T>(&self, commit: impl FnOnce() -> T) -> Option<T> {
        let root = match self.root.commit.lock() {
            Ok(root) => root,
            Err(poison) => {
                self.root.open.store(false, Ordering::Release);
                drop(poison.into_inner());
                self.root.closed.send_replace(true);
                return None;
            }
        };
        if !self.root.open.load(Ordering::Acquire) {
            return None;
        }
        let child = if let Some(node) = &self.child {
            match node.commit.lock() {
                Ok(child) if node.open.load(Ordering::Acquire) => Some(child),
                Ok(_) => return None,
                Err(poison) => {
                    node.open.store(false, Ordering::Release);
                    drop(poison.into_inner());
                    drop(root);
                    node.closed.send_replace(true);
                    return None;
                }
            }
        } else {
            None
        };
        let value = commit();
        drop(child);
        drop(root);
        Some(value)
    }

    async fn retired(&self) {
        let mut root = self.root.closed.subscribe();
        let mut child = self.child.as_ref().map(|node| node.closed.subscribe());
        tokio::select! {
            _ = root.wait_for(|closed| *closed) => {},
            _ = async {
                match &mut child {
                    Some(child) => { let _ = child.wait_for(|closed| *closed).await; }
                    None => std::future::pending::<()>().await,
                }
            } => {},
        }
    }
}

/// None means retired before Quinn accepted the packet. Already accepted data
/// is deliberately outside the revocation contract. The future is never
/// polled without both commit locks, including after a congestion wakeup.
pub(crate) async fn poll_fenced<F: Future>(
    fence: Option<&MediaSendFence>,
    future: F,
) -> Option<F::Output> {
    let Some(fence) = fence else {
        return Some(future.await);
    };
    tokio::pin!(future);
    tokio::select! {
        biased;
        _ = fence.retired() => None,
        output = poll_fn(|cx| {
            match fence.commit_if_current(|| future.as_mut().poll(cx)) {
                Some(poll) => poll.map(Some),
                None => std::task::Poll::Ready(None),
            }
        }) => output,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::task::{Context, Poll, Wake, Waker};

    struct CountWake(AtomicUsize);
    impl Wake for CountWake {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn children_are_fresh_one_level_and_root_close_is_permanent() {
        let root = MediaSendAuthority::new();
        let a = root.child().unwrap();
        let b = root.child().unwrap();
        assert!(a.child().is_err());
        assert!(a.fence().same_source(&b.fence()));
        assert!(!a.fence().same_authority(&b.fence()));
        a.revoke();
        assert!(!a.fence().is_current());
        assert!(b.fence().is_current());
        root.revoke();
        assert!(!b.fence().is_current());
        assert!(root.child().is_err());
    }

    #[test]
    fn pending_future_is_woken_and_never_repolled_after_root_or_child_revoke() {
        for close_root in [true, false] {
            let root = MediaSendAuthority::new();
            let child = root.child().unwrap();
            let fence = child.fence();
            let polls = AtomicUsize::new(0);
            let ready = AtomicBool::new(false);
            let future = poll_fn(|_| {
                polls.fetch_add(1, Ordering::SeqCst);
                if ready.load(Ordering::SeqCst) {
                    Poll::Ready(7)
                } else {
                    Poll::Pending
                }
            });
            let mut guarded = Box::pin(poll_fenced(Some(&fence), future));
            let wakes = Arc::new(CountWake(AtomicUsize::new(0)));
            let waker = Waker::from(wakes.clone());
            let mut cx = Context::from_waker(&waker);
            assert!(guarded.as_mut().poll(&mut cx).is_pending());
            assert_eq!(polls.load(Ordering::SeqCst), 1);
            if close_root {
                root.revoke();
            } else {
                child.revoke();
            }
            assert!(
                wakes.0.load(Ordering::SeqCst) > 0,
                "revoke wakes a blocked send without a congestion event"
            );
            ready.store(true, Ordering::SeqCst);
            assert_eq!(guarded.as_mut().poll(&mut cx), Poll::Ready(None));
            assert_eq!(
                polls.load(Ordering::SeqCst),
                1,
                "closed data never reaches another final poll"
            );
        }
    }

    #[test]
    fn revoke_before_first_poll_is_not_lost_and_accepted_packet_stays_accepted() {
        let root = MediaSendAuthority::new();
        let fence = root.fence();
        root.revoke();
        let mut future = Box::pin(poll_fenced(Some(&fence), async {
            panic!("revoked future polled")
        }));
        let waker = Waker::noop();
        assert!(matches!(
            future.as_mut().poll(&mut Context::from_waker(waker)),
            Poll::Ready(None)
        ));
        let root = MediaSendAuthority::new();
        let fence = root.fence();
        let mut future = Box::pin(poll_fenced(Some(&fence), async { 9 }));
        assert_eq!(
            future.as_mut().poll(&mut Context::from_waker(waker)),
            Poll::Ready(Some(9))
        );
        root.revoke(); // Cannot undo a Ready already accepted by Quinn.
    }

    #[test]
    fn final_poll_commit_serializes_revoke_and_cannot_commit_after_it_returns() {
        let root = Arc::new(MediaSendAuthority::new());
        let child = root.child().unwrap();
        let fence = child.fence();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = accepted.clone();
        let polling = std::thread::spawn(move || {
            let future = poll_fn(|_| {
                entered_tx.send(()).unwrap();
                release_rx
                    .recv_timeout(std::time::Duration::from_secs(2))
                    .unwrap();
                count.fetch_add(1, Ordering::SeqCst);
                Poll::Ready(())
            });
            let mut guarded = Box::pin(poll_fenced(Some(&fence), future));
            guarded
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
        });
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        assert!(
            root.fence.root.commit.try_lock().is_err(),
            "final future poll owns the source commit lock"
        );
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let revoking = root.clone();
        let revoke = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            revoking.revoke();
            done_tx.send(()).unwrap();
        });
        started_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        assert!(done_rx.try_recv().is_err());
        release_tx.send(()).unwrap();
        assert_eq!(polling.join().unwrap(), Poll::Ready(Some(())));
        done_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        revoke.join().unwrap();
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "the pre-revoke commit remains accepted"
        );
        let fence = child.fence();
        let mut after = Box::pin(poll_fenced(Some(&fence), async {
            accepted.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(
            after.as_mut().poll(&mut Context::from_waker(Waker::noop())),
            Poll::Ready(None)
        );
        assert_eq!(accepted.load(Ordering::SeqCst), 1);
    }
}
