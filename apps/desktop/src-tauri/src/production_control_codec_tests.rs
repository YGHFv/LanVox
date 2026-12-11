use super::super::production_pixel_codec::{Assembly, Chunks, Credit};
use super::*;
fn nz(value: u64) -> NonZeroU64 {
    NonZeroU64::new(value).unwrap()
}
fn identity() -> Identity {
    Identity::new(71, 83).unwrap()
}
fn accepted() -> Negotiated {
    Negotiated::new(
        Nodes::new(7, 9).unwrap(),
        Layout::new(257, 131, Format::Bgrx).unwrap(),
    )
}
fn records() -> Vec<Record> {
    let accepted = accepted();
    vec![
        Record::Hello(accepted.nodes()),
        Record::Format {
            generation: nz(1),
            accepted,
        },
        Record::FormatAccepted {
            generation: nz(1),
            accepted,
        },
        Record::Ready {
            generation: nz(1),
            accepted,
        },
        Record::Credit {
            request: nz(19),
            generation: nz(1),
            frame_bytes: accepted.layout().bytes() as u32,
        },
        Record::Ping {
            sequence: nz(23),
            generation: nz(1),
        },
        Record::Pong {
            sequence: nz(23),
            generation: nz(1),
        },
        Record::Stop {
            sequence: nz(29),
            reason: StopReason::User,
        },
        Record::Stopped {
            sequence: nz(29),
            generation: nz(1),
            dequeued: 13,
            queued: 13,
            errors: 0,
        },
        Record::Failure {
            sequence: 0,
            reason: FailureReason::Native,
            stage: Stage::Data,
        },
    ]
}
#[test]
fn all_ten_records_roundtrip_exact_fields_and_expected_directions() {
    for (index, record) in records().into_iter().enumerate() {
        let bytes = encode(identity(), record).unwrap();
        assert_eq!(bytes.len(), 64);
        assert_eq!(&bytes[..4], b"LXCT");
        assert_eq!(
            u16::from_be_bytes(bytes[6..8].try_into().unwrap()),
            index as u16 + 1
        );
        assert_eq!(decode(&bytes, identity(), record.direction()), Ok(record));
        let wrong = if record.direction() == Direction::ToParent {
            Direction::ToHelper
        } else {
            Direction::ToParent
        };
        assert_eq!(decode(&bytes, identity(), wrong), Err(Error::Direction));
    }
}
#[test]
fn all_unused_payload_bytes_are_canonical_zero() {
    for record in records() {
        let bytes = encode(identity(), record).unwrap();
        let start = match record {
            Record::Hello(_) => 52,
            Record::Format { .. } | Record::FormatAccepted { .. } | Record::Ready { .. } => 60,
            Record::Credit { .. } => 44,
            Record::Ping { .. } | Record::Pong { .. } => 40,
            Record::Stop { .. } => 36,
            Record::Stopped { .. } => 60,
            Record::Failure { .. } => 40,
        };
        for offset in start..64 {
            assert_eq!(bytes[offset], 0);
            let mut bad = bytes;
            bad[offset] = 1;
            assert!(
                decode(&bad, identity(), record.direction()).is_err(),
                "kind{} offset{}",
                record.kind(),
                offset
            );
        }
    }
}
#[test]
fn exact_record_boundary_magic_version_kind_and_identity_are_required() {
    let record = records()[0];
    let bytes = encode(identity(), record).unwrap();
    for short in [0, 1, 31, 63] {
        assert_eq!(
            decode(&bytes[..short], identity(), record.direction()),
            Err(Error::Length)
        );
    }
    let mut long = bytes.to_vec();
    long.push(0);
    assert_eq!(
        decode(&long, identity(), record.direction()),
        Err(Error::Length)
    );
    for offset in 0..8 {
        let mut bad = bytes;
        bad[offset] ^= 0x80;
        assert!(decode(&bad, identity(), record.direction()).is_err());
    }
    for offset in [8, 16] {
        let mut bad = bytes;
        bad[offset..offset + 8].fill(0);
        assert_eq!(
            decode(&bad, identity(), record.direction()),
            Err(Error::Identity)
        );
    }
    assert_eq!(
        decode(&bytes, Identity::new(72, 83).unwrap(), record.direction()),
        Err(Error::Identity)
    );
    assert_eq!(
        decode(&bytes, Identity::new(71, 84).unwrap(), record.direction()),
        Err(Error::Identity)
    );
    assert_eq!(Identity::new(0, 1), Err(Error::Identity));
    assert_eq!(Identity::new(1, 0), Err(Error::Identity));
}
#[test]
fn hello_requires_fixed_limits_known_caps_distinct_real_node_ids_and_zero_sequence() {
    let hello = Record::Hello(Nodes::new(1, 2).unwrap());
    let bytes = encode(identity(), hello).unwrap();
    assert_eq!(u32_at(&bytes, 40), 65536);
    assert_eq!(u32_at(&bytes, 44), 33177600);
    assert_eq!(u32_at(&bytes, 48), 3);
    for (offset, value) in [
        (40, 65472),
        (40, 0),
        (44, 33177604),
        (44, u32::MAX),
        (48, 0),
        (48, 1),
        (48, 7),
        (32, 0),
        (32, u32::MAX),
        (36, 0),
        (36, u32::MAX),
        (36, 1),
    ] {
        let mut bad = bytes;
        put32(&mut bad, offset, value);
        assert!(decode(&bad, identity(), Direction::ToParent).is_err());
    }
    let mut bad = bytes;
    put64(&mut bad, 24, 1);
    assert_eq!(
        decode(&bad, identity(), Direction::ToParent),
        Err(Error::Sequence)
    );
    for (a, b) in [(0, 1), (1, 0), (1, 1), (u32::MAX, 1), (1, u32::MAX)] {
        assert_eq!(Nodes::new(a, b), Err(Error::Nodes));
    }
}
#[test]
fn format_accepted_and_ready_reuse_exact_lxfp_layout_rules() {
    for format in [Format::Bgrx, Format::Rgbx] {
        let accepted = Negotiated::new(
            Nodes::new(7, 9).unwrap(),
            Layout::new(3840, 2160, format).unwrap(),
        );
        for record in [
            Record::Format {
                generation: nz(1),
                accepted,
            },
            Record::FormatAccepted {
                generation: nz(1),
                accepted,
            },
            Record::Ready {
                generation: nz(1),
                accepted,
            },
        ] {
            let bytes = encode(identity(), record).unwrap();
            assert_eq!(decode(&bytes, identity(), record.direction()), Ok(record));
            for (offset, value) in [
                (40, 0),
                (44, 0),
                (40, 8193),
                (44, u32::MAX),
                (48, 1),
                (56, u32::MAX),
                (52, 3),
            ] {
                let mut bad = bytes;
                put32(&mut bad, offset, value);
                assert!(decode(&bad, identity(), record.direction()).is_err());
            }
        }
    }
}
#[test]
fn nonzero_sequences_and_generations_are_structural_not_freshness_proofs() {
    for record in records()
        .into_iter()
        .filter(|r| !matches!(r, Record::Hello(_) | Record::Failure { .. }))
    {
        let bytes = encode(identity(), record).unwrap();
        let mut bad = bytes;
        put64(&mut bad, 24, 0);
        assert_eq!(
            decode(&bad, identity(), record.direction()),
            Err(Error::Sequence)
        );
        if matches!(
            record,
            Record::Credit { .. }
                | Record::Ping { .. }
                | Record::Pong { .. }
                | Record::Stopped { .. }
        ) {
            let mut bad = bytes;
            put64(&mut bad, 32, 0);
            assert_eq!(
                decode(&bad, identity(), record.direction()),
                Err(Error::Sequence)
            );
        }
    }
    let pong = Record::Pong {
        sequence: nz(u64::MAX),
        generation: nz(u64::MAX),
    };
    let bytes = encode(identity(), pong).unwrap();
    assert_eq!(decode(&bytes, identity(), Direction::ToParent), Ok(pong));
    // Structural parser is stateless. Actual driver must reject duplicates and
    // late/noninitial generation, with original expiry/capability checks.
    assert_eq!(decode(&bytes, identity(), Direction::ToParent), Ok(pong));
}
#[test]
fn credit_lengths_are_checked_without_pixel_allocation() {
    for length in [0, 1, 3, 33177604, u32::MAX] {
        let record = Record::Credit {
            request: nz(1),
            generation: nz(1),
            frame_bytes: length,
        };
        assert_eq!(encode(identity(), record), Err(Error::Bounds));
        let mut bytes = encode(identity(), records()[4]).unwrap();
        put32(&mut bytes, 40, length);
        assert_eq!(
            decode(&bytes, identity(), Direction::ToHelper),
            Err(Error::Bounds)
        );
    }
    for length in [4, 33177600] {
        let record = Record::Credit {
            request: nz(1),
            generation: nz(1),
            frame_bytes: length,
        };
        assert_eq!(
            decode(
                &encode(identity(), record).unwrap(),
                identity(),
                Direction::ToHelper
            ),
            Ok(record)
        );
    }
}
#[test]
fn stopped_requires_balanced_zero_error_queue_accounting_but_is_not_wait() {
    for (dequeued, queued, errors) in [(1, 0, 0), (0, 1, 0), (3, 3, 1)] {
        let record = Record::Stopped {
            sequence: nz(1),
            generation: nz(1),
            dequeued,
            queued,
            errors,
        };
        assert_eq!(encode(identity(), record), Err(Error::Accounting));
    }
    for n in [0, u64::MAX] {
        let record = Record::Stopped {
            sequence: nz(1),
            generation: nz(1),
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
    let record = records()[8];
    let mut bytes = encode(identity(), record).unwrap();
    put32(&mut bytes, 56, 1);
    assert_eq!(
        decode(&bytes, identity(), Direction::ToParent),
        Err(Error::Accounting)
    );
}
#[test]
fn all_defined_reason_and_stage_codes_roundtrip_unknowns_fail() {
    for reason in [
        StopReason::User,
        StopReason::ContextChanged,
        StopReason::AppShutdown,
    ] {
        let record = Record::Stop {
            sequence: nz(1),
            reason,
        };
        assert_eq!(
            decode(
                &encode(identity(), record).unwrap(),
                identity(),
                Direction::ToHelper
            ),
            Ok(record)
        );
    }
    for reason in [
        FailureReason::Protocol,
        FailureReason::Unsupported,
        FailureReason::Native,
        FailureReason::Deadline,
        FailureReason::ParentGone,
        FailureReason::Internal,
    ] {
        for stage in [
            Stage::Control,
            Stage::Import,
            Stage::Native,
            Stage::Format,
            Stage::Data,
            Stage::Teardown,
        ] {
            for sequence in [0, u64::MAX] {
                let record = Record::Failure {
                    sequence,
                    reason,
                    stage,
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
    }
    for (record, offset, value) in [
        (records()[7], 32, 0),
        (records()[7], 32, 4),
        (records()[9], 32, 0),
        (records()[9], 32, 7),
        (records()[9], 36, 0),
        (records()[9], 36, u32::MAX),
    ] {
        let mut bytes = encode(identity(), record).unwrap();
        put32(&mut bytes, offset, value);
        assert_eq!(
            decode(&bytes, identity(), record.direction()),
            Err(Error::Code)
        );
    }
}
#[test]
fn real_control_to_data_identity_and_layout_complete_same_owned_frame() {
    let accepted = accepted();
    let format = Record::Format {
        generation: nz(1),
        accepted,
    };
    let parsed = decode(
        &encode(identity(), format).unwrap(),
        identity(),
        Direction::ToParent,
    )
    .unwrap();
    let Record::Format {
        generation,
        accepted,
    } = parsed
    else {
        panic!("format required")
    };
    let control = Record::Credit {
        request: nz(19),
        generation,
        frame_bytes: accepted.layout().bytes() as u32,
    };
    let Record::Credit {
        request,
        generation,
        frame_bytes,
    } = decode(
        &encode(identity(), control).unwrap(),
        identity(),
        Direction::ToHelper,
    )
    .unwrap()
    else {
        panic!("credit required")
    };
    assert_eq!(frame_bytes as usize, accepted.layout().bytes());
    let labels = Credit::new(
        identity().operation(),
        identity().epoch(),
        request.get(),
        generation.get(),
    )
    .unwrap();
    let pixels: Vec<u8> = (0..accepted.layout().bytes())
        .map(|n| (n % 251) as u8)
        .collect();
    assert!(pixels.len() > 65536);
    let mut assembly = Assembly::new(labels, accepted.layout()).unwrap();
    let mut completed = None;
    for chunk in Chunks::new(labels, accepted.layout(), &pixels).unwrap() {
        let mut bytes = chunk.header().to_vec();
        bytes.extend_from_slice(chunk.payload());
        completed = assembly.push(&bytes).unwrap();
    }
    let frame = completed.unwrap();
    assert_eq!(frame.pixels(), pixels);
    assert_eq!(frame.credit(), labels);
    assert_eq!(frame.layout(), accepted.layout());
}
#[test]
fn control_and_data_magic_cannot_be_cross_decoded() {
    let layout = Layout::new(1, 1, Format::Bgrx).unwrap();
    let pixels = [0; 4];
    let chunk = Chunks::new(Credit::new(71, 83, 1, 1).unwrap(), layout, &pixels)
        .unwrap()
        .next()
        .unwrap();
    assert_eq!(
        decode(chunk.header(), identity(), Direction::ToParent),
        Err(Error::Header)
    );
    let control = encode(identity(), records()[0]).unwrap();
    let mut assembly = Assembly::new(Credit::new(71, 83, 1, 1).unwrap(), layout).unwrap();
    assert!(assembly.push(&control).is_err());
}
