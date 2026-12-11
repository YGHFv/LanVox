// Include inside a test module of the actual pure codec projection.
use super::*;

fn nz(value: u64) -> NonZeroU64 {
    NonZeroU64::new(value).expect("nonzero test value")
}

fn controls() -> [Control; 9] {
    let summary = Summary {
        dequeued: 2,
        queued: 2,
        queue_errors: 0,
        copied: 2,
    };
    [
        Control::ContextReady,
        Control::ConnectStart(31),
        Control::InputStarted(37),
        Control::FormatReady(37),
        Control::Credit {
            request: nz(13),
            generation: nz(17),
        },
        Control::Quiesce,
        Control::Quiesced(summary),
        Control::FinalStop,
        Control::Finished(summary),
    ]
}

fn pixels() -> [u8; PIXEL_BYTES] {
    let mut pixels = [0; PIXEL_BYTES];
    for (index, pixel) in pixels.chunks_exact_mut(4).enumerate() {
        pixel.copy_from_slice(&[index as u8, (index >> 8) as u8, 73, 255]);
    }
    pixels
}

#[test]
fn nine_controls_roundtrip_and_header_identity() {
    for record in controls() {
        let bytes = encode_control(nz(7), nz(11), record).unwrap();
        assert_eq!(decode_control(&bytes, nz(7), nz(11)).unwrap(), record);
        assert!(decode_control(&bytes, nz(8), nz(11)).is_err());
        assert!(decode_control(&bytes, nz(7), nz(12)).is_err());
        // Every byte of magic/version, identity, and reserved header is exact.
        for offset in (0..6).chain(8..32) {
            let mut bad = bytes;
            bad[offset] ^= 1;
            assert!(
                decode_control(&bad, nz(7), nz(11)).is_err(),
                "{record:?} offset {offset}"
            );
        }
        for kind in [0u16, 10, u16::MAX] {
            let mut bad = bytes;
            bad[6..8].copy_from_slice(&kind.to_be_bytes());
            assert!(decode_control(&bad, nz(7), nz(11)).is_err());
        }
    }
}

#[test]
fn control_unused_bytes_are_canonical() {
    for record in controls() {
        let bytes = encode_control(nz(7), nz(11), record).unwrap();
        let unused: Vec<usize> = match record {
            Control::ContextReady | Control::Quiesce | Control::FinalStop => (32..64).collect(),
            Control::ConnectStart(_) | Control::InputStarted(_) => (32..48).chain(52..64).collect(),
            Control::FormatReady(_) => (32..48).collect(),
            Control::Credit { .. } => (48..64).collect(),
            Control::Quiesced(_) | Control::Finished(_) => Vec::new(),
        };
        for offset in unused {
            let mut bad = bytes;
            bad[offset] = 1;
            assert!(
                decode_control(&bad, nz(7), nz(11)).is_err(),
                "{record:?} offset {offset}"
            );
        }
    }
}

#[test]
fn zero_ids_invalid_nodes_and_format_layout_are_rejected() {
    for node in [0, u32::MAX] {
        for record in [
            Control::ConnectStart(node),
            Control::InputStarted(node),
            Control::FormatReady(node),
        ] {
            assert!(encode_control(nz(7), nz(11), record).is_err());
        }
        for record in [
            Control::ConnectStart(37),
            Control::InputStarted(37),
            Control::FormatReady(37),
        ] {
            let mut bytes = encode_control(nz(7), nz(11), record).unwrap();
            bytes[48..52].copy_from_slice(&node.to_be_bytes());
            assert!(decode_control(&bytes, nz(7), nz(11)).is_err());
        }
        assert!(encode_frame(nz(7), nz(11), nz(13), nz(17), node, &pixels()).is_err());
    }
    let credit = Control::Credit {
        request: nz(13),
        generation: nz(17),
    };
    for offset in [32, 40] {
        let mut bytes = encode_control(nz(7), nz(11), credit).unwrap();
        bytes[offset..offset + 8].fill(0);
        assert!(decode_control(&bytes, nz(7), nz(11)).is_err());
    }
    let format = encode_control(nz(7), nz(11), Control::FormatReady(37)).unwrap();
    for offset in 52..64 {
        let mut bad = format;
        bad[offset] ^= 1;
        assert!(decode_control(&bad, nz(7), nz(11)).is_err());
    }
}

