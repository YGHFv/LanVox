//! Local deadline/state checks only; these are not actual native/custody proofs.
use super::*;
fn driver(now: Instant) -> Driver {
    // SAFETY: test uses actual immediate parent, no synthetic parent identity.
    Driver::new(
        Identity::new(91, 63).unwrap(),
        39,
        unsafe { libc::getppid() },
        now + Duration::from_secs(10),
    )
    .unwrap()
}
fn active(now: Instant) -> Active {
    Active {
        credit: Credit::new(91, 63, 29, 1).unwrap(),
        until: now + TWO_SECONDS,
        armed_at: now,
        baseline: Status::default(),
        offset: 0,
        staged: None,
        empty_pending: true,
    }
}
#[test]
fn cli_labels_reject_noncanonical_and_overflowing_numbers() {
    for value in [
        "",
        "0",
        "01",
        "+1",
        "-1",
        " 1",
        "1 ",
        "1\n",
        "1.0",
        "18446744073709551616",
    ] {
        assert!(number(std::ffi::OsStr::new(value)).is_err(), "{value:?}");
    }
    assert_eq!(
        number(std::ffi::OsStr::new("18446744073709551615")).unwrap(),
        u64::MAX
    );
}
#[test]
fn pending_empty_holds_original_credit_and_deadline_until_actual_send_transition() {
    let now = Instant::now();
    let mut driver = driver(now);
    driver.phase = Phase::Running;
    driver.parent_until = Some(now + Duration::from_millis(900));
    driver.active = Some(active(now));
    driver.regular = Some(
        make(
            driver.identity,
            Record::NoFrame {
                request: NonZeroU64::new(29).unwrap(),
                generation: generation(),
                dequeued: 0,
                queued: 0,
                errors: 0,
            },
            After::Empty,
            now + Duration::from_millis(100),
            Some(now + TWO_SECONDS),
        )
        .unwrap(),
    );
    assert!(driver.budgets(now + Duration::from_millis(899)).is_ok());
    assert!(driver.active.is_some());
    assert_eq!(driver.active.as_ref().unwrap().until, now + TWO_SECONDS);
    assert!(driver.budgets(now + Duration::from_millis(900)).is_err());
    let original_health = driver.parent_until;
    driver.regular.take(); // Actual whole send is the only caller of sent().
    assert!(!driver
        .sent(After::Empty, now + Duration::from_millis(101))
        .unwrap());
    assert!(driver.active.is_none());
    assert_eq!(driver.parent_until, original_health);
}
#[test]
fn pending_control_retry_never_moves_original_send_cap() {
    let now = Instant::now();
    let mut driver = driver(now);
    driver.regular = Some(
        make(
            driver.identity,
            Record::Existing(v1::Record::Hello(Nodes::new(39, 41).unwrap())),
            After::Hello,
            now,
            None,
        )
        .unwrap(),
    );
    let first = driver.regular.as_ref().unwrap().until;
    assert!(driver.budgets(first - Duration::from_nanos(1)).is_ok());
    assert!(driver.budgets(first).is_err());
    assert_eq!(driver.regular.as_ref().unwrap().until, first);
}
#[test]
fn empty_terminal_rejects_any_staged_or_committed_pixel_progress() {
    let now = Instant::now();
    for staged in [false, true] {
        let mut driver = driver(now);
        let mut credit = active(now);
        if staged {
            credit.staged = Some(4);
        } else {
            credit.offset = 65472;
        }
        driver.active = Some(credit);
        assert!(driver.sent(After::Empty, now).is_err());
    }
}
