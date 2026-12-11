//! LXCT v2 structural extension. NoFrame is not permission, liveness or cancellation success.
use super::production_control_codec as v1;
use std::num::NonZeroU64;
pub use v1::{Direction, Error, Identity};
pub const CONTROL_BYTES: usize = v1::CONTROL_BYTES;
pub const CAPS: u32 = 7;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record {
    Existing(v1::Record),
    NoFrame {
        request: NonZeroU64,
        generation: NonZeroU64,
        dequeued: u64,
        queued: u64,
        errors: u32,
    },
}
impl Record {
    pub fn direction(self) -> Direction {
        match self {
            Self::Existing(record) => record.direction(),
            Self::NoFrame { .. } => Direction::ToParent,
        }
    }
}
fn put64(bytes: &mut [u8; CONTROL_BYTES], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_be_bytes());
}
fn get64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_be_bytes(
        bytes[offset..offset + 8]
            .try_into()
            .expect("checked record"),
    )
}
fn get32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("checked record"),
    )
}
pub fn encode(identity: Identity, record: Record) -> Result<[u8; CONTROL_BYTES], Error> {
    match record {
        Record::Existing(record) => {
            let mut bytes = v1::encode(identity, record)?;
            bytes[4..6].copy_from_slice(&2u16.to_be_bytes());
            if matches!(record, v1::Record::Hello(_)) {
                bytes[48..52].copy_from_slice(&CAPS.to_be_bytes());
            }
            Ok(bytes)
        }
        Record::NoFrame {
            request,
            generation,
            dequeued,
            queued,
            errors,
        } => {
            if dequeued != queued || errors != 0 {
                return Err(Error::Accounting);
            }
            let mut bytes = [0; CONTROL_BYTES];
            bytes[..4].copy_from_slice(b"LXCT");
            bytes[4..6].copy_from_slice(&2u16.to_be_bytes());
            bytes[6..8].copy_from_slice(&11u16.to_be_bytes());
            put64(&mut bytes, 8, identity.operation());
            put64(&mut bytes, 16, identity.epoch());
            put64(&mut bytes, 24, request.get());
            put64(&mut bytes, 32, generation.get());
            put64(&mut bytes, 40, dequeued);
            put64(&mut bytes, 48, queued);
            Ok(bytes)
        }
    }
}
/// Caller must validate actual native empty-disarm/capabilities and checked ticket cancellation.
pub fn decode(bytes: &[u8], expected: Identity, direction: Direction) -> Result<Record, Error> {
    if bytes.len() != CONTROL_BYTES {
        return Err(Error::Length);
    }
    if &bytes[..4] != b"LXCT" || bytes[4..6] != 2u16.to_be_bytes() {
        return Err(Error::Header);
    }
    if Identity::new(get64(bytes, 8), get64(bytes, 16))? != expected {
        return Err(Error::Identity);
    }
    let kind = u16::from_be_bytes(bytes[6..8].try_into().expect("checked record"));
    let record = if kind == 11 {
        if direction != Direction::ToParent {
            return Err(Error::Direction);
        }
        Record::NoFrame {
            request: NonZeroU64::new(get64(bytes, 24)).ok_or(Error::Sequence)?,
            generation: NonZeroU64::new(get64(bytes, 32)).ok_or(Error::Sequence)?,
            dequeued: get64(bytes, 40),
            queued: get64(bytes, 48),
            errors: get32(bytes, 56),
        }
    } else {
        let mut old = [0; CONTROL_BYTES];
        old.copy_from_slice(bytes);
        old[4..6].copy_from_slice(&1u16.to_be_bytes());
        if kind == 1 {
            if get32(bytes, 48) != CAPS {
                return Err(Error::Header);
            }
            old[48..52].copy_from_slice(&v1::CAPS.to_be_bytes());
        }
        Record::Existing(v1::decode(&old, expected, direction)?)
    };
    if encode(expected, record)?.as_slice() != bytes {
        return Err(Error::Header);
    }
    Ok(record)
}
#[cfg(test)]
#[path = "production_control_v2_tests.rs"]
mod tests;