#[test]
fn summary_mismatches_and_queue_errors_are_rejected() {
    for summary in [
        Summary {
            dequeued: 1,
            queued: 2,
            queue_errors: 0,
            copied: 2,
        },
        Summary {
            dequeued: 2,
            queued: 2,
            queue_errors: 0,
            copied: 1,
        },
        Summary {
            dequeued: 2,
            queued: 2,
            queue_errors: 1,
            copied: 2,
        },
    ] {
        for record in [Control::Quiesced(summary), Control::Finished(summary)] {
            assert!(encode_control(nz(7), nz(11), record).is_err());
        }
    }
    for record in [controls()[6], controls()[8]] {
        let bytes = encode_control(nz(7), nz(11), record).unwrap();
        for offset in [39, 47, 55, 63] {
            let mut bad = bytes;
            bad[offset] ^= 1;
            assert!(decode_control(&bad, nz(7), nz(11)).is_err());
        }
    }
    // Codec summaries allow zero: exact actual frame counts belong to the driver.
    let zero = Summary {
        dequeued: 0,
        queued: 0,
        queue_errors: 0,
        copied: 0,
    };
    let bytes = encode_control(nz(7), nz(11), Control::Finished(zero)).unwrap();
    assert_eq!(
        decode_control(&bytes, nz(7), nz(11)).unwrap(),
        Control::Finished(zero)
    );
}

#[test]
fn frame_roundtrip_borrows_original_owned_packet() {
    let pixels = pixels();
    let bytes = encode_frame(nz(7), nz(11), nz(13), nz(17), 37, &pixels).unwrap();
    let frame = decode_frame(&bytes, nz(7), nz(11)).unwrap();
    assert_eq!(frame.request, nz(13));
    assert_eq!(frame.generation, nz(17));
    assert_eq!(frame.node, 37);
    assert_eq!(*frame.pixels, pixels);
    assert_eq!(frame.pixels.as_ptr(), bytes[CONTROL_BYTES..].as_ptr());
    assert!(decode_frame(&bytes, nz(8), nz(11)).is_err());
    assert!(decode_frame(&bytes, nz(7), nz(12)).is_err());
    let header: &[u8; CONTROL_BYTES] = bytes[..CONTROL_BYTES].try_into().unwrap();
    assert!(decode_control(header, nz(7), nz(11)).is_err());
}

#[test]
fn frame_header_zero_ids_nodes_and_layout_are_rejected() {
    let bytes = encode_frame(nz(7), nz(11), nz(13), nz(17), 37, &pixels()).unwrap();
    for offset in (0..32).chain(52..64) {
        let mut bad = bytes;
        bad[offset] ^= 1;
        assert!(
            decode_frame(&bad, nz(7), nz(11)).is_err(),
            "offset {offset}"
        );
    }
    for offset in [32, 40] {
        let mut bad = bytes;
        bad[offset..offset + 8].fill(0);
        assert!(decode_frame(&bad, nz(7), nz(11)).is_err());
    }
    for node in [0u32, u32::MAX] {
        let mut bad = bytes;
        bad[48..52].copy_from_slice(&node.to_be_bytes());
        assert!(decode_frame(&bad, nz(7), nz(11)).is_err());
    }
    for record in controls() {
        let mut bad = bytes;
        bad[..CONTROL_BYTES].copy_from_slice(&encode_control(nz(7), nz(11), record).unwrap());
        assert!(decode_frame(&bad, nz(7), nz(11)).is_err());
    }
}

#[test]
fn every_bgrx_filler_byte_is_validated_on_encode_and_decode() {
    let pixels = pixels();
    let bytes = encode_frame(nz(7), nz(11), nz(13), nz(17), 37, &pixels).unwrap();
    for offset in (3..PIXEL_BYTES).step_by(4) {
        for filler in [0, 254] {
            let mut bad_pixels = pixels;
            bad_pixels[offset] = filler;
            assert!(encode_frame(nz(7), nz(11), nz(13), nz(17), 37, &bad_pixels).is_err());
            let mut bad_frame = bytes;
            bad_frame[CONTROL_BYTES + offset] = filler;
            assert!(decode_frame(&bad_frame, nz(7), nz(11)).is_err());
        }
    }
    // RGB channels are structurally unconstrained; the actual source-pattern
    // and increasing frame ordinal checks are deliberately not simulated here.
    let mut changed = pixels;
    changed[0] ^= 1;
    assert!(encode_frame(nz(7), nz(11), nz(13), nz(17), 37, &changed).is_ok());
}
