use super::*;

fn credit() -> Credit {
    Credit::new(9, 17, 25, 33).unwrap()
}
fn record(chunk: &Chunk<'_>) -> Vec<u8> {
    let mut bytes = chunk.header().to_vec();
    bytes.extend_from_slice(chunk.payload());
    assert_eq!(bytes.len(), chunk.record_len());
    assert_eq!(u32_at(&bytes, 60) as usize, chunk.payload().len());
    bytes
}
fn pixels(layout: Layout) -> Vec<u8> {
    // Arbitrary payload, including x filler values other than 255.
    (0..layout.bytes())
        .map(|n| ((n * 73 + n / 11 + 19) % 256) as u8)
        .collect()
}
fn failed_forever(mut assembly: Assembly, bad: &[u8], good: &[u8]) {
    assert!(assembly.push(bad).is_err());
    assert_eq!(assembly.phase, Phase::Failed);
    assert!(assembly.bytes.is_empty());
    assert_eq!(assembly.bytes.capacity(), 0);
    assert_eq!(assembly.push(good).unwrap_err(), Error::Terminal);
}

#[test]
fn layout_and_credit_require_checked_legal_limits() {
    for format in [Format::Bgrx, Format::Rgbx] {
        let layout = Layout::new(3840, 2160, format).unwrap();
        assert_eq!(layout.bytes() as u64, MAX_FRAME_BYTES);
        assert_eq!(layout.stride(), 15360);
        assert_eq!(
            (layout.width(), layout.height(), layout.format()),
            (3840, 2160, format)
        );
        assert!(Layout::new(8192, 1, format).is_ok());
        for (w, h) in [
            (0, 1),
            (1, 0),
            (8193, 1),
            (1, 8193),
            (3840, 2161),
            (8192, 8192),
            (u32::MAX, u32::MAX),
        ] {
            assert_eq!(Layout::new(w, h, format), Err(Error::Layout));
        }
    }
    for ids in [[0, 2, 3, 4], [1, 0, 3, 4], [1, 2, 0, 4], [1, 2, 3, 0]] {
        assert_eq!(
            Credit::new(ids[0], ids[1], ids[2], ids[3]),
            Err(Error::Identity)
        );
    }
    assert!(Credit::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX).is_ok());
}

#[test]
fn arbitrary_multichunk_frames_roundtrip_and_payloads_borrow_sender_storage() {
    for format in [Format::Bgrx, Format::Rgbx] {
        let layout = Layout::new(257, 131, format).unwrap();
        let source = pixels(layout);
        assert!(source.len() > MAX_RECORD_BYTES);
        let mut assembly = Assembly::new(credit(), layout).unwrap();
        let mut offset = 0;
        let mut complete = None;
        let mut chunks = Chunks::new(credit(), layout, &source).unwrap();
        assert_eq!(chunks.len(), source.len().div_ceil(MAX_PAYLOAD_BYTES));
        for chunk in chunks.by_ref() {
            assert_eq!(chunk.payload().as_ptr(), source[offset..].as_ptr());
            assert_eq!(u32_at(chunk.header(), 56) as usize, offset);
            assert!(chunk.record_len() <= MAX_RECORD_BYTES);
            offset += chunk.payload().len();
            let result = assembly.push(&record(&chunk)).unwrap();
            if offset == source.len() {
                complete = result;
            } else {
                assert!(result.is_none());
            }
        }
        assert!(chunks.next().is_none());
        assert_eq!(chunks.len(), 0);
        let frame = complete.unwrap();
        assert_eq!(frame.credit(), credit());
        assert_eq!(frame.layout(), layout);
        assert_eq!(frame.pixels(), source);
        assert_eq!(frame.into_pixels(), source);
        assert!(assembly.bytes.is_empty());
        assert_eq!(assembly.phase, Phase::Completed);
    }
}

#[test]
fn exact_payload_and_frame_boundary_sizes_roundtrip_without_empty_tail() {
    for (width, height, expected_count) in [
        (8183, 2, 1),
        (8184, 2, 1),
        (8185, 2, 2),
        (8192, 4, 3),
        (1, 1, 1),
    ] {
        let layout = Layout::new(width, height, Format::Bgrx).unwrap();
        let source = pixels(layout);
        let mut assembly = Assembly::new(credit(), layout).unwrap();
        let chunks = Chunks::new(credit(), layout, &source).unwrap();
        assert_eq!(chunks.len(), expected_count);
        let mut frame = None;
        for chunk in chunks {
            assert!(!chunk.payload().is_empty());
            frame = assembly.push(&record(&chunk)).unwrap();
        }
        assert_eq!(frame.unwrap().pixels(), source);
    }
}

