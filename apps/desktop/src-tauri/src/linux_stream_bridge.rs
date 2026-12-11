//! Private factory coordination only. No pixels, FD payload or process authority.
use super::linux_fixed_control::{invalid, send_record, try_receive};
use std::io;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Record {
    Prepared,
    SourceReady {
        node: u32,
        port: u32,
        remaining_ms: u32,
    },
    HelperAnnounced {
        helper: u32,
        connector: u32,
    },
    LinkActive {
        client: u32,
        node: u32,
        port: u32,
        link: u32,
    },
    StopSource,
    SourceWait {
        dequeued: u64,
        queued: u64,
        errors: u64,
        filled: u64,
    },
}

pub(crate) fn encode(record: Record) -> [u8; 64] {
    let mut bytes = [0; 64];
    bytes[..4].copy_from_slice(b"LVSB");
    bytes[4..6].copy_from_slice(&1u16.to_be_bytes());
    bytes[8..16].copy_from_slice(&7u64.to_be_bytes());
    bytes[16..24].copy_from_slice(&11u64.to_be_bytes());
    let (kind, fields): (u16, Vec<u32>) = match record {
        Record::Prepared => (1, vec![]),
        Record::SourceReady {
            node,
            port,
            remaining_ms,
        } => (2, vec![node, port, remaining_ms]),
        Record::HelperAnnounced { helper, connector } => (3, vec![helper, connector]),
        Record::LinkActive {
            client,
            node,
            port,
            link,
        } => (4, vec![client, node, port, link]),
        Record::StopSource => (5, vec![]),
        Record::SourceWait {
            dequeued,
            queued,
            errors,
            filled,
        } => {
            for (i, value) in [dequeued, queued, errors, filled].into_iter().enumerate() {
                bytes[32 + i * 8..40 + i * 8].copy_from_slice(&value.to_be_bytes());
            }
            (6, vec![])
        }
    };
    bytes[6..8].copy_from_slice(&kind.to_be_bytes());
    for (i, value) in fields.into_iter().enumerate() {
        bytes[32 + i * 4..36 + i * 4].copy_from_slice(&value.to_be_bytes());
    }
    bytes
}

pub(crate) fn decode(bytes: &[u8; 64]) -> io::Result<Record> {
    let u32_at = |offset| u32::from_be_bytes(bytes[offset..offset + 4].try_into().expect("field"));
    let u64_at = |offset| u64::from_be_bytes(bytes[offset..offset + 8].try_into().expect("field"));
    let id = |value| value != 0 && value != u32::MAX;
    if bytes[..4] != *b"LVSB"
        || bytes[4..6] != 1u16.to_be_bytes()
        || u64_at(8) != 7
        || u64_at(16) != 11
        || bytes[24..32] != [0; 8]
    {
        return Err(invalid());
    }
    let record = match u16::from_be_bytes(bytes[6..8].try_into().expect("kind")) {
        1 if bytes[32..] == [0; 32] => Record::Prepared,
        2 if id(u32_at(32))
            && id(u32_at(36))
            && u32_at(32) != u32_at(36)
            && (1..=8_000).contains(&u32_at(40))
            && bytes[44..] == [0; 20] =>
        {
            Record::SourceReady {
                node: u32_at(32),
                port: u32_at(36),
                remaining_ms: u32_at(40),
            }
        }
        3 if (2..=i32::MAX as u32).contains(&u32_at(32))
            && (2..=i32::MAX as u32).contains(&u32_at(36))
            && u32_at(32) != u32_at(36)
            && bytes[40..] == [0; 24] =>
        {
            Record::HelperAnnounced {
                helper: u32_at(32),
                connector: u32_at(36),
            }
        }
        4 if [32, 36, 40, 44]
            .into_iter()
            .all(|offset| id(u32_at(offset)))
            && bytes[48..] == [0; 16] =>
        {
            Record::LinkActive {
                client: u32_at(32),
                node: u32_at(36),
                port: u32_at(40),
                link: u32_at(44),
            }
        }
        5 if bytes[32..] == [0; 32] => Record::StopSource,
        6 if u64_at(32) == u64_at(40)
            && u64_at(48) == 0
            && u64_at(56) >= 2
            && u64_at(56) < 256
            && u64_at(56) <= u64_at(32) =>
        {
            Record::SourceWait {
                dequeued: u64_at(32),
                queued: u64_at(40),
                errors: u64_at(48),
                filled: u64_at(56),
            }
        }
        _ => return Err(invalid()),
    };
    if encode(record) != *bytes {
        return Err(invalid());
    }
    Ok(record)
}

