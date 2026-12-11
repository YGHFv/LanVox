//! LVSC64 diagnostic summaries only; no pixels, native FFI or authority.
use super::linux_fixed_control::{invalid, send_record, try_receive};
use std::io;
use std::num::NonZeroU64;
use std::os::fd::OwnedFd;

pub(crate) const RECORD_LEN: usize = 64;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Record {
    ConnectStart(u32),
    TakePattern,
    Quiesce,
    FinalStop,
    ContextReady,
    InputStarted(u32),
    PatternVerified {
        ordinal: u32,
        digest: [u8; 16],
        copied: u64,
    },
    Quiesced(Summary),
    Finished(Summary),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Summary {
    pub(crate) dequeued: u64,
    pub(crate) queued: u64,
    pub(crate) queue_errors: u64,
    pub(crate) copied: u64,
}

impl Record {
    fn kind(self) -> u16 {
        match self {
            Self::ConnectStart(_) => 1,
            Self::TakePattern => 2,
            Self::Quiesce => 3,
            Self::FinalStop => 4,
            Self::ContextReady => 5,
            Self::InputStarted(_) => 6,
            Self::PatternVerified { .. } => 7,
            Self::Quiesced(_) => 8,
            Self::Finished(_) => 9,
        }
    }
}

pub(crate) fn encode(operation: NonZeroU64, epoch: NonZeroU64, record: Record) -> [u8; RECORD_LEN] {
    let mut bytes = [0; RECORD_LEN];
    bytes[..4].copy_from_slice(b"LVSC");
    bytes[4..6].copy_from_slice(&1u16.to_be_bytes());
    bytes[6..8].copy_from_slice(&record.kind().to_be_bytes());
    bytes[8..16].copy_from_slice(&operation.get().to_be_bytes());
    bytes[16..24].copy_from_slice(&epoch.get().to_be_bytes());
    match record {
        Record::ConnectStart(node) | Record::InputStarted(node) => {
            bytes[32..36].copy_from_slice(&node.to_be_bytes())
        }
        Record::PatternVerified {
            ordinal,
            digest,
            copied,
        } => {
            bytes[32..36].copy_from_slice(&ordinal.to_be_bytes());
            bytes[36..52].copy_from_slice(&digest);
            bytes[52..60].copy_from_slice(&copied.to_be_bytes());
        }
        Record::Quiesced(summary) | Record::Finished(summary) => {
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
        Record::TakePattern | Record::Quiesce | Record::FinalStop | Record::ContextReady => {}
    }
    bytes
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes.try_into().expect("fixed record field"))
}
fn read_u64(bytes: &[u8]) -> u64 {
    u64::from_be_bytes(bytes.try_into().expect("fixed record field"))
}

pub(crate) fn decode(
    bytes: &[u8; RECORD_LEN],
    operation: NonZeroU64,
    epoch: NonZeroU64,
) -> io::Result<Record> {
    if bytes[..4] != *b"LVSC"
        || bytes[4..6] != 1u16.to_be_bytes()
        || read_u64(&bytes[8..16]) != operation.get()
        || read_u64(&bytes[16..24]) != epoch.get()
        || bytes[24..32] != [0; 8]
    {
        return Err(invalid());
    }
    let record = match u16::from_be_bytes(bytes[6..8].try_into().expect("kind field")) {
        1 | 6 => {
            let node = read_u32(&bytes[32..36]);
            if node == 0 || node == u32::MAX || bytes[36..] != [0; 28] {
                return Err(invalid());
            }
            if bytes[7] == 1 {
                Record::ConnectStart(node)
            } else {
                Record::InputStarted(node)
            }
        }
        2..=5 => {
            if bytes[32..] != [0; 32] {
                return Err(invalid());
            }
            match bytes[7] {
                2 => Record::TakePattern,
                3 => Record::Quiesce,
                4 => Record::FinalStop,
                _ => Record::ContextReady,
            }
        }
        7 => {
            let ordinal = read_u32(&bytes[32..36]);
            let copied = read_u64(&bytes[52..60]);
            if ordinal == 0 || ordinal >= 256 || copied == 0 || bytes[60..] != [0; 4] {
                return Err(invalid());
            }
            Record::PatternVerified {
                ordinal,
                digest: bytes[36..52].try_into().expect("digest field"),
                copied,
            }
        }
        8 | 9 => {
            let summary = Summary {
                dequeued: read_u64(&bytes[32..40]),
                queued: read_u64(&bytes[40..48]),
                queue_errors: read_u64(&bytes[48..56]),
                copied: read_u64(&bytes[56..64]),
            };
            if summary.queue_errors != 0
                || summary.dequeued != summary.queued
                || summary.copied < 2
                || summary.copied > summary.dequeued
            {
                return Err(invalid());
            }
            if bytes[7] == 8 {
                Record::Quiesced(summary)
            } else {
                Record::Finished(summary)
            }
        }
        _ => return Err(invalid()),
    };
    Ok(record)
}

pub(crate) fn send(
    channel: &OwnedFd,
    operation: NonZeroU64,
    epoch: NonZeroU64,
    record: Record,
) -> io::Result<()> {
    let bytes = encode(operation, epoch, record);
    // Outgoing messages obey the same metadata rules as incoming messages.
    decode(&bytes, operation, epoch)?;
    send_record(channel, &bytes)
}

pub(crate) fn try_receive_record(
    channel: &OwnedFd,
    operation: NonZeroU64,
    epoch: NonZeroU64,
) -> io::Result<Option<Record>> {
    try_receive::<RECORD_LEN>(channel)?
        .map(|bytes| decode(&bytes, operation, epoch))
        .transpose()
}

/// Strict next phase check used by the actual child and parent; no successful
/// record can be consumed repeatedly. EAGAIN is the only false outcome.
pub(crate) fn try_expected(
    channel: &OwnedFd,
    operation: NonZeroU64,
    epoch: NonZeroU64,
    expected: Record,
) -> io::Result<bool> {
    match try_receive_record(channel, operation, epoch)? {
        None => Ok(false),
        Some(record) if record == expected => Ok(true),
        Some(_) => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{
        send as raw_send, sendmsg, socketpair, sockopt, AddressFamily, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags, SocketFlags, SocketType,
    };
    use std::io::Read;
    use std::mem::MaybeUninit;
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;

    fn pair() -> (OwnedFd, OwnedFd) {
        socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )
        .unwrap()
    }
    fn ids() -> (NonZeroU64, NonZeroU64) {
        (NonZeroU64::new(7).unwrap(), NonZeroU64::new(11).unwrap())
    }
    fn reject(bytes: &[u8]) {
        let (tx, rx) = pair();
        let (op, epoch) = ids();
        raw_send(&tx, bytes, SendFlags::NOSIGNAL).unwrap();
        assert_eq!(
            try_receive_record(&rx, op, epoch).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    fn rights(count: usize, credentials: bool) {
        let (tx, rx) = pair();
        let (op, epoch) = ids();
        if credentials {
            sockopt::set_socket_passcred(&rx, true).unwrap();
        }
        let (resource, mut peer) = UnixStream::pair().unwrap();
        peer.set_nonblocking(true).unwrap();
        let bytes = encode(op, epoch, Record::TakePattern);
        {
            let descriptors: Vec<_> = (0..count).map(|_| resource.as_fd()).collect();
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(32))];
            let mut ancillary = SendAncillaryBuffer::new(&mut space);
            assert!(ancillary.push(SendAncillaryMessage::ScmRights(&descriptors)));
            assert_eq!(
                sendmsg(
                    &tx,
                    &[std::io::IoSlice::new(&bytes)],
                    &mut ancillary,
                    SendFlags::NOSIGNAL
                )
                .unwrap(),
                RECORD_LEN
            );
        }
        drop(resource);
        assert_eq!(
            peer.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            try_receive_record(&rx, op, epoch).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    }
    #[test]
    fn actual_seqpacket_stream_control_matrix() {
        let (op, epoch) = ids();
        let summary = Summary {
            dequeued: 4,
            queued: 4,
            queue_errors: 0,
            copied: 2,
        };
        for record in [
            Record::ConnectStart(42),
            Record::TakePattern,
            Record::Quiesce,
            Record::FinalStop,
            Record::ContextReady,
            Record::InputStarted(43),
            Record::PatternVerified {
                ordinal: 1,
                digest: [9; 16],
                copied: 1,
            },
            Record::Quiesced(summary),
            Record::Finished(summary),
        ] {
            let (tx, rx) = pair();
            assert!(!try_expected(&rx, op, epoch, record).unwrap());
            send(&tx, op, epoch, record).unwrap();
            assert!(try_expected(&rx, op, epoch, record).unwrap());
            assert!(!try_expected(&rx, op, epoch, record).unwrap());
        }
        let original = encode(op, epoch, Record::TakePattern);
        for index in [0, 4, 6, 8, 16, 24, 31, 32, 63] {
            let mut bytes = original;
            bytes[index] ^= 1;
            reject(&bytes);
        }
        reject(&original[..63]);
        let mut large = [0; 65];
        large[..64].copy_from_slice(&original);
        reject(&large);
        reject(&original[..32]); // LVNI-sized payload cannot enter LVSC.
                                 // Typed payload and summary constraints are checked by the real decoder.
        for record in [
            Record::ConnectStart(0),
            Record::InputStarted(u32::MAX),
            Record::PatternVerified {
                ordinal: 0,
                digest: [0; 16],
                copied: 1,
            },
            Record::PatternVerified {
                ordinal: 256,
                digest: [0; 16],
                copied: 1,
            },
            Record::PatternVerified {
                ordinal: 1,
                digest: [0; 16],
                copied: 0,
            },
            Record::Quiesced(Summary {
                queue_errors: 1,
                ..summary
            }),
            Record::Finished(Summary {
                queued: 3,
                ..summary
            }),
            Record::Quiesced(Summary {
                copied: 1,
                ..summary
            }),
            Record::Finished(Summary {
                copied: 5,
                ..summary
            }),
        ] {
            reject(&encode(op, epoch, record));
        }
        for record in [
            Record::ConnectStart(42),
            Record::PatternVerified {
                ordinal: 1,
                digest: [0; 16],
                copied: 1,
            },
        ] {
            let mut bytes = encode(op, epoch, record);
            bytes[63] = 1; // Variant-specific trailing reserved bytes.
            reject(&bytes);
        }
        let mut unknown = original;
        unknown[6..8].copy_from_slice(&10u16.to_be_bytes());
        reject(&unknown);
        let (tx, rx) = pair();
        send(&tx, op, epoch, Record::Quiesce).unwrap();
        assert_eq!(
            try_expected(&rx, op, epoch, Record::TakePattern)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        for empty_record in [false, true] {
            let (tx, rx) = pair();
            if empty_record {
                raw_send(&tx, &[], SendFlags::NOSIGNAL).unwrap();
            } else {
                drop(tx);
            }
            assert_eq!(
                try_receive_record(&rx, op, epoch).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
        }
        rights(1, false);
        rights(32, false);
        rights(1, true);
    }
}
