//! Opt-in LVFP diagnostic codec. Fixed owned bytes, never native authority.
use super::linux_fixed_control::{invalid, send_record, try_receive};
use std::io;
use std::num::NonZeroU64;
use std::os::fd::OwnedFd;

pub(crate) const CONTROL_BYTES: usize = 64;
pub(crate) const PIXEL_BYTES: usize = 32 * 24 * 4;
pub(crate) const FRAME_BYTES: usize = CONTROL_BYTES + PIXEL_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Summary {
    pub dequeued: u64,
    pub queued: u64,
    pub queue_errors: u64,
    pub copied: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Control {
    ContextReady,
    ConnectStart(u32),
    InputStarted(u32),
    FormatReady(u32),
    Credit {
        request: NonZeroU64,
        generation: NonZeroU64,
    },
    Quiesce,
    Quiesced(Summary),
    FinalStop,
    Finished(Summary),
}
impl Control {
    fn kind(self) -> u16 {
        match self {
            Self::ContextReady => 1,
            Self::ConnectStart(_) => 2,
            Self::InputStarted(_) => 3,
            Self::FormatReady(_) => 4,
            Self::Credit { .. } => 5,
            Self::Quiesce => 6,
            Self::Quiesced(_) => 7,
            Self::FinalStop => 8,
            Self::Finished(_) => 9,
        }
    }
}

fn header(operation: NonZeroU64, epoch: NonZeroU64, kind: u16) -> [u8; CONTROL_BYTES] {
    let mut bytes = [0; CONTROL_BYTES];
    bytes[..4].copy_from_slice(b"LVFP");
    bytes[4..6].copy_from_slice(&1u16.to_be_bytes());
    bytes[6..8].copy_from_slice(&kind.to_be_bytes());
    bytes[8..16].copy_from_slice(&operation.get().to_be_bytes());
    bytes[16..24].copy_from_slice(&epoch.get().to_be_bytes());
    bytes
}
fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(bytes[offset..offset + 4].try_into().expect("fixed field"))
}
fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_be_bytes(bytes[offset..offset + 8].try_into().expect("fixed field"))
}
fn node_valid(node: u32) -> bool {
    node != 0 && node != u32::MAX
}
fn fixed_layout(bytes: &mut [u8], node: u32, body: u32) {
    bytes[48..52].copy_from_slice(&node.to_be_bytes());
    bytes[52..54].copy_from_slice(&32u16.to_be_bytes());
    bytes[54..56].copy_from_slice(&24u16.to_be_bytes());
    bytes[56..60].copy_from_slice(&128u32.to_be_bytes());
    bytes[60..64].copy_from_slice(&body.to_be_bytes());
}

pub(crate) fn encode_control(
    operation: NonZeroU64,
    epoch: NonZeroU64,
    record: Control,
) -> io::Result<[u8; CONTROL_BYTES]> {
    let mut bytes = header(operation, epoch, record.kind());
    match record {
        Control::ConnectStart(node) | Control::InputStarted(node) | Control::FormatReady(node) => {
            if !node_valid(node) {
                return Err(invalid());
            }
            bytes[48..52].copy_from_slice(&node.to_be_bytes());
            if matches!(record, Control::FormatReady(_)) {
                fixed_layout(&mut bytes, node, 0);
            }
        }
        Control::Credit {
            request,
            generation,
        } => {
            bytes[32..40].copy_from_slice(&request.get().to_be_bytes());
            bytes[40..48].copy_from_slice(&generation.get().to_be_bytes());
        }
        Control::Quiesced(summary) | Control::Finished(summary) => {
            if summary.dequeued != summary.queued
                || summary.queued != summary.copied
                || summary.queue_errors != 0
            {
                return Err(invalid());
            }
            for (index, value) in [
                summary.dequeued,
                summary.queued,
                summary.queue_errors,
                summary.copied,
            ]
            .into_iter()
            .enumerate()
            {
                bytes[32 + index * 8..40 + index * 8].copy_from_slice(&value.to_be_bytes());
            }
        }
        Control::ContextReady | Control::Quiesce | Control::FinalStop => {}
    }
    Ok(bytes)
}

