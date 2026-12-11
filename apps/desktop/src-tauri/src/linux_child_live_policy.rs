//! Ignored P1 single-expiry policy candidate. PRIVATE child of original owner.
//! No sockets, OS child, wait engine, Slot/GTK/raw locks or public feed method.
use lanvox_video::CaptureAuthority;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Instant;

const STARTUP_MS: u64 = 10_000;
const HEALTH_MS: u64 = 3_000;
const TRANSACTION_MS: u64 = 2_000;

struct Mailbox {
    origin: Instant,
    expires_ms: AtomicU64,
    abort: AtomicBool,
    #[cfg(test)]
    test_clock_enabled: AtomicBool,
    #[cfg(test)]
    test_tick_ms: AtomicU64,
}
impl Mailbox {
    fn tick(&self) -> Option<u64> {
        #[cfg(test)]
        if self.test_clock_enabled.load(SeqCst) {
            return Some(self.test_tick_ms.load(SeqCst));
        }
        u64::try_from(self.origin.elapsed().as_millis()).ok()
    }
}

pub(super) struct LiveWatch {
    mailbox: Arc<Mailbox>,
}
impl LiveWatch {
    /// Called only from the ORIGINAL run loop after independent stop/authority.
    /// An expired observation is terminal; the run loop must never resume it.
    pub(super) fn expired(&self) -> bool {
        let expired = self.mailbox.abort.load(SeqCst)
            || self
                .mailbox
                .tick()
                .is_none_or(|now| now >= self.mailbox.expires_ms.load(SeqCst));
        if expired {
            // Terminal latch races safely with the sole publisher's CAS. A
            // publisher preempted before update cannot revive owner-observed
            // expiry; the original owner is already committed to teardown.
            self.mailbox.abort.store(true, SeqCst);
            self.mailbox.expires_ms.store(0, SeqCst);
        }
        expired
    }
}

#[derive(Clone, Copy)]
struct Pending {
    sequence: u64,
    until: u64,
}
struct PendingPing {
    transaction: Pending,
    sent: bool,
}

