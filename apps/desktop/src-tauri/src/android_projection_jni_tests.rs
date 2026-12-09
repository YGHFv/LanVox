use super::*;
use std::sync::Mutex;

fn operation() -> ProjectionOperation {
    ProjectionOperation::parse("a".repeat(32)).unwrap()
}

#[test]
fn opaque_operation_rejects_noncanonical_ascii_and_unicode() {
    assert_eq!(operation().as_str(), "a".repeat(32));
    for raw in [
        "A".repeat(32),
        "g".repeat(32),
        "a".repeat(31),
        "a".repeat(33),
        "é".repeat(16),
        "\0".repeat(32),
        format!(" {}", "a".repeat(31)),
    ] {
        assert_eq!(ProjectionOperation::parse(raw), Err(BridgeFault::Malformed));
    }
    assert!(ProjectionOperation::parse("0123456789abcdef0123456789abcdef".to_owned()).is_ok());
}

#[test]
fn signed_ids_fail_closed_without_wrap_or_zero() {
    for raw in [jlong::MIN, -1, 0] {
        assert!(positive(raw).is_err())
    }
    assert_eq!(positive(jlong::MAX), Ok(jlong::MAX as u64));
    assert_eq!(signed_id(None), Ok(0));
    assert_eq!(signed_id(Some(jlong::MAX as u64)), Ok(jlong::MAX));
    assert!(signed_id(Some(0)).is_err());
    assert!(signed_id(Some(jlong::MAX as u64 + 1)).is_err());
}

#[test]
fn direct_layout_accepts_offset_padding_and_no_last_row_padding() {
    let (layout, length) = checked_layout(2, 2, 16, 4, 3, 27, 64, 1).unwrap();
    assert_eq!(
        layout.size,
        CaptureSize {
            width: 2,
            height: 2
        }
    );
    assert_eq!(layout.offset, 3);
    assert_eq!(layout.row_stride, 16);
    assert_eq!(layout.pixel_stride, 4);
    assert_eq!(length, 27); // 3offset +16firstrow +8finalrow, no trailing8padding
    assert!(checked_layout(2, 2, 16, 4, 3, 26, 64, 1).is_err());
    // Actual backing allocation may be large; only bounded checked prefix borrowed.
    assert!(checked_layout(2, 2, 16, 4, 3, 27, usize::MAX, 1).is_ok());
}

#[test]
fn direct_layout_validates_limit_capacity_offset_and_stride_before_borrow() {
    for offset in [-1, 65] {
        assert!(checked_layout(2, 2, 8, 4, offset, 64, 64, 1).is_err())
    }
    for limit in [-1, 15, 65] {
        assert!(checked_layout(2, 2, 8, 4, 0, limit, 64, 1).is_err())
    }
    for stride in [-1, 0, 7, jint::MAX] {
        assert!(checked_layout(2, 2, stride, 4, 0, 64, 64, 1).is_err());
    }
    for pixel in [-1, 0, 3, 5, jint::MAX] {
        assert!(checked_layout(2, 2, 8, pixel, 0, 64, 64, 1).is_err());
    }
    assert!(checked_layout(2, 2, 8, 4, 0, 64, 64, 2).is_err());
    assert!(checked_layout(2, 2, 8, 4, 0, 64, 0, 1).is_err());
}

#[test]
fn checked_geometry_rejects_zero_huge_area_and_strict_native_bounds() {
    for (width, height) in [
        (0, 1),
        (1, 0),
        (-1, 1),
        (1281, 1),
        (1, 1281),
        (1280, 1280),
        (jint::MAX, jint::MAX),
    ] {
        assert!(size(width, height).is_err());
    }
    assert_eq!(size(1280, 720), Ok((1280, 720)));
    assert_eq!(size(720, 1280), Ok((720, 1280)));
}