pub(crate) fn decode_control(
    bytes: &[u8; CONTROL_BYTES],
    operation: NonZeroU64,
    epoch: NonZeroU64,
) -> io::Result<Control> {
    let record = match u16::from_be_bytes(bytes[6..8].try_into().expect("fixed kind")) {
        1 => Control::ContextReady,
        2 => Control::ConnectStart(u32_at(bytes, 48)),
        3 => Control::InputStarted(u32_at(bytes, 48)),
        4 => Control::FormatReady(u32_at(bytes, 48)),
        5 => Control::Credit {
            request: NonZeroU64::new(u64_at(bytes, 32)).ok_or_else(invalid)?,
            generation: NonZeroU64::new(u64_at(bytes, 40)).ok_or_else(invalid)?,
        },
        6 => Control::Quiesce,
        7 | 9 => {
            let summary = Summary {
                dequeued: u64_at(bytes, 32),
                queued: u64_at(bytes, 40),
                queue_errors: u64_at(bytes, 48),
                copied: u64_at(bytes, 56),
            };
            if bytes[7] == 7 {
                Control::Quiesced(summary)
            } else {
                Control::Finished(summary)
            }
        }
        8 => Control::FinalStop,
        _ => return Err(invalid()), // includes Frame10 at the wrong packet length
    };
    // Reencoding enforces every header and all unused/layout bytes exactly.
    if encode_control(operation, epoch, record)? != *bytes {
        return Err(invalid());
    }
    Ok(record)
}

/// Pixels are a borrow into an already parent-owned fixed packet, never SPA.
/// No ticket is consumed by decoding. Caller checks pending/phase/original gate.
pub(crate) struct Frame<'a> {
    pub request: NonZeroU64,
    pub generation: NonZeroU64,
    pub node: u32,
    pub pixels: &'a [u8; PIXEL_BYTES],
}
fn validate_pixels(pixels: &[u8; PIXEL_BYTES]) -> io::Result<()> {
    // Version 1 uses fixed BGRx with a canonical opaque filler byte. This is
    // structural validation; the actual driver still checks the source pattern.
    if pixels.chunks_exact(4).any(|pixel| pixel[3] != 255) {
        return Err(invalid());
    }
    Ok(())
}
pub(crate) fn encode_frame(
    operation: NonZeroU64,
    epoch: NonZeroU64,
    request: NonZeroU64,
    generation: NonZeroU64,
    node: u32,
    pixels: &[u8; PIXEL_BYTES],
) -> io::Result<[u8; FRAME_BYTES]> {
    if !node_valid(node) {
        return Err(invalid());
    }
    validate_pixels(pixels)?;
    let mut bytes = [0; FRAME_BYTES];
    bytes[..CONTROL_BYTES].copy_from_slice(&header(operation, epoch, 10));
    bytes[32..40].copy_from_slice(&request.get().to_be_bytes());
    bytes[40..48].copy_from_slice(&generation.get().to_be_bytes());
    fixed_layout(&mut bytes, node, PIXEL_BYTES as u32);
    bytes[CONTROL_BYTES..].copy_from_slice(pixels);
    Ok(bytes)
}
pub(crate) fn decode_frame(
    bytes: &[u8; FRAME_BYTES],
    operation: NonZeroU64,
    epoch: NonZeroU64,
) -> io::Result<Frame<'_>> {
    let request = NonZeroU64::new(u64_at(bytes, 32)).ok_or_else(invalid)?;
    let generation = NonZeroU64::new(u64_at(bytes, 40)).ok_or_else(invalid)?;
    let node = u32_at(bytes, 48);
    if !node_valid(node) {
        return Err(invalid());
    }
    let mut expected = header(operation, epoch, 10);
    expected[32..40].copy_from_slice(&request.get().to_be_bytes());
    expected[40..48].copy_from_slice(&generation.get().to_be_bytes());
    fixed_layout(&mut expected, node, PIXEL_BYTES as u32);
    if bytes[..CONTROL_BYTES] != expected {
        return Err(invalid());
    }
    let pixels = bytes[CONTROL_BYTES..]
        .try_into()
        .expect("fixed owned payload");
    validate_pixels(pixels)?;
    Ok(Frame {
        request,
        generation,
        node,
        pixels,
    })
}

pub(crate) fn send_control(
    channel: &OwnedFd,
    operation: NonZeroU64,
    epoch: NonZeroU64,
    record: Control,
) -> io::Result<()> {
    send_record(channel, &encode_control(operation, epoch, record)?)
}
pub(crate) fn send_frame(
    channel: &OwnedFd,
    operation: NonZeroU64,
    epoch: NonZeroU64,
    request: NonZeroU64,
    generation: NonZeroU64,
    node: u32,
    pixels: &[u8; PIXEL_BYTES],
) -> io::Result<()> {
    send_record(
        channel,
        &encode_frame(operation, epoch, request, generation, node, pixels)?,
    )
}
pub(crate) fn try_control(
    channel: &OwnedFd,
    operation: NonZeroU64,
    epoch: NonZeroU64,
) -> io::Result<Option<Control>> {
    try_receive::<CONTROL_BYTES>(channel)?
        .map(|bytes| decode_control(&bytes, operation, epoch))
        .transpose()
}
pub(crate) fn try_frame(channel: &OwnedFd) -> io::Result<Option<[u8; FRAME_BYTES]>> {
    // Driver chooses this from its current phase. No peek/retry/length fallback.
    try_receive::<FRAME_BYTES>(channel)
}

#[cfg(test)]
#[path = "linux_frame_control_tests.rs"]
mod tests;
