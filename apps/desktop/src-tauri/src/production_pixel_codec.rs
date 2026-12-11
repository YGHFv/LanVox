//! Platform-neutral owned pixel framing candidate; labels never grant capture authority.
use std::num::NonZeroU64;

pub const HEADER_BYTES: usize = 64;
pub const MAX_RECORD_BYTES: usize = 65_536;
pub const MAX_PAYLOAD_BYTES: usize = MAX_RECORD_BYTES - HEADER_BYTES;
pub const MAX_DIMENSION: u32 = 8192;
pub const MAX_PIXELS: u64 = 3840 * 2160;
pub const MAX_FRAME_BYTES: u64 = MAX_PIXELS * 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Identity,
    Layout,
    Length,
    Header,
    Range,
    Mismatch,
    Order,
    Terminal,
    Allocation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Format {
    Bgrx = 1,
    Rgbx = 2,
}
impl Format {
    fn from_wire(value: u16) -> Result<Self, Error> {
        match value {
            1 => Ok(Self::Bgrx),
            2 => Ok(Self::Rgbx),
            _ => Err(Error::Layout),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    width: u16,
    height: u16,
    stride: u32,
    bytes: u32,
    format: Format,
}
impl Layout {
    pub fn new(width: u32, height: u32, format: Format) -> Result<Self, Error> {
        if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
            return Err(Error::Layout);
        }
        let pixels = u64::from(width)
            .checked_mul(u64::from(height))
            .filter(|pixels| *pixels <= MAX_PIXELS)
            .ok_or(Error::Layout)?;
        let stride = width.checked_mul(4).ok_or(Error::Layout)?;
        let bytes = u32::try_from(pixels.checked_mul(4).ok_or(Error::Layout)?)
            .map_err(|_| Error::Layout)?;
        usize::try_from(bytes).map_err(|_| Error::Layout)?;
        Ok(Self {
            width: u16::try_from(width).map_err(|_| Error::Layout)?,
            height: u16::try_from(height).map_err(|_| Error::Layout)?,
            stride,
            bytes,
            format,
        })
    }
    pub fn width(self) -> u32 {
        u32::from(self.width)
    }
    pub fn height(self) -> u32 {
        u32::from(self.height)
    }
    pub fn stride(self) -> u32 {
        self.stride
    }
    pub fn bytes(self) -> usize {
        usize::try_from(self.bytes).expect("validated native length")
    }
    pub fn format(self) -> Format {
        self.format
    }
}

/// Protocol correlation data only, never a raw-buffer ticket or permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credit {
    operation: NonZeroU64,
    epoch: NonZeroU64,
    request: NonZeroU64,
    generation: NonZeroU64,
}
impl Credit {
    pub fn new(operation: u64, epoch: u64, request: u64, generation: u64) -> Result<Self, Error> {
        Ok(Self {
            operation: NonZeroU64::new(operation).ok_or(Error::Identity)?,
            epoch: NonZeroU64::new(epoch).ok_or(Error::Identity)?,
            request: NonZeroU64::new(request).ok_or(Error::Identity)?,
            generation: NonZeroU64::new(generation).ok_or(Error::Identity)?,
        })
    }
    pub fn operation(self) -> u64 {
        self.operation.get()
    }
    pub fn epoch(self) -> u64 {
        self.epoch.get()
    }
    pub fn request(self) -> u64 {
        self.request.get()
    }
    pub fn generation(self) -> u64 {
        self.generation.get()
    }
}

/// Header storage plus a direct borrow into the already owned sender frame.
pub struct Chunk<'a> {
    header: [u8; HEADER_BYTES],
    payload: &'a [u8],
}
impl<'a> Chunk<'a> {
    pub fn header(&self) -> &[u8; HEADER_BYTES] {
        &self.header
    }
    pub fn payload(&self) -> &'a [u8] {
        self.payload
    }
    pub fn record_len(&self) -> usize {
        HEADER_BYTES + self.payload.len()
    }
}