#[test]
fn sane_borrow_span_allows_padding_up_to_64mib_but_never_unbounded_slice() {
    let max = MAX_DIRECT_SPAN as jint;
    assert!(checked_layout(1, 2, max - 4, 4, 0, max, MAX_DIRECT_SPAN, 1).is_ok());
    assert!(checked_layout(1, 2, max - 3, 4, 0, max, MAX_DIRECT_SPAN, 1).is_err());
    assert!(checked_layout(1, 1, 4, 4, 0, max + 1, MAX_DIRECT_SPAN + 1, 1).is_err());
    assert!(checked_layout(1, 1280, max, 4, 0, max, MAX_DIRECT_SPAN, 1).is_err());
    assert!(checked_layout(1280, 720, 5120, 4, 0, 3_686_400, 3_686_400, 1).is_ok());
}

struct FakeAdapter {
    calls: Mutex<Vec<String>>,
    panic_revoke: bool,
    panic_drop: bool,
}

impl ProjectionJniAdapter for FakeAdapter {
    fn operation_current(&self, _op: &ProjectionOperation) -> Result<bool, BridgeFault> {
        Ok(false)
    }
    fn surface_ready(
        &self,
        _op: &ProjectionOperation,
        _gen: u64,
        _w: usize,
        _h: usize,
    ) -> Result<bool, BridgeFault> {
        Ok(false)
    }
    fn reserve_image(
        &self,
        _op: &ProjectionOperation,
        _gen: u64,
    ) -> Result<Option<u64>, BridgeFault> {
        Ok(None)
    }
    fn consume_image(
        &self,
        _op: &ProjectionOperation,
        _gen: u64,
        _ticket: u64,
    ) -> Result<Option<AndroidImageTicket>, BridgeFault> {
        Ok(None)
    }
    fn submit_image(
        &self,
        _op: &ProjectionOperation,
        _ticket: AndroidImageTicket,
        _layout: AndroidRgbaLayout,
        _bytes: &[u8],
        _ts: u64,
    ) -> Result<bool, BridgeFault> {
        Ok(false)
    }
    fn drop_image(&self, op: &ProjectionOperation, ticket: u64) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("drop:{}:{ticket}", op.as_str()));
        assert!(!self.panic_drop, "injected cleanup drop panic");
    }
    fn begin_resize(
        &self,
        _op: &ProjectionOperation,
        _gen: u64,
    ) -> Result<Option<u64>, BridgeFault> {
        Ok(None)
    }
    fn revoke(&self, op: &ProjectionOperation, reason: jint) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("revoke:{}:{reason}", op.as_str()));
        assert!(!self.panic_revoke, "injected retirement panic");
    }
    fn owner_closed(&self, _op: &ProjectionOperation) -> Result<(), BridgeFault> {
        Ok(())
    }
}

#[test]
fn boundary_cleanup_retires_original_first_and_drops_only_exact_nonce() {
    let adapter = Arc::new(FakeAdapter {
        calls: Mutex::new(Vec::new()),
        panic_revoke: false,
        panic_drop: false,
    });
    let call = CallContext {
        operation: Some(operation()),
        adapter: Some(adapter.clone()),
        ticket: Some(17),
    };
    call.fail_closed(BridgeFault::Malformed);
    assert_eq!(
        *adapter.calls.lock().unwrap(),
        vec![
            format!("revoke:{}:6", "a".repeat(32)),
            format!("drop:{}:17", "a".repeat(32))
        ]
    );
}

#[test]
fn independent_cleanup_panics_cannot_skip_other_cleanup_or_escape_boundary() {
    for (panic_revoke, panic_drop) in [(true, false), (false, true), (true, true)] {
        let adapter = Arc::new(FakeAdapter {
            calls: Mutex::new(Vec::new()),
            panic_revoke,
            panic_drop,
        });
        let call = CallContext {
            operation: Some(operation()),
            adapter: Some(adapter.clone()),
            ticket: Some(19),
        };
        assert!(no_unwind(|| call.fail_closed(BridgeFault::BoundaryFailure)).is_some());
        let calls = adapter.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].ends_with(":7"));
        assert!(calls[1].ends_with(":19"));
    }
}

#[test]
fn catching_payload_with_panicking_destructor_does_not_rethrow() {
    struct BadDrop;
    impl Drop for BadDrop {
        fn drop(&mut self) {
            panic!("must never run payload destructor")
        }
    }
    assert!(no_unwind(|| std::panic::panic_any(BadDrop)).is_none());
}
