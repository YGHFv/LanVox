use super::*;
use lanvox_video::CaptureAuthorityBinding;

// Uses actual lanvox_video capability; the binding is retained, not stubbed,
// leaked or accidentally dropped before policy checks.
struct Fixture {
    authority: CaptureAuthority,
    _binding: CaptureAuthorityBinding,
    watch: LiveWatch,
    publisher: LivePublisher,
}
impl Fixture {
    fn new() -> Self {
        let (authority, binding) = CaptureAuthority::pair();
        let (watch, publisher) = live_pair(authority.clone());
        watch.mailbox.test_clock_enabled.store(true, SeqCst);
        watch.mailbox.test_tick_ms.store(0, SeqCst);
        Self {
            authority,
            _binding: binding,
            watch,
            publisher,
        }
    }
    fn at(&self, tick: u64) {
        self.watch.mailbox.test_tick_ms.store(tick, SeqCst);
    }
    fn expiry(&self) -> u64 {
        self.watch.mailbox.expires_ms.load(SeqCst)
    }
    fn ready(&mut self) {
        self.publisher.validated_ready().unwrap();
        assert_eq!(self.expiry(), HEALTH_MS);
        assert!(self.authority.is_current());
    }
    fn ping(&mut self) -> u64 {
        let sequence = self.publisher.begin_ping().unwrap();
        self.publisher.ping_queued(sequence).unwrap();
        sequence
    }
    fn assert_failed(&self) {
        assert!(!self.authority.is_current());
        assert!(self.watch.expired());
        assert_eq!(self.expiry(), 0);
    }
}

#[test]
fn startup_has_one_fixed_boundary_and_cannot_be_revived() {
    let mut f = Fixture::new();
    assert_eq!(f.expiry(), STARTUP_MS);
    f.at(STARTUP_MS - 1);
    assert!(!f.watch.expired());
    f.at(STARTUP_MS);
    assert!(f.watch.expired());
    assert!(f.publisher.validated_ready().is_err());
    f.at(0); // even a test-only backwards clock cannot clear terminal latch
    assert!(f.publisher.validated_ready().is_err());
    f.assert_failed();
}

#[test]
fn ready_before_deadline_transitions_once_and_duplicate_revokes() {
    let mut f = Fixture::new();
    f.at(STARTUP_MS - 1);
    f.publisher.validated_ready().unwrap();
    assert_eq!(f.expiry(), STARTUP_MS - 1 + HEALTH_MS);
    assert!(f.publisher.validated_ready().is_err());
    f.assert_failed();
}

#[test]
fn no_ping_or_credit_can_publish_startup_readiness() {
    for credit in [false, true] {
        let mut f = Fixture::new();
        let result = if credit {
            f.publisher.begin_credit()
        } else {
            f.publisher.begin_ping()
        };
        assert!(result.is_err());
        f.assert_failed();
    }
}

#[test]
fn unsent_ping_pong_is_not_health() {
    let mut f = Fixture::new();
    f.ready();
    let sequence = f.publisher.begin_ping().unwrap();
    assert_eq!(f.expiry(), TRANSACTION_MS);
    assert!(f.publisher.validated_pong(sequence).is_err());
    f.assert_failed();
}

#[test]
fn unsolicited_wrong_and_duplicate_pong_revoke_original_authority() {
    let mut unsolicited = Fixture::new();
    unsolicited.ready();
    assert!(unsolicited.publisher.validated_pong(1).is_err());
    unsolicited.assert_failed();
    for wrong in [0, 2, u64::MAX] {
        let mut f = Fixture::new();
        f.ready();
        f.ping();
        assert!(f.publisher.validated_pong(wrong).is_err());
        f.assert_failed();
    }
    let mut duplicate = Fixture::new();
    duplicate.ready();
    let sequence = duplicate.ping();
    duplicate.at(100);
    duplicate.publisher.validated_pong(sequence).unwrap();
    assert_eq!(duplicate.expiry(), 100 + HEALTH_MS);
    assert!(duplicate.publisher.validated_pong(sequence).is_err());
    duplicate.assert_failed();
}

