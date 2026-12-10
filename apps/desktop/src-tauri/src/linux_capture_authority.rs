//! Atomic admission revocation only; completion is never a join receipt.
#![allow(dead_code)]
use lanvox_video::CaptureAuthority;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

pub(super) fn invalidate(authority: &Option<CaptureAuthority>) {
    if let Some(authority) = authority {
        authority.invalidate();
    }
}

pub(super) fn current(authority: &Option<CaptureAuthority>) -> bool {
    authority.as_ref().is_none_or(CaptureAuthority::is_current)
}

pub(super) struct AuthorityGuard(Option<CaptureAuthority>);

impl AuthorityGuard {
    pub fn new(authority: Option<CaptureAuthority>) -> Self {
        Self(authority)
    }

    pub fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for AuthorityGuard {
    fn drop(&mut self) {
        invalidate(&self.0);
    }
}

/// Construct outside the async body, before spawn. Even an unpolled task's
/// destruction revokes before dropping its work and last completion sender.
/// `completion` is held until after work's captured resources are destroyed.
pub(super) struct AuthorityFuture<F, T> {
    authority: Option<CaptureAuthority>,
    work: Pin<Box<F>>,
    _completion: T,
}

impl<F, T> AuthorityFuture<F, T> {
    pub fn new(authority: Option<CaptureAuthority>, work: F, completion: T) -> Self {
        Self {
            authority,
            work: Box::pin(work),
            _completion: completion,
        }
    }
}

impl<F: Future, T: Unpin> Future for AuthorityFuture<F, T> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let result = this.work.as_mut().poll(context);
        if result.is_ready() {
            invalidate(&this.authority);
        }
        result
    }
}

impl<F, T> Drop for AuthorityFuture<F, T> {
    fn drop(&mut self) {
        invalidate(&self.authority);
    }
}

#[cfg(test)]
#[path = "linux_capture_authority_tests.rs"]
mod tests;