#[test]
fn maximum_frame_uses_one_receiver_allocation_and_moves_it_on_completion() {
    let layout = Layout::new(3840, 2160, Format::Rgbx).unwrap();
    let source = vec![0; layout.bytes()]; // Non-255 x filler is legal.
    let mut assembly = Assembly::new(credit(), layout).unwrap();
    let original_pointer = assembly.bytes.as_ptr();
    assert_eq!(assembly.bytes.len() as u64, MAX_FRAME_BYTES);
    let mut frame = None;
    let chunks = Chunks::new(credit(), layout, &source).unwrap();
    assert_eq!(chunks.len(), 507);
    for chunk in chunks {
        assert!(chunk.payload().len() <= MAX_PAYLOAD_BYTES);
        frame = assembly.push(&record(&chunk)).unwrap();
    }
    let frame = frame.unwrap();
    assert_eq!(frame.pixels().as_ptr(), original_pointer);
    assert_eq!(frame.pixels(), source);
    assert_eq!(assembly.bytes.capacity(), 0);
}

#[test]
fn sender_rejects_wrong_frame_length_before_yielding_any_chunk() {
    let layout = Layout::new(2, 2, Format::Bgrx).unwrap();
    for source in [vec![], vec![0; 15], vec![0; 17]] {
        assert!(matches!(
            Chunks::new(credit(), layout, &source),
            Err(Error::Length)
        ));
    }
}

#[test]
fn header_corruption_and_zero_identity_are_terminal_without_reallocation() {
    let layout = Layout::new(8, 4, Format::Bgrx).unwrap();
    let source = pixels(layout);
    let good = record(
        &Chunks::new(credit(), layout, &source)
            .unwrap()
            .next()
            .unwrap(),
    );
    for index in [0, 3, 4, 5, 6, 7, 54, 55] {
        let mut bad = good.clone();
        bad[index] ^= 1;
        failed_forever(Assembly::new(credit(), layout).unwrap(), &bad, &good);
    }
    for start in [8, 16, 24, 32] {
        let mut bad = good.clone();
        bad[start..start + 8].fill(0);
        failed_forever(Assembly::new(credit(), layout).unwrap(), &bad, &good);
    }
}

#[test]
fn changed_nonzero_identity_or_valid_foreign_layout_cannot_match_credit() {
    let layout = Layout::new(8, 4, Format::Bgrx).unwrap();
    let source = pixels(layout);
    let good = record(
        &Chunks::new(credit(), layout, &source)
            .unwrap()
            .next()
            .unwrap(),
    );
    for index in [15, 23, 31, 39] {
        let mut bad = good.clone();
        bad[index] ^= 64;
        assert!(decode(&bad).is_ok());
        failed_forever(Assembly::new(credit(), layout).unwrap(), &bad, &good);
    }
    for foreign in [
        Layout::new(4, 8, Format::Bgrx).unwrap(),
        Layout::new(8, 4, Format::Rgbx).unwrap(),
    ] {
        let bad = record(
            &Chunks::new(credit(), foreign, &source)
                .unwrap()
                .next()
                .unwrap(),
        );
        assert!(decode(&bad).is_ok());
        failed_forever(Assembly::new(credit(), layout).unwrap(), &bad, &good);
    }
}

#[test]
fn wire_layout_declarations_and_bad_lengths_never_control_allocation() {
    let layout = Layout::new(8, 4, Format::Bgrx).unwrap();
    let source = pixels(layout);
    let good = record(
        &Chunks::new(credit(), layout, &source)
            .unwrap()
            .next()
            .unwrap(),
    );
    let mut cases = vec![
        vec![],
        good[..63].to_vec(),
        good[..64].to_vec(),
        good[..good.len() - 1].to_vec(),
        vec![0; MAX_RECORD_BYTES + 1],
    ];
    let mut tail = good.clone();
    tail.push(0);
    cases.push(tail);
    for (start, value) in [
        (44, u32::MAX),
        (48, u32::MAX),
        (56, u32::MAX),
        (60, u32::MAX),
        (60, 0),
    ] {
        let mut bad = good.clone();
        bad[start..start + 4].copy_from_slice(&value.to_be_bytes());
        cases.push(bad);
    }
    for (start, value) in [(40, 0u16), (42, 8193), (52, 3)] {
        let mut bad = good.clone();
        bad[start..start + 2].copy_from_slice(&value.to_be_bytes());
        cases.push(bad);
    }
    for bad in cases {
        let assembly = Assembly::new(credit(), layout).unwrap();
        assert_eq!(assembly.bytes.len(), 128);
        failed_forever(assembly, &bad, &good);
    }
}