pub(crate) fn send(channel: &OwnedFd, record: Record) -> io::Result<()> {
    let bytes = encode(record);
    decode(&bytes)?;
    send_record(channel, &bytes)
}

pub(crate) async fn receive(channel: &OwnedFd, deadline: Instant) -> io::Result<Record> {
    let end = deadline.min(Instant::now() + Duration::from_secs(2));
    loop {
        if Instant::now() >= end {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match try_receive::<64>(channel) {
            Ok(Some(bytes)) => return decode(&bytes),
            Ok(None) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_bridge_metadata_and_phase_records() {
        use rustix::net::{socketpair, AddressFamily, SocketFlags, SocketType};
        let (sender, receiver) = socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )
        .unwrap();
        assert!(try_receive::<64>(&receiver).unwrap().is_none());
        let records = [
            Record::Prepared,
            Record::SourceReady {
                node: 4,
                port: 5,
                remaining_ms: 7000,
            },
            Record::HelperAnnounced {
                helper: 100,
                connector: 101,
            },
            Record::LinkActive {
                client: 6,
                node: 7,
                port: 8,
                link: 9,
            },
            Record::StopSource,
            Record::SourceWait {
                dequeued: 3,
                queued: 3,
                errors: 0,
                filled: 2,
            },
        ];
        for record in records {
            let bytes = encode(record);
            assert_eq!(decode(&bytes).unwrap(), record);
            send_record(&sender, &bytes).unwrap();
            let actual = try_receive::<64>(&receiver).unwrap().unwrap();
            assert_eq!(decode(&actual).unwrap(), record);
            // Every header field is exact: wrong magic/version/operation/epoch/
            // reserved/unknown kind cannot masquerade as an expected phase.
            for offset in [0, 4, 6, 8, 16, 24, 31] {
                let mut bad = bytes;
                bad[offset] ^= 0x80;
                send_record(&sender, &bad).unwrap();
                let actual = try_receive::<64>(&receiver).unwrap().unwrap();
                assert!(decode(&actual).is_err());
            }
        }
        for record in [
            Record::SourceReady {
                node: 0,
                port: 5,
                remaining_ms: 1,
            },
            Record::SourceReady {
                node: 4,
                port: 4,
                remaining_ms: 1,
            },
            Record::SourceReady {
                node: 4,
                port: 5,
                remaining_ms: 8001,
            },
            Record::HelperAnnounced {
                helper: 1,
                connector: 101,
            },
            Record::HelperAnnounced {
                helper: 100,
                connector: 100,
            },
            Record::SourceWait {
                dequeued: 3,
                queued: 2,
                errors: 0,
                filled: 2,
            },
            Record::SourceWait {
                dequeued: 3,
                queued: 3,
                errors: 1,
                filled: 2,
            },
            Record::SourceWait {
                dequeued: 3,
                queued: 3,
                errors: 0,
                filled: 4,
            },
        ] {
            assert!(decode(&encode(record)).is_err());
        }
        let mut extra = encode(Record::Prepared);
        extra[63] = 1;
        assert!(decode(&extra).is_err());
        let mut unknown = encode(Record::Prepared);
        unknown[7] = 255;
        assert!(decode(&unknown).is_err());
        // A repeated prior phase is a real extra packet, never a completion.
        send_record(&sender, &encode(Record::Prepared)).unwrap();
        assert!(try_receive::<64>(&receiver).unwrap().is_some());
        drop(sender);
        assert_eq!(
            try_receive::<64>(&receiver).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}

/// Terminal factory half-close only after native owners and original cleanup.
/// Any extra record is failure; EOF is an additional transport assertion and
/// never substitutes for either actual process wait or the Session receipt.
pub(crate) async fn terminal_eof(channel: &OwnedFd) -> io::Result<()> {
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        if Instant::now() >= end {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match try_receive::<64>(channel) {
            Ok(None) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Ok(Some(_)) => return Err(invalid()),
            Err(e) => return Err(e),
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}
