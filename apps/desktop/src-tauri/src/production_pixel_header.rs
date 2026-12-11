//! Bounded sender header for native chunk copies; frozen codec archive stays unchanged.
use super::production_pixel_codec::{Credit, Layout, HEADER_BYTES, MAX_PAYLOAD_BYTES};
pub fn encode(
    credit: Credit,
    layout: Layout,
    offset: u32,
    count: u32,
) -> Option<[u8; HEADER_BYTES]> {
    let offset = usize::try_from(offset).ok()?;
    let count = usize::try_from(count).ok()?;
    if offset >= layout.bytes()
        || offset % MAX_PAYLOAD_BYTES != 0
        || count != (layout.bytes() - offset).min(MAX_PAYLOAD_BYTES)
    {
        return None;
    }
    let mut header = [0; HEADER_BYTES];
    header[..4].copy_from_slice(b"LXFP");
    header[4..6].copy_from_slice(&1u16.to_be_bytes());
    header[6..8].copy_from_slice(&1u16.to_be_bytes());
    for (at, value) in [
        (8, credit.operation()),
        (16, credit.epoch()),
        (24, credit.request()),
        (32, credit.generation()),
    ] {
        header[at..at + 8].copy_from_slice(&value.to_be_bytes());
    }
    header[40..42].copy_from_slice(&u16::try_from(layout.width()).ok()?.to_be_bytes());
    header[42..44].copy_from_slice(&u16::try_from(layout.height()).ok()?.to_be_bytes());
    header[44..48].copy_from_slice(&layout.stride().to_be_bytes());
    header[48..52].copy_from_slice(&u32::try_from(layout.bytes()).ok()?.to_be_bytes());
    header[52..54].copy_from_slice(&(layout.format() as u16).to_be_bytes());
    header[56..60].copy_from_slice(&u32::try_from(offset).ok()?.to_be_bytes());
    header[60..64].copy_from_slice(&u32::try_from(count).ok()?.to_be_bytes());
    Some(header)
}
#[cfg(test)]
#[path = "production_pixel_header_tests.rs"]
mod tests;
