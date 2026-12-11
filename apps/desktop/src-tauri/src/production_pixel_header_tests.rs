use super::*;
use crate::production_pixel_codec::{Chunks, Format};
#[test]
fn copied_native_chunks_match_frozen_sender_without_whole_frame_api() {
    for format in [Format::Bgrx, Format::Rgbx] {
        for (width, height) in [(1, 1), (163, 101), (1920, 1080)] {
            let layout = Layout::new(width, height, format).unwrap();
            let credit = Credit::new(910, 170, 190, 1).unwrap();
            let pixels: Vec<u8> = (0..layout.bytes())
                .map(|at| (at.wrapping_mul(29) >> 3) as u8)
                .collect();
            let mut offset = 0;
            for chunk in Chunks::new(credit, layout, &pixels).unwrap() {
                assert_eq!(
                    encode(credit, layout, offset, chunk.payload().len() as u32).unwrap(),
                    *chunk.header()
                );
                offset += chunk.payload().len() as u32;
            }
            assert_eq!(offset as usize, layout.bytes());
        }
    }
}
#[test]
fn malformed_native_count_offset_and_trailing_chunk_are_rejected() {
    let layout = Layout::new(1920, 1080, Format::Rgbx).unwrap();
    let credit = Credit::new(43, 29, 79, 1).unwrap();
    for (offset, count) in [
        (0, 1),
        (0, 65471),
        (0, 65473),
        (1, 65472),
        (65472, 4),
        (layout.bytes() as u32, 1),
        (u32::MAX, u32::MAX),
    ] {
        assert!(encode(credit, layout, offset, count).is_none());
    }
}
#[test]
fn maximum_frame_has_507_canonical_headers_and_exact_final_tail() {
    let layout = Layout::new(3840, 2160, Format::Bgrx).unwrap();
    let credit = Credit::new(5, 17, u64::MAX, 1).unwrap();
    let mut offset = 0;
    let mut count_headers = 0;
    while offset < layout.bytes() {
        let count = (layout.bytes() - offset).min(MAX_PAYLOAD_BYTES);
        let header = encode(credit, layout, offset as u32, count as u32).unwrap();
        assert_eq!(&header[54..56], &[0, 0]);
        assert_eq!(
            u32::from_be_bytes(header[56..60].try_into().unwrap()) as usize,
            offset
        );
        assert_eq!(
            u32::from_be_bytes(header[60..64].try_into().unwrap()) as usize,
            count
        );
        offset += count;
        count_headers += 1;
    }
    assert_eq!(count_headers, 507);
    assert_eq!(offset, layout.bytes());
}