#[test]
fn out_of_order_duplicate_and_missing_chunks_are_never_completed() {
    let layout = Layout::new(257, 131, Format::Bgrx).unwrap();
    let source = pixels(layout);
    let chunks: Vec<_> = Chunks::new(credit(), layout, &source)
        .unwrap()
        .map(|chunk| record(&chunk))
        .collect();
    assert!(chunks.len() >= 3);
    failed_forever(
        Assembly::new(credit(), layout).unwrap(),
        &chunks[1],
        &chunks[0],
    );
    let mut assembly = Assembly::new(credit(), layout).unwrap();
    assert!(assembly.push(&chunks[0]).unwrap().is_none());
    failed_forever(assembly, &chunks[0], &chunks[1]);
    let mut assembly = Assembly::new(credit(), layout).unwrap();
    assert!(assembly.push(&chunks[0]).unwrap().is_none());
    failed_forever(assembly, &chunks[2], &chunks[1]);
}

#[test]
fn tiny_first_or_middle_chunk_and_noncanonical_offsets_are_terminal() {
    let layout = Layout::new(257, 131, Format::Rgbx).unwrap();
    let source = pixels(layout);
    let chunks: Vec<_> = Chunks::new(credit(), layout, &source)
        .unwrap()
        .map(|chunk| record(&chunk))
        .collect();
    let tiny = |record: &[u8]| {
        let mut short = record[..HEADER_BYTES + 1].to_vec();
        short[60..64].copy_from_slice(&1u32.to_be_bytes());
        short
    };
    failed_forever(
        Assembly::new(credit(), layout).unwrap(),
        &tiny(&chunks[0]),
        &chunks[0],
    );
    let mut assembly = Assembly::new(credit(), layout).unwrap();
    assert!(assembly.push(&chunks[0]).unwrap().is_none());
    failed_forever(assembly, &tiny(&chunks[1]), &chunks[1]);
    let mut shifted = chunks[0].clone();
    shifted[56..60].copy_from_slice(&1u32.to_be_bytes());
    failed_forever(
        Assembly::new(credit(), layout).unwrap(),
        &shifted,
        &chunks[0],
    );
    // Last record must also have its precise nonempty remainder.
    let mut assembly = Assembly::new(credit(), layout).unwrap();
    for chunk in &chunks[..chunks.len() - 1] {
        assert!(assembly.push(chunk).unwrap().is_none());
    }
    let last = chunks.last().unwrap();
    failed_forever(assembly, &tiny(last), last);
}

#[test]
fn complete_frame_moves_once_and_extra_record_is_terminal() {
    let layout = Layout::new(8, 4, Format::Bgrx).unwrap();
    let source = pixels(layout);
    let chunk = record(
        &Chunks::new(credit(), layout, &source)
            .unwrap()
            .next()
            .unwrap(),
    );
    let mut assembly = Assembly::new(credit(), layout).unwrap();
    let frame = assembly.push(&chunk).unwrap().unwrap();
    assert_eq!(assembly.push(&chunk).unwrap_err(), Error::Terminal);
    assert_eq!(frame.pixels(), source);
    assert_eq!(assembly.phase, Phase::Completed);
}

#[test]
fn abandon_releases_only_partial_storage_and_prevents_future_acceptance() {
    let layout = Layout::new(257, 131, Format::Bgrx).unwrap();
    let source = pixels(layout);
    let chunks: Vec<_> = Chunks::new(credit(), layout, &source)
        .unwrap()
        .map(|chunk| record(&chunk))
        .collect();
    let mut assembly = Assembly::new(credit(), layout).unwrap();
    assert!(assembly.push(&chunks[0]).unwrap().is_none());
    assembly.abandon();
    assembly.abandon();
    assert_eq!(assembly.bytes.capacity(), 0);
    assert_eq!(assembly.push(&chunks[1]).unwrap_err(), Error::Terminal);
    assert_eq!(assembly.credit, credit()); // Labels are not a ticket/authority.
}
