//! Fixed native-capture.h ABI only; no native link is required to inspect this file.
pub const ABI: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 33_177_600;
pub const CHUNK_BYTES: usize = 65_472;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Config {
    pub abi: u32,
    pub source_node: u32,
    pub operation: u64,
    pub epoch: u64,
    pub reserved: [u32; 2],
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Format {
    pub source_node: u32,
    pub input_node: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
    pub bytes: u32,
    pub reserved: u32,
    pub generation: u64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Status {
    pub dequeued: u64,
    pub queued: u64,
    pub queue_errors: u64,
    pub copied: u64,
    pub request: u64,
    pub generation: u64,
    pub phase: u32,
    pub input_node: u32,
    pub stream_state: u32,
    pub error: u32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Empty {
    pub request: u64,
    pub generation: u64,
    pub dequeued: u64,
    pub queued: u64,
    pub errors: u32,
    pub reserved: u32,
}
const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<Config>() == 32 && align_of::<Config>() == 8);
    assert!(offset_of!(Config, operation) == 8 && offset_of!(Config, epoch) == 16);
    assert!(offset_of!(Config, reserved) == 24);
    assert!(size_of::<Format>() == 40 && align_of::<Format>() == 8);
    assert!(offset_of!(Format, generation) == 32);
    assert!(size_of::<Status>() == 64 && align_of::<Status>() == 8);
    assert!(offset_of!(Status, request) == 32 && offset_of!(Status, generation) == 40);
    assert!(offset_of!(Status, phase) == 48 && offset_of!(Status, error) == 60);
    assert!(size_of::<Empty>() == 40 && align_of::<Empty>() == 8);
    assert!(offset_of!(Empty, errors) == 32 && offset_of!(Empty, reserved) == 36);
};
