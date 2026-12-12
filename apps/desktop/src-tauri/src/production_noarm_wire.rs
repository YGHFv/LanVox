//! Fixed diagnostic records only; never production LXCT or authority.
#[path = "production_native_abi.rs"]
pub mod abi;
use abi::{Format, Status};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

pub const OPERATION: u64 = 7;
pub const EPOCH: u64 = 11;
pub const OBSERVE_NS: u64 = 3_000_000_000;
pub const BYTES: usize = 128;
pub enum Record {
    Ready(Format),
    Sample {
        status: Status,
        elapsed_ns: u64,
        steps: u64,
    },
    Stop,
    Stopped(Status),
}
pub fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
pub fn live(status: Status, input: u32) -> io::Result<()> {
    if status.dequeued != 0
        || status.queued != 0
        || status.queue_errors != 0
        || status.copied != 0
        || status.request != 0
        || status.generation != 1
        || status.phase != 0
        || status.input_node != input
        || !matches!(status.stream_state, 2 | 3)
        || status.error != 0
    {
        return Err(invalid());
    }
    Ok(())
}
pub fn stopped(status: Status) -> io::Result<()> {
    if status.dequeued != 0
        || status.queued != 0
        || status.queue_errors != 0
        || status.copied != 0
        || status.request != 0
        || status.generation != 1
        || status.phase != 4
        || status.error != 0
    {
        return Err(invalid());
    }
    Ok(())
}
pub fn format(value: Format, source: u32) -> io::Result<()> {
    if !(1..=i32::MAX as u32).contains(&source)
        || value.source_node != source
        || !(1..=i32::MAX as u32).contains(&value.input_node)
        || value.input_node == source
        || (
            value.width,
            value.height,
            value.stride,
            value.format,
            value.bytes,
            value.reserved,
            value.generation,
        ) != (256, 128, 1024, 1, 131072, 0, 1)
    {
        return Err(invalid());
    }
    Ok(())
}
fn put32(bytes: &mut [u8], at: usize, n: u32) {
    bytes[at..at + 4].copy_from_slice(&n.to_be_bytes());
}
fn put64(bytes: &mut [u8], at: usize, n: u64) {
    bytes[at..at + 8].copy_from_slice(&n.to_be_bytes());
}
fn get32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
}
fn get64(bytes: &[u8], at: usize) -> u64 {
    u64::from_be_bytes(bytes[at..at + 8].try_into().unwrap())
}
fn status_write(bytes: &mut [u8], s: Status) {
    for (i, n) in [
        s.dequeued,
        s.queued,
        s.queue_errors,
        s.copied,
        s.request,
        s.generation,
    ]
    .into_iter()
    .enumerate()
    {
        put64(bytes, 32 + i * 8, n);
    }
    for (i, n) in [s.phase, s.input_node, s.stream_state, s.error]
        .into_iter()
        .enumerate()
    {
        put32(bytes, 80 + i * 4, n);
    }
}
fn status_read(b: &[u8]) -> Status {
    Status {
        dequeued: get64(b, 32),
        queued: get64(b, 40),
        queue_errors: get64(b, 48),
        copied: get64(b, 56),
        request: get64(b, 64),
        generation: get64(b, 72),
        phase: get32(b, 80),
        input_node: get32(b, 84),
        stream_state: get32(b, 88),
        error: get32(b, 92),
    }
}
pub fn encode(record: Record) -> [u8; BYTES] {
    let mut b = [0; BYTES];
    b[..4].copy_from_slice(b"LVNA");
    b[4..6].copy_from_slice(&1u16.to_be_bytes());
    put64(&mut b, 8, OPERATION);
    put64(&mut b, 16, EPOCH);
    let kind: u16 = match record {
        Record::Ready(f) => {
            for (i, n) in [
                f.source_node,
                f.input_node,
                f.width,
                f.height,
                f.stride,
                f.format,
                f.bytes,
                f.reserved,
            ]
            .into_iter()
            .enumerate()
            {
                put32(&mut b, 32 + i * 4, n);
            }
            put64(&mut b, 64, f.generation);
            1
        }
        Record::Sample {
            status,
            elapsed_ns,
            steps,
        } => {
            status_write(&mut b, status);
            put64(&mut b, 96, elapsed_ns);
            put64(&mut b, 104, steps);
            2
        }
        Record::Stop => 3,
        Record::Stopped(s) => {
            status_write(&mut b, s);
            4
        }
    };
    b[6..8].copy_from_slice(&kind.to_be_bytes());
    b
}
pub fn decode(b: &[u8; BYTES]) -> io::Result<Record> {
    if &b[..6] != b"LVNA\0\x01"
        || get64(b, 8) != OPERATION
        || get64(b, 16) != EPOCH
        || b[24..32] != [0; 8]
    {
        return Err(invalid());
    }
    let record = match u16::from_be_bytes(b[6..8].try_into().unwrap()) {
        1 if b[72..].iter().all(|n| *n == 0) => Record::Ready(Format {
            source_node: get32(b, 32),
            input_node: get32(b, 36),
            width: get32(b, 40),
            height: get32(b, 44),
            stride: get32(b, 48),
            format: get32(b, 52),
            bytes: get32(b, 56),
            reserved: get32(b, 60),
            generation: get64(b, 64),
        }),
        2 if b[112..].iter().all(|n| *n == 0) => Record::Sample {
            status: status_read(b),
            elapsed_ns: get64(b, 96),
            steps: get64(b, 104),
        },
        3 if b[32..].iter().all(|n| *n == 0) => Record::Stop,
        4 if b[96..].iter().all(|n| *n == 0) => Record::Stopped(status_read(b)),
        _ => return Err(invalid()),
    };
    Ok(record)
}
pub fn pair() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1; 2];
    // SAFETY: initialized two-fd output; successful socketpair creates two unique owners.
    if unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
            fds.as_mut_ptr(),
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok((unsafe { OwnedFd::from_raw_fd(fds[0]) }, unsafe {
        OwnedFd::from_raw_fd(fds[1])
    }))
}
pub fn validate(channel: &OwnedFd, parent: libc::pid_t) -> io::Result<()> {
    let fd = channel.as_raw_fd();
    let mut peer: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of_val(&peer) as libc::socklen_t;
    // SAFETY: exact initialized credential and option outputs; query-only calls.
    if unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut peer as *mut libc::ucred).cast(),
            &mut len,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if len as usize != std::mem::size_of_val(&peer)
        || peer.pid != parent
        || peer.uid != unsafe { libc::getuid() }
        || peer.gid != unsafe { libc::getgid() }
    {
        return Err(invalid());
    }
    for (option, want) in [
        (libc::SO_TYPE, libc::SOCK_SEQPACKET),
        (libc::SO_DOMAIN, libc::AF_UNIX),
        (libc::SO_PASSCRED, 0),
    ] {
        let mut value: libc::c_int = 0;
        let mut len = std::mem::size_of_val(&value) as libc::socklen_t;
        if unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                option,
                (&mut value as *mut libc::c_int).cast(),
                &mut len,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        if len as usize != std::mem::size_of_val(&value) || value != want {
            return Err(invalid());
        }
    }
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if flags & libc::O_NONBLOCK == 0 {
        return Err(invalid());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
pub fn send(channel: &OwnedFd, record: Record) -> io::Result<()> {
    let bytes = encode(record);
    // SAFETY: live exclusive owned socket and exact initialized readable bytes.
    let got = unsafe {
        libc::send(
            channel.as_raw_fd(),
            bytes.as_ptr().cast(),
            bytes.len(),
            libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
        )
    };
    if got < 0 {
        return Err(io::Error::last_os_error());
    }
    if got as usize != BYTES {
        return Err(io::ErrorKind::WriteZero.into());
    }
    Ok(())
}
pub fn receive(channel: &OwnedFd) -> io::Result<Option<Record>> {
    let mut bytes = [0; BYTES];
    let mut ancillary = [0usize; 64];
    let mut vector = libc::iovec {
        iov_base: bytes.as_mut_ptr().cast(),
        iov_len: bytes.len(),
    };
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut vector;
    msg.msg_iovlen = 1;
    msg.msg_control = ancillary.as_mut_ptr().cast();
    msg.msg_controllen = std::mem::size_of_val(&ancillary);
    // SAFETY: live owned socket, initialized writable buffers and aligned ancillary storage.
    let got = unsafe {
        libc::recvmsg(
            channel.as_raw_fd(),
            &mut msg,
            libc::MSG_DONTWAIT | libc::MSG_CMSG_CLOEXEC,
        )
    };
    if got < 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::WouldBlock {
            Ok(None)
        } else {
            Err(error)
        };
    }
    // Drain delivered rights before any record validation; reject ALL ancillary bytes.
    let mut cmsg = unsafe { libc::CMSG_FIRSTHDR(&msg) };
    while !cmsg.is_null() {
        let h = unsafe { &*cmsg };
        let prefix = unsafe { libc::CMSG_LEN(0) } as usize;
        if h.cmsg_len < prefix {
            break;
        }
        if h.cmsg_level == libc::SOL_SOCKET && h.cmsg_type == libc::SCM_RIGHTS {
            let count = (h.cmsg_len - prefix) / std::mem::size_of::<libc::c_int>();
            let data = unsafe { libc::CMSG_DATA(cmsg) }.cast::<libc::c_int>();
            for i in 0..count {
                let fd = unsafe { data.add(i).read_unaligned() };
                if fd >= 0 {
                    drop(unsafe { OwnedFd::from_raw_fd(fd) });
                }
            }
        }
        cmsg = unsafe { libc::CMSG_NXTHDR(&msg, cmsg) };
    }
    if got == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if got as usize != BYTES
        || msg.msg_controllen != 0
        || msg.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0
    {
        return Err(invalid());
    }
    decode(&bytes).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diagnostic_rejects_identity_reserved_and_unknown_kind() {
        let canonical = encode(Record::Stop);
        assert!(matches!(decode(&canonical).unwrap(), Record::Stop));
        for at in [0, 4, 7, 8, 16, 24, 32, 127] {
            let mut malformed = canonical;
            malformed[at] ^= 0x80;
            assert!(decode(&malformed).is_err(), "mutated diagnostic byte {at}");
        }
    }
    #[test]
    fn noarm_fact_rejects_each_native_progress_counter_and_request() {
        let healthy = Status {
            generation: 1,
            input_node: 9,
            stream_state: 3,
            ..Status::default()
        };
        live(healthy, 9).unwrap();
        for status in [
            Status {
                dequeued: 1,
                ..healthy
            },
            Status {
                queued: 1,
                ..healthy
            },
            Status {
                copied: 1,
                ..healthy
            },
            Status {
                queue_errors: 1,
                ..healthy
            },
            Status {
                request: 1,
                ..healthy
            },
            Status {
                phase: 1,
                ..healthy
            },
            Status {
                generation: 2,
                ..healthy
            },
            Status {
                input_node: 10,
                ..healthy
            },
            Status {
                error: 1,
                ..healthy
            },
        ] {
            assert!(live(status, 9).is_err());
        }
        let stopped = Status {
            phase: 4,
            ..healthy
        };
        super::stopped(stopped).unwrap();
        assert!(super::stopped(healthy).is_err());
    }
    #[test]
    fn diagnostic_transport_has_distinct_pending_record_and_eof() {
        let (parent, child) = pair().unwrap();
        assert!(receive(&parent).unwrap().is_none());
        send(&child, Record::Stop).unwrap();
        assert!(matches!(receive(&parent).unwrap(), Some(Record::Stop)));
        drop(child);
        assert!(receive(&parent).is_err());
    }
    #[test]
    fn diagnostic_transport_rejects_short_and_truncated_records() {
        for length in [1, BYTES - 1, BYTES + 1] {
            let (parent, child) = pair().unwrap();
            let bytes = [0u8; BYTES + 1];
            // SAFETY: owned socket and initialized bounded read-only source.
            assert_eq!(
                unsafe {
                    libc::send(
                        child.as_raw_fd(),
                        bytes.as_ptr().cast(),
                        length,
                        libc::MSG_NOSIGNAL,
                    )
                },
                length as isize
            );
            assert!(receive(&parent).is_err());
        }
    }

    #[test]
    fn diagnostic_rejects_rights_and_closes_the_delivered_writer() {
        let (parent, child) = pair().unwrap();
        let mut pipe = [-1; 2];
        // SAFETY: initialized two-fd output; successful call creates unique owners.
        assert_eq!(
            unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) },
            0
        );
        let reader = unsafe { OwnedFd::from_raw_fd(pipe[0]) };
        let writer = unsafe { OwnedFd::from_raw_fd(pipe[1]) };
        let bytes = encode(Record::Stop);
        let mut control = [0usize; 8];
        let mut vector = libc::iovec {
            iov_base: bytes.as_ptr().cast_mut().cast(),
            iov_len: bytes.len(),
        };
        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &mut vector;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen =
            unsafe { libc::CMSG_SPACE(std::mem::size_of::<i32>() as u32) } as usize;
        // SAFETY: aligned ancillary allocation exceeds CMSG_SPACE for one live fd.
        unsafe {
            let header = libc::CMSG_FIRSTHDR(&msg);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<i32>() as u32) as usize;
            libc::CMSG_DATA(header)
                .cast::<i32>()
                .write_unaligned(writer.as_raw_fd());
            assert_eq!(
                libc::sendmsg(child.as_raw_fd(), &msg, libc::MSG_NOSIGNAL),
                BYTES as isize
            );
        }
        drop(writer);
        assert!(receive(&parent).is_err());
        let mut byte = 0u8;
        // EOF proves the delivered pipe writer was closed during rejection.
        assert_eq!(
            unsafe { libc::read(reader.as_raw_fd(), (&mut byte as *mut u8).cast(), 1) },
            0
        );
    }
}