#[test]
fn old_pong_cannot_satisfy_next_outstanding_ping() {
    let mut f = Fixture::new();
    f.ready();
    let first = f.ping();
    f.at(100);
    f.publisher.validated_pong(first).unwrap();
    let second = f.ping();
    assert!(second > first);
    assert!(f.publisher.validated_pong(first).is_err());
    f.assert_failed();
}

#[test]
fn local_sends_and_partial_work_cannot_extend_health() {
    let mut f = Fixture::new();
    f.ready();
    f.at(500);
    let sequence = f.publisher.begin_ping().unwrap();
    let after_begin = f.expiry();
    assert_eq!(after_begin, 500 + TRANSACTION_MS);
    f.at(1000);
    f.publisher.ping_queued(sequence).unwrap();
    assert_eq!(f.expiry(), after_begin);
    f.at(after_begin);
    assert!(f.publisher.validated_pong(sequence).is_err());
    f.assert_failed();
}

#[test]
fn valid_pong_cannot_cross_original_credit_deadline() {
    let mut f = Fixture::new();
    f.ready();
    f.at(100);
    let credit = f.publisher.begin_credit().unwrap();
    let credit_end = 100 + TRANSACTION_MS;
    f.at(200);
    let ping = f.ping();
    f.at(1000);
    f.publisher.validated_pong(ping).unwrap();
    assert_eq!(f.publisher.health_until, 1000 + HEALTH_MS);
    assert_eq!(f.expiry(), credit_end);
    f.at(credit_end);
    assert!(f
        .publisher
        .successful_terminal(credit, SuccessfulTerminal::FrameSubmitted)
        .is_err());
    f.assert_failed();
}

#[test]
fn completed_credit_can_restore_only_existing_health_not_now_plus_health() {
    let mut f = Fixture::new();
    f.ready();
    f.at(100);
    let credit = f.publisher.begin_credit().unwrap();
    assert_eq!(f.expiry(), 100 + TRANSACTION_MS);
    f.at(1000);
    f.publisher
        .successful_terminal(credit, SuccessfulTerminal::FrameSubmitted)
        .unwrap();
    assert_eq!(f.expiry(), HEALTH_MS);
    assert_ne!(f.expiry(), 1000 + HEALTH_MS);
    f.at(HEALTH_MS);
    assert!(f.watch.expired());
    assert!(f.publisher.begin_credit().is_err());
    f.assert_failed();
}

#[test]
fn late_completed_credit_cannot_revive_earlier_health_expiry() {
    let mut f = Fixture::new();
    f.ready();
    f.at(2500);
    let credit = f.publisher.begin_credit().unwrap();
    assert_eq!(f.expiry(), HEALTH_MS);
    f.at(HEALTH_MS);
    assert!(f
        .publisher
        .successful_terminal(credit, SuccessfulTerminal::FrameSubmitted)
        .is_err());
    f.assert_failed();
}

#[test]
fn duplicate_begin_and_wrong_credit_completion_are_terminal() {
    for duplicate_ping in [false, true] {
        let mut f = Fixture::new();
        f.ready();
        if duplicate_ping {
            f.publisher.begin_ping().unwrap();
            assert!(f.publisher.begin_ping().is_err());
        } else {
            f.publisher.begin_credit().unwrap();
            assert!(f.publisher.begin_credit().is_err());
        }
        f.assert_failed();
    }
    let mut wrong = Fixture::new();
    wrong.ready();
    let credit = wrong.publisher.begin_credit().unwrap();
    assert!(wrong
        .publisher
        .successful_terminal(credit + 1, SuccessfulTerminal::FrameSubmitted)
        .is_err());
    wrong.assert_failed();
}

#[test]
fn ping_queue_must_match_and_cannot_be_repeated() {
    for repeat in [false, true] {
        let mut f = Fixture::new();
        f.ready();
        let ping = f.publisher.begin_ping().unwrap();
        if repeat {
            f.publisher.ping_queued(ping).unwrap();
            assert!(f.publisher.ping_queued(ping).is_err());
        } else {
            assert!(f.publisher.ping_queued(ping + 1).is_err());
        }
        f.assert_failed();
    }
}