/// Non-Clone. This module is a private child of linux_child_lifetime; its
/// pub(super) names are reachable only inside that owner/trusted descendants.
/// No operation facade, escrow observer, UI command or JS receives this type.
pub(super) struct LivePublisher {
    mailbox: Arc<Mailbox>,
    authority: CaptureAuthority,
    ready: bool,
    health_until: u64,
    ping: Option<PendingPing>,
    credit: Option<Pending>,
    last_ping: u64,
    last_pong: u64,
    last_credit: u64,
}
pub(super) enum SuccessfulTerminal {
    FrameSubmitted,
    EmptyDisarmed,
}
impl LivePublisher {
    /// Private driver inspection only: never publishes or extends expiry.
    pub(super) fn ensure_current(&self) -> Result<(), ()> {
        self.current_tick().map(|_| ())
    }
    pub(super) fn ping_pending(&self) -> bool {
        self.ping.is_some()
    }
    fn fail(&self) -> Result<(), ()> {
        self.mailbox.abort.store(true, SeqCst);
        self.mailbox.expires_ms.store(0, SeqCst);
        self.authority.invalidate();
        Err(())
    }
    fn current_tick(&self) -> Result<u64, ()> {
        let Some(now) = self.mailbox.tick() else {
            self.fail()?;
            return Err(());
        };
        if self.mailbox.abort.load(SeqCst)
            || !self.authority.is_current()
            || now >= self.mailbox.expires_ms.load(SeqCst)
        {
            self.fail()?;
        }
        Ok(now)
    }
    fn deadline(&self, now: u64, duration_ms: u64) -> Result<u64, ()> {
        if let Some(end) = now.checked_add(duration_ms) {
            Ok(end)
        } else {
            self.fail()?;
            Err(())
        }
    }
    fn publish(&self, observed_at: u64) -> Result<(), ()> {
        // Recheck at the last publication point. A delayed driver may not
        // resurrect an expiry crossed while validating/submitting a frame.
        let prior = self.mailbox.expires_ms.load(SeqCst);
        let now = self.current_tick()?;
        if now < observed_at || !self.ready {
            return self.fail();
        }
        let mut expires = self.health_until;
        if let Some(ping) = &self.ping {
            expires = expires.min(ping.transaction.until);
        }
        if let Some(credit) = self.credit {
            expires = expires.min(credit.until);
        }
        if now >= expires {
            return self.fail();
        }
        if self
            .mailbox
            .expires_ms
            .compare_exchange(prior, expires, SeqCst, SeqCst)
            .is_err()
            || self.mailbox.abort.load(SeqCst)
            || !self.authority.is_current()
        {
            return self.fail();
        }
        Ok(())
    }
    /// Only after actual negotiated Format, raw format_ready, exact Ready and
    /// original node/child/custody/parent/portal/authority revalidation.
    pub(super) fn validated_ready(&mut self) -> Result<(), ()> {
        let now = self.current_tick()?;
        if self.ready {
            return self.fail();
        }
        self.health_until = self.deadline(now, HEALTH_MS)?;
        self.ready = true;
        self.publish(now)
    }
    /// Latch before first actual send, not on retry; exactly one outstanding.
    pub(super) fn begin_ping(&mut self) -> Result<u64, ()> {
        let now = self.current_tick()?;
        if !self.ready || self.ping.is_some() {
            self.fail()?;
        }
        let Some(sequence) = self.last_ping.checked_add(1) else {
            self.fail()?;
            return Err(());
        };
        self.last_ping = sequence;
        self.ping = Some(PendingPing {
            transaction: Pending {
                sequence,
                until: self.deadline(now, TRANSACTION_MS)?,
            },
            sent: false,
        });
        self.publish(now)?;
        Ok(sequence)
    }
    /// Successful queueing is correlation only; it does not publish health.
    pub(super) fn ping_queued(&mut self, sequence: u64) -> Result<(), ()> {
        self.current_tick()?;
        let Some(ping) = self.ping.as_mut() else {
            return self.fail();
        };
        if ping.sent || ping.transaction.sequence != sequence {
            return self.fail();
        }
        ping.sent = true;
        Ok(())
    }
    /// Real decoder first proves exact LXCT op/epoch/generation/phase and real
    /// original capabilities; only a freshly matched actual Pong comes here.
    pub(super) fn validated_pong(&mut self, sequence: u64) -> Result<(), ()> {
        let now = self.current_tick()?;
        let Some(ping) = self.ping.as_ref() else {
            return self.fail();
        };
        if !ping.sent
            || ping.transaction.sequence != sequence
            || sequence <= self.last_pong
            || now >= ping.transaction.until
        {
            return self.fail();
        }
        self.health_until = self.deadline(now, HEALTH_MS)?;
        self.last_pong = sequence;
        self.ping = None;
        // If Credit is pending, this min CANNOT cross its original deadline.
        self.publish(now)
    }
    /// Original ticket already installed; call before first Credit send.
    /// Driver uses the returned ID in LXCT Credit and matching LXFP chunks.
    pub(super) fn begin_credit(&mut self) -> Result<u64, ()> {
        let now = self.current_tick()?;
        if !self.ready || self.credit.is_some() {
            self.fail()?;
        }
        let Some(sequence) = self.last_credit.checked_add(1) else {
            self.fail()?;
            return Err(());
        };
        self.last_credit = sequence;
        self.credit = Some(Pending {
            sequence,
            until: self.deadline(now, TRANSACTION_MS)?,
        });
        self.publish(now)?;
        Ok(sequence)
    }
    /// Only owner-private actual parser after successful original submission or
    /// exact native NoFrame + checked original raw cancellation and recheck.
    /// It clears that pending cap, but does NOT compute now+health or feed.
    pub(super) fn successful_terminal(
        &mut self,
        sequence: u64,
        _terminal: SuccessfulTerminal,
    ) -> Result<(), ()> {
        let now = self.current_tick()?;
        let Some(credit) = self.credit else {
            return self.fail();
        };
        if credit.sequence != sequence || now >= credit.until {
            return self.fail();
        }
        self.credit = None;
        self.publish(now)
    }
    /// Decoder/protocol failure revokes; no Ended/healthy receipt is fabricated.
    pub(super) fn abort(&self) {
        let _ = self.fail();
    }
}
impl Drop for LivePublisher {
    fn drop(&mut self) {
        self.abort();
    }
}

/// Called privately by actual Owner::start_live just before the same actual
/// creator thread/spawn. Startup budget includes queue/spawn; cannot interrupt
/// a blocked kernel spawn. Existing Finite time origin is not changed.
pub(super) fn live_pair(authority: CaptureAuthority) -> (LiveWatch, LivePublisher) {
    let mailbox = Arc::new(Mailbox {
        origin: Instant::now(),
        expires_ms: AtomicU64::new(STARTUP_MS),
        abort: AtomicBool::new(false),
        #[cfg(test)]
        test_clock_enabled: AtomicBool::new(false),
        #[cfg(test)]
        test_tick_ms: AtomicU64::new(0),
    });
    (
        LiveWatch {
            mailbox: mailbox.clone(),
        },
        LivePublisher {
            mailbox,
            authority,
            ready: false,
            health_until: 0,
            ping: None,
            credit: None,
            last_ping: 0,
            last_pong: 0,
            last_credit: 0,
        },
    )
}

// The frozen v2 policy/test candidate remains unchanged. This integration delta
// requires focused terminal+ensure_current tests and exact full samepath matrix.

#[cfg(test)]
#[path = "production_parent_policy_tests.rs"]
mod tests;
