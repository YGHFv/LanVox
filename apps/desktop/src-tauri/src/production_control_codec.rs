//! Fixed LXCT data only. No liveness, authority, socket, ticket or clock.
use super::production_pixel_codec::{Format, Layout, MAX_FRAME_BYTES, MAX_RECORD_BYTES};
use std::num::NonZeroU64;

pub const CONTROL_BYTES: usize = 64;
pub const CAPS: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Length,
    Header,
    Identity,
    Sequence,
    Nodes,
    Layout,
    Bounds,
    Code,
    Accounting,
    Direction,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    ToParent,
    ToHelper,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    operation: NonZeroU64,
    epoch: NonZeroU64,
}
impl Identity {
    pub fn new(operation: u64, epoch: u64) -> Result<Self, Error> {
        Ok(Self {
            operation: NonZeroU64::new(operation).ok_or(Error::Identity)?,
            epoch: NonZeroU64::new(epoch).ok_or(Error::Identity)?,
        })
    }
    pub fn operation(self) -> u64 {
        self.operation.get()
    }
    pub fn epoch(self) -> u64 {
        self.epoch.get()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nodes {
    source: u32,
    input: u32,
}
impl Nodes {
    pub fn new(source: u32, input: u32) -> Result<Self, Error> {
        if source == 0 || input == 0 || source == u32::MAX || input == u32::MAX || source == input {
            return Err(Error::Nodes);
        }
        Ok(Self { source, input })
    }
    pub fn source(self) -> u32 {
        self.source
    }
    pub fn input(self) -> u32 {
        self.input
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Negotiated {
    nodes: Nodes,
    layout: Layout,
}
impl Negotiated {
    pub fn new(nodes: Nodes, layout: Layout) -> Self {
        Self { nodes, layout }
    }
    pub fn nodes(self) -> Nodes {
        self.nodes
    }
    pub fn layout(self) -> Layout {
        self.layout
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum StopReason {
    User = 1,
    ContextChanged = 2,
    AppShutdown = 3,
}
impl StopReason {
    fn parse(value: u32) -> Result<Self, Error> {
        match value {
            1 => Ok(Self::User),
            2 => Ok(Self::ContextChanged),
            3 => Ok(Self::AppShutdown),
            _ => Err(Error::Code),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum FailureReason {
    Protocol = 1,
    Unsupported = 2,
    Native = 3,
    Deadline = 4,
    ParentGone = 5,
    Internal = 6,
}
impl FailureReason {
    fn parse(value: u32) -> Result<Self, Error> {
        match value {
            1 => Ok(Self::Protocol),
            2 => Ok(Self::Unsupported),
            3 => Ok(Self::Native),
            4 => Ok(Self::Deadline),
            5 => Ok(Self::ParentGone),
            6 => Ok(Self::Internal),
            _ => Err(Error::Code),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Stage {
    Control = 1,
    Import = 2,
    Native = 3,
    Format = 4,
    Data = 5,
    Teardown = 6,
}
impl Stage {
    fn parse(value: u32) -> Result<Self, Error> {
        match value {
            1 => Ok(Self::Control),
            2 => Ok(Self::Import),
            3 => Ok(Self::Native),
            4 => Ok(Self::Format),
            5 => Ok(Self::Data),
            6 => Ok(Self::Teardown),
            _ => Err(Error::Code),
        }
    }
}

/// Sequence labels are not a pending transaction or health proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record {
    Hello(Nodes),
    Format {
        generation: NonZeroU64,
        accepted: Negotiated,
    },
    FormatAccepted {
        generation: NonZeroU64,
        accepted: Negotiated,
    },
    Ready {
        generation: NonZeroU64,
        accepted: Negotiated,
    },
    Credit {
        request: NonZeroU64,
        generation: NonZeroU64,
        frame_bytes: u32,
    },
    Ping {
        sequence: NonZeroU64,
        generation: NonZeroU64,
    },
    Pong {
        sequence: NonZeroU64,
        generation: NonZeroU64,
    },
    Stop {
        sequence: NonZeroU64,
        reason: StopReason,
    },
    Stopped {
        sequence: NonZeroU64,
        generation: NonZeroU64,
        dequeued: u64,
        queued: u64,
        errors: u32,
    },
    Failure {
        sequence: u64,
        reason: FailureReason,
        stage: Stage,
    },
}
impl Record {
    pub fn direction(self) -> Direction {
        match self {
            Self::FormatAccepted { .. }
            | Self::Credit { .. }
            | Self::Ping { .. }
            | Self::Stop { .. } => Direction::ToHelper,
            _ => Direction::ToParent,
        }
    }
    fn kind(self) -> u16 {
        match self {
            Self::Hello(_) => 1,
            Self::Format { .. } => 2,
            Self::FormatAccepted { .. } => 3,
            Self::Ready { .. } => 4,
            Self::Credit { .. } => 5,
            Self::Ping { .. } => 6,
            Self::Pong { .. } => 7,
            Self::Stop { .. } => 8,
            Self::Stopped { .. } => 9,
            Self::Failure { .. } => 10,
        }
    }
}
fn put32(bytes: &mut [u8; CONTROL_BYTES], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}
fn put64(bytes: &mut [u8; CONTROL_BYTES], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_be_bytes());
}
fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("checked record"),
    )
}
fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_be_bytes(
        bytes[offset..offset + 8]
            .try_into()
            .expect("checked record"),
    )
}
fn nonzero(value: u64) -> Result<NonZeroU64, Error> {
    NonZeroU64::new(value).ok_or(Error::Sequence)
}
fn frame_length(bytes: u32) -> Result<(), Error> {
    if bytes == 0 || !bytes.is_multiple_of(4) || u64::from(bytes) > MAX_FRAME_BYTES {
        return Err(Error::Bounds);
    }
    usize::try_from(bytes).map_err(|_| Error::Bounds)?;
    Ok(())
}
fn put_format(bytes: &mut [u8; CONTROL_BYTES], accepted: Negotiated) -> Result<(), Error> {
    let layout = accepted.layout();
    put32(bytes, 32, accepted.nodes.source());
    put32(bytes, 36, accepted.nodes.input());
    put32(bytes, 40, layout.width());
    put32(bytes, 44, layout.height());
    put32(bytes, 48, layout.stride());
    put32(bytes, 52, layout.format() as u32);
    put32(
        bytes,
        56,
        u32::try_from(layout.bytes()).map_err(|_| Error::Layout)?,
    );
    Ok(())
}
fn parse_format(bytes: &[u8]) -> Result<Negotiated, Error> {
    let nodes = Nodes::new(u32_at(bytes, 32), u32_at(bytes, 36))?;
    let format = match u32_at(bytes, 52) {
        1 => Format::Bgrx,
        2 => Format::Rgbx,
        _ => return Err(Error::Layout),
    };
    let layout =
        Layout::new(u32_at(bytes, 40), u32_at(bytes, 44), format).map_err(|_| Error::Layout)?;
    if layout.stride() != u32_at(bytes, 48)
        || layout.bytes() != usize::try_from(u32_at(bytes, 56)).map_err(|_| Error::Layout)?
    {
        return Err(Error::Layout);
    }
    Ok(Negotiated::new(nodes, layout))
}

pub fn encode(identity: Identity, record: Record) -> Result<[u8; CONTROL_BYTES], Error> {
    let mut bytes = [0; CONTROL_BYTES];
    bytes[..4].copy_from_slice(b"LXCT");
    bytes[4..6].copy_from_slice(&1u16.to_be_bytes());
    bytes[6..8].copy_from_slice(&record.kind().to_be_bytes());
    put64(&mut bytes, 8, identity.operation());
    put64(&mut bytes, 16, identity.epoch());
    match record {
        Record::Hello(nodes) => {
            put32(&mut bytes, 32, nodes.source());
            put32(&mut bytes, 36, nodes.input());
            put32(
                &mut bytes,
                40,
                u32::try_from(MAX_RECORD_BYTES).map_err(|_| Error::Bounds)?,
            );
            put32(
                &mut bytes,
                44,
                u32::try_from(MAX_FRAME_BYTES).map_err(|_| Error::Bounds)?,
            );
            put32(&mut bytes, 48, CAPS);
        }
        Record::Format {
            generation,
            accepted,
        }
        | Record::FormatAccepted {
            generation,
            accepted,
        }
        | Record::Ready {
            generation,
            accepted,
        } => {
            put64(&mut bytes, 24, generation.get());
            put_format(&mut bytes, accepted)?;
        }
        Record::Credit {
            request,
            generation,
            frame_bytes,
        } => {
            frame_length(frame_bytes)?;
            put64(&mut bytes, 24, request.get());
            put64(&mut bytes, 32, generation.get());
            put32(&mut bytes, 40, frame_bytes);
        }
        Record::Ping {
            sequence,
            generation,
        }
        | Record::Pong {
            sequence,
            generation,
        } => {
            put64(&mut bytes, 24, sequence.get());
            put64(&mut bytes, 32, generation.get());
        }
        Record::Stop { sequence, reason } => {
            put64(&mut bytes, 24, sequence.get());
            put32(&mut bytes, 32, reason as u32);
        }
        Record::Stopped {
            sequence,
            generation,
            dequeued,
            queued,
            errors,
        } => {
            if dequeued != queued || errors != 0 {
                return Err(Error::Accounting);
            }
            put64(&mut bytes, 24, sequence.get());
            put64(&mut bytes, 32, generation.get());
            put64(&mut bytes, 40, dequeued);
            put64(&mut bytes, 48, queued);
            put32(&mut bytes, 56, errors);
        }
        Record::Failure {
            sequence,
            reason,
            stage,
        } => {
            put64(&mut bytes, 24, sequence);
            put32(&mut bytes, 32, reason as u32);
            put32(&mut bytes, 36, stage as u32);
        }
    }
    Ok(bytes)
}

/// Structural/identity/direction validation only; caller owns terminal policy.
pub fn decode(bytes: &[u8], expected: Identity, direction: Direction) -> Result<Record, Error> {
    if bytes.len() != CONTROL_BYTES {
        return Err(Error::Length);
    }
    if &bytes[..4] != b"LXCT" || bytes[4..6] != 1u16.to_be_bytes() {
        return Err(Error::Header);
    }
    let actual = Identity::new(u64_at(bytes, 8), u64_at(bytes, 16))?;
    if actual != expected {
        return Err(Error::Identity);
    }
    let sequence = u64_at(bytes, 24);
    let kind = u16::from_be_bytes(bytes[6..8].try_into().expect("checked kind"));
    let record = match kind {
        1 => {
            if sequence != 0 {
                return Err(Error::Sequence);
            }
            Record::Hello(Nodes::new(u32_at(bytes, 32), u32_at(bytes, 36))?)
        }
        2..=4 => {
            let generation = nonzero(sequence)?;
            let accepted = parse_format(bytes)?;
            match kind {
                2 => Record::Format {
                    generation,
                    accepted,
                },
                3 => Record::FormatAccepted {
                    generation,
                    accepted,
                },
                _ => Record::Ready {
                    generation,
                    accepted,
                },
            }
        }
        5 => Record::Credit {
            request: nonzero(sequence)?,
            generation: nonzero(u64_at(bytes, 32))?,
            frame_bytes: u32_at(bytes, 40),
        },
        6 => Record::Ping {
            sequence: nonzero(sequence)?,
            generation: nonzero(u64_at(bytes, 32))?,
        },
        7 => Record::Pong {
            sequence: nonzero(sequence)?,
            generation: nonzero(u64_at(bytes, 32))?,
        },
        8 => Record::Stop {
            sequence: nonzero(sequence)?,
            reason: StopReason::parse(u32_at(bytes, 32))?,
        },
        9 => Record::Stopped {
            sequence: nonzero(sequence)?,
            generation: nonzero(u64_at(bytes, 32))?,
            dequeued: u64_at(bytes, 40),
            queued: u64_at(bytes, 48),
            errors: u32_at(bytes, 56),
        },
        10 => Record::Failure {
            sequence,
            reason: FailureReason::parse(u32_at(bytes, 32))?,
            stage: Stage::parse(u32_at(bytes, 36))?,
        },
        _ => return Err(Error::Header),
    };
    if record.direction() != direction {
        return Err(Error::Direction);
    }
    if encode(expected, record)?.as_slice() != bytes {
        return Err(Error::Header);
    }
    Ok(record)
}

#[cfg(test)]
#[path = "production_control_codec_tests.rs"]
mod tests;