#[test]
fn request_sequence_and_deadline_overflow_fail_closed() {
    for ping in [false, true] {
        let mut f = Fixture::new();
        f.ready();
        if ping {
            f.publisher.last_ping = u64::MAX;
            assert!(f.publisher.begin_ping().is_err());
        } else {
            f.publisher.last_credit = u64::MAX;
            assert!(f.publisher.begin_credit().is_err());
        }
        f.assert_failed();
    }
    let mut tick = Fixture::new();
    // Test-only clock and expiry seam isolates checked_add overflow. No such
    // arbitrary tick/deadline input exists in ordinary product builds.
    tick.watch.mailbox.expires_ms.store(u64::MAX, SeqCst);
    tick.at(u64::MAX - 10);
    assert!(tick.publisher.validated_ready().is_err());
    tick.assert_failed();
}

#[test]
fn publisher_drop_revokes_original_capability_and_owner_mailbox() {
    let (authority, _binding) = CaptureAuthority::pair();
    let (watch, publisher) = live_pair(authority.clone());
    assert!(authority.is_current());
    assert!(!watch.expired());
    drop(publisher);
    assert!(!authority.is_current());
    assert!(watch.expired());
    assert_eq!(watch.mailbox.expires_ms.load(SeqCst), 0);
}

#[test]
fn original_revocation_cannot_be_renewed_by_a_fresh_pong() {
    let mut f = Fixture::new();
    f.ready();
    let ping = f.ping();
    f.authority.invalidate();
    assert!(f.publisher.validated_pong(ping).is_err());
    f.assert_failed();
}

#[test]
fn owner_observed_expiry_is_terminal_for_late_publisher() {
    let mut f = Fixture::new();
    f.ready();
    let ping = f.ping();
    f.at(TRANSACTION_MS);
    assert!(f.watch.expired());
    assert_eq!(f.expiry(), 0);
    f.at(100); // no time rollback or delayed callback can revive terminal latch
    assert!(f.publisher.validated_pong(ping).is_err());
    f.assert_failed();
}

#[test]
fn static_paused_no_credit_session_can_remain_live_beyond_ten_seconds() {
    let mut f = Fixture::new();
    f.ready();
    for second in 1..=30 {
        f.at(second * 1000);
        assert!(!f.watch.expired());
        let ping = f.ping();
        f.at(second * 1000 + 100);
        f.publisher.validated_pong(ping).unwrap();
        assert!(!f.watch.expired());
        assert!(f.authority.is_current());
        assert!(f.publisher.credit.is_none());
    }
    assert!(f.expiry() > STARTUP_MS * 3);
}

#[test]
fn empty_terminal_removes_only_credit_cap_without_feeding_health() {
    let mut f = Fixture::new();
    f.ready();
    f.at(100);
    let credit = f.publisher.begin_credit().unwrap();
    f.at(200);
    f.publisher
        .successful_terminal(credit, SuccessfulTerminal::EmptyDisarmed)
        .unwrap();
    assert_eq!(f.expiry(), HEALTH_MS);
    assert!(!f.publisher.ping_pending());
    assert!(f.publisher.ensure_current().is_ok());
    assert_eq!(f.expiry(), HEALTH_MS);
    // Model tests only the policy transition, not native disarm or raw cancel.
    f.at(HEALTH_MS);
    assert!(f.publisher.ensure_current().is_err());
    f.assert_failed();
}
#[test]
fn private_inspection_is_not_a_health_feed_and_ping_state_is_correlation_only() {
    let mut f = Fixture::new();
    f.ready();
    f.at(100);
    let ping = f.publisher.begin_ping().unwrap();
    assert!(f.publisher.ping_pending());
    let expiry = f.expiry();
    f.at(200);
    assert!(f.publisher.ensure_current().is_ok());
    assert_eq!(f.expiry(), expiry);
    f.publisher.ping_queued(ping).unwrap();
    f.at(300);
    f.publisher.validated_pong(ping).unwrap();
    assert!(!f.publisher.ping_pending());
    assert_eq!(f.expiry(), 300 + HEALTH_MS);
}
