use super::super::production_pixel_codec::{Format, Layout};
use super::*;
fn nz(n: u64) -> NonZeroU64 {
    NonZeroU64::new(n).unwrap()
}
fn identity() -> Identity {
    Identity::new(13, 17).unwrap()
}
fn empty() -> Record {
    Record::NoFrame {
        request: nz(19),
        generation: nz(1),
        dequeued: 23,
        queued: 23,
        errors: 0,
    }
}
fn set64(bytes: &mut [u8; 64], offset: usize, n: u64) {
    bytes[offset..offset + 8].copy_from_slice(&n.to_be_bytes());
}
fn old_records() -> Vec<v1::Record> {
    let accepted = v1::Negotiated::new(
        v1::Nodes::new(7, 9).unwrap(),
        Layout::new(257, 131, Format::Rgbx).unwrap(),
    );
    vec![
        v1::Record::Hello(accepted.nodes()),
        v1::Record::Format {
            generation: nz(1),
            accepted,
        },
        v1::Record::FormatAccepted {
            generation: nz(1),
            accepted,
        },
        v1::Record::Ready {
            generation: nz(1),
            accepted,
        },
        v1::Record::Credit {
            request: nz(19),
            generation: nz(1),
            frame_bytes: accepted.layout().bytes() as u32,
        },
        v1::Record::Ping {
            sequence: nz(1),
            generation: nz(1),
        },
        v1::Record::Pong {
            sequence: nz(1),
            generation: nz(1),
        },
        v1::Record::Stop {
            sequence: nz(1),
            reason: v1::StopReason::User,
        },
        v1::Record::Stopped {
            sequence: nz(1),
            generation: nz(1),
            dequeued: 0,
            queued: 0,
            errors: 0,
        },
        v1::Record::Failure {
            sequence: 0,
            reason: v1::FailureReason::Native,
            stage: v1::Stage::Data,
        },
    ]
}
#[test]
fn noframe_has_exact_kind_request_generation_counters_and_direction() {
    let record = empty();
    let bytes = encode(identity(), record).unwrap();
    assert_eq!(&bytes[..8], b"LXCT\0\x02\0\x0b");
    assert_eq!(
        (
            get64(&bytes, 24),
            get64(&bytes, 32),
            get64(&bytes, 40),
            get64(&bytes, 48)
        ),
        (19, 1, 23, 23)
    );
    assert_eq!(&bytes[56..], [0; 8]);
    assert_eq!(decode(&bytes, identity(), Direction::ToParent), Ok(record));
    assert_eq!(
        decode(&bytes, identity(), Direction::ToHelper),
        Err(Error::Direction)
    );
}
#[test]
fn all_ten_existing_record_semantics_reused_with_only_version_and_hello_caps_changed() {
    for old in old_records() {
        let record = Record::Existing(old);
        let bytes = encode(identity(), record).unwrap();
        assert_eq!(decode(&bytes, identity(), old.direction()), Ok(record));
        let mut expected = v1::encode(identity(), old).unwrap();
        expected[4..6].copy_from_slice(&2u16.to_be_bytes());
        if matches!(old, v1::Record::Hello(_)) {
            expected[48..52].copy_from_slice(&7u32.to_be_bytes());
        }
        assert_eq!(bytes, expected);
    }
}
#[test]
fn versions_do_not_downgrade_and_v2_hello_requires_exact_caps7() {
    for old in old_records() {
        let v1bytes = v1::encode(identity(), old).unwrap();
        assert_eq!(
            decode(&v1bytes, identity(), old.direction()),
            Err(Error::Header)
        );
        let v2bytes = encode(identity(), Record::Existing(old)).unwrap();
        assert_eq!(
            v1::decode(&v2bytes, identity(), old.direction()),
            Err(Error::Header)
        );
    }
    let record = Record::Existing(old_records()[0]);
    let bytes = encode(identity(), record).unwrap();
    for caps in [0u32, 1, 3, 5, 15, u32::MAX] {
        let mut bad = bytes;
        bad[48..52].copy_from_slice(&caps.to_be_bytes());
        assert_eq!(
            decode(&bad, identity(), Direction::ToParent),
            Err(Error::Header)
        );
    }
}
#[test]
fn noframe_zero_foreign_ids_sequence_generation_and_reserved_bytes_fail() {
    let bytes = encode(identity(), empty()).unwrap();
    for offset in [8, 16] {
        let mut bad = bytes;
        set64(&mut bad, offset, 0);
        assert_eq!(
            decode(&bad, identity(), Direction::ToParent),
            Err(Error::Identity)
        );
    }
    for offset in [24, 32] {
        let mut bad = bytes;
        set64(&mut bad, offset, 0);
        assert_eq!(
            decode(&bad, identity(), Direction::ToParent),
            Err(Error::Sequence)
        );
    }
    assert_eq!(
        decode(&bytes, Identity::new(14, 17).unwrap(), Direction::ToParent),
        Err(Error::Identity)
    );
    assert_eq!(
        decode(&bytes, Identity::new(13, 18).unwrap(), Direction::ToParent),
        Err(Error::Identity)
    );
    for offset in 60..64 {
        let mut bad = bytes;
        bad[offset] = 1;
        assert_eq!(
            decode(&bad, identity(), Direction::ToParent),
            Err(Error::Header)
        );
    }
}
#[test]
fn noframe_queue_balance_and_zero_errors_required_but_not_native_disarm_proof() {
    for (d, q, e) in [(1, 0, 0), (0, 1, 0), (2, 2, 1)] {
        let record = Record::NoFrame {
            request: nz(1),
            generation: nz(1),
            dequeued: d,
            queued: q,
            errors: e,
        };
        assert_eq!(encode(identity(), record), Err(Error::Accounting));
    }
    let bytes = encode(identity(), empty()).unwrap();
    for offset in [40, 48, 56] {
        let mut bad = bytes;
        bad[offset + 3] ^= 1;
        assert_eq!(
            decode(&bad, identity(), Direction::ToParent),
            Err(Error::Accounting)
        );
    }
    for n in [0, u64::MAX] {
        let record = Record::NoFrame {
            request: nz(u64::MAX),
            generation: nz(u64::MAX),
            dequeued: n,
            queued: n,
            errors: 0,
        };
        assert_eq!(
            decode(
                &encode(identity(), record).unwrap(),
                identity(),
                Direction::ToParent
            ),
            Ok(record)
        );
    }
}
#[test]
fn noframe_exact_record_length_and_known_kind_required() {
    let bytes = encode(identity(), empty()).unwrap();
    for n in [0, 1, 32, 63] {
        assert_eq!(
            decode(&bytes[..n], identity(), Direction::ToParent),
            Err(Error::Length)
        );
    }
    let mut long = bytes.to_vec();
    long.push(0);
    assert_eq!(
        decode(&long, identity(), Direction::ToParent),
        Err(Error::Length)
    );
    for kind in [0u16, 12, u16::MAX] {
        let mut bad = bytes;
        bad[6..8].copy_from_slice(&kind.to_be_bytes());
        assert_eq!(
            decode(&bad, identity(), Direction::ToParent),
            Err(Error::Header)
        );
    }
}
#[test]
fn structural_decode_never_claims_phase_freshness_empty_native_or_cancel_success() {
    let bytes = encode(identity(), empty()).unwrap();
    // Deliberately stateless: these labels alone cannot verify no prior pixels,
    // true native disarm, pending request, original capabilities or raw cancel.
    assert_eq!(decode(&bytes, identity(), Direction::ToParent), Ok(empty()));
    assert_eq!(decode(&bytes, identity(), Direction::ToParent), Ok(empty()));
    // Driver must treat the second response as terminal and must not feed Pong
    // health, extend original pending expiry, or free a ticket on parser success.
}