pub struct Chunks<'a> {
    credit: Credit,
    layout: Layout,
    pixels: &'a [u8],
    offset: usize,
}
impl<'a> Chunks<'a> {
    pub fn new(credit: Credit, layout: Layout, pixels: &'a [u8]) -> Result<Self, Error> {
        if pixels.len() != layout.bytes() {
            return Err(Error::Length);
        }
        Ok(Self {
            credit,
            layout,
            pixels,
            offset: 0,
        })
    }
}
impl<'a> Iterator for Chunks<'a> {
    type Item = Chunk<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.offset == self.pixels.len() {
            return None;
        }
        // Constructor validated a nonempty <=MAX_FRAME_BYTES slice. Both
        // additions are bounded by that actual slice, never received lengths.
        let length = (self.pixels.len() - self.offset).min(MAX_PAYLOAD_BYTES);
        let end = self.offset + length;
        let mut header = [0; HEADER_BYTES];
        header[..4].copy_from_slice(b"LXFP");
        header[4..6].copy_from_slice(&1u16.to_be_bytes());
        header[6..8].copy_from_slice(&1u16.to_be_bytes());
        for (offset, value) in [
            (8, self.credit.operation()),
            (16, self.credit.epoch()),
            (24, self.credit.request()),
            (32, self.credit.generation()),
        ] {
            header[offset..offset + 8].copy_from_slice(&value.to_be_bytes());
        }
        header[40..42].copy_from_slice(&self.layout.width.to_be_bytes());
        header[42..44].copy_from_slice(&self.layout.height.to_be_bytes());
        header[44..48].copy_from_slice(&self.layout.stride.to_be_bytes());
        header[48..52].copy_from_slice(&self.layout.bytes.to_be_bytes());
        header[52..54].copy_from_slice(&(self.layout.format as u16).to_be_bytes());
        header[56..60].copy_from_slice(
            &u32::try_from(self.offset)
                .expect("validated frame offset")
                .to_be_bytes(),
        );
        header[60..64].copy_from_slice(
            &u32::try_from(length)
                .expect("bounded payload")
                .to_be_bytes(),
        );
        let chunk = Chunk {
            header,
            payload: &self.pixels[self.offset..end],
        };
        self.offset = end;
        Some(chunk)
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let count = (self.pixels.len() - self.offset).div_ceil(MAX_PAYLOAD_BYTES);
        (count, Some(count))
    }
}
impl ExactSizeIterator for Chunks<'_> {}
impl std::iter::FusedIterator for Chunks<'_> {}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes(
        bytes[offset..offset + 2]
            .try_into()
            .expect("checked header"),
    )
}
fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("checked header"),
    )
}
fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_be_bytes(
        bytes[offset..offset + 8]
            .try_into()
            .expect("checked header"),
    )
}
struct Decoded<'a> {
    credit: Credit,
    layout: Layout,
    offset: usize,
    payload: &'a [u8],
}
fn decode(record: &[u8]) -> Result<Decoded<'_>, Error> {
    if record.len() <= HEADER_BYTES || record.len() > MAX_RECORD_BYTES {
        return Err(Error::Length);
    }
    if &record[..4] != b"LXFP"
        || u16_at(record, 4) != 1
        || u16_at(record, 6) != 1
        || u16_at(record, 54) != 0
    {
        return Err(Error::Header);
    }
    let credit = Credit::new(
        u64_at(record, 8),
        u64_at(record, 16),
        u64_at(record, 24),
        u64_at(record, 32),
    )?;
    let layout = Layout::new(
        u32::from(u16_at(record, 40)),
        u32::from(u16_at(record, 42)),
        Format::from_wire(u16_at(record, 52))?,
    )?;
    if u32_at(record, 44) != layout.stride || u32_at(record, 48) != layout.bytes {
        return Err(Error::Layout);
    }
    let offset = usize::try_from(u32_at(record, 56)).map_err(|_| Error::Range)?;
    let count = usize::try_from(u32_at(record, 60)).map_err(|_| Error::Range)?;
    if count == 0
        || count > MAX_PAYLOAD_BYTES
        || HEADER_BYTES.checked_add(count) != Some(record.len())
    {
        return Err(Error::Length);
    }
    if offset >= layout.bytes() || offset % MAX_PAYLOAD_BYTES != 0 {
        return Err(Error::Range);
    }
    let remaining = layout.bytes().checked_sub(offset).ok_or(Error::Range)?;
    if count != remaining.min(MAX_PAYLOAD_BYTES) {
        return Err(Error::Length);
    }
    if offset
        .checked_add(count)
        .filter(|end| *end <= layout.bytes())
        .is_none()
    {
        return Err(Error::Range);
    }
    Ok(Decoded {
        credit,
        layout,
        offset,
        payload: &record[HEADER_BYTES..],
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Receiving,
    Completed,
    Failed,
}

/// One negotiated frame buffer. Any malformed record permanently fails it.
pub struct Assembly {
    credit: Credit,
    layout: Layout,
    bytes: Vec<u8>,
    next: usize,
    phase: Phase,
}
impl Assembly {
    pub fn new(credit: Credit, layout: Layout) -> Result<Self, Error> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(layout.bytes())
            .map_err(|_| Error::Allocation)?;
        bytes.resize(layout.bytes(), 0);
        Ok(Self {
            credit,
            layout,
            bytes,
            next: 0,
            phase: Phase::Receiving,
        })
    }
    /// Drop incomplete bytes on EOF/timeout/transport truncation/cancellation.
    /// The caller must independently retain its actual ticket until real wait.
    pub fn abandon(&mut self) {
        self.phase = Phase::Failed;
        self.bytes = Vec::new();
    }
    pub fn push(&mut self, record: &[u8]) -> Result<Option<OwnedFrame>, Error> {
        if self.phase != Phase::Receiving {
            return Err(Error::Terminal);
        }
        let result = self.accept(record);
        if result.is_err() {
            self.abandon();
        }
        result
    }
    fn accept(&mut self, record: &[u8]) -> Result<Option<OwnedFrame>, Error> {
        let chunk = decode(record)?;
        if chunk.credit != self.credit || chunk.layout != self.layout {
            return Err(Error::Mismatch);
        }
        if chunk.offset != self.next {
            return Err(Error::Order);
        }
        let end = self
            .next
            .checked_add(chunk.payload.len())
            .ok_or(Error::Range)?;
        if end > self.bytes.len() {
            return Err(Error::Range);
        }
        self.bytes[self.next..end].copy_from_slice(chunk.payload);
        self.next = end;
        if end == self.bytes.len() {
            self.phase = Phase::Completed;
            return Ok(Some(OwnedFrame {
                credit: self.credit,
                layout: self.layout,
                pixels: std::mem::take(&mut self.bytes),
            }));
        }
        Ok(None)
    }
}

/// Complete matching owned bytes only. No authority/ticket/time or submit right.
#[derive(Debug)]
pub struct OwnedFrame {
    credit: Credit,
    layout: Layout,
    pixels: Vec<u8>,
}
impl OwnedFrame {
    pub fn credit(&self) -> Credit {
        self.credit
    }
    pub fn layout(&self) -> Layout {
        self.layout
    }
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
    pub fn into_pixels(self) -> Vec<u8> {
        self.pixels
    }
}

#[cfg(test)]
#[path = "production_pixel_codec_tests.rs"]
mod tests;
