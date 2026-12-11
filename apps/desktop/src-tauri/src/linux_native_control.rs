//! Pure native-control protocol shared by the opt-in helper and actual tests.
//! LVNI bytes and public diagnostic behavior preserved; shared fixed transport.
pub(crate) use super::linux_fixed_control::validate_socket;
use super::linux_fixed_control::{invalid, send_record, try_receive, wait_readable};
use std::io;
use std::num::NonZeroU64;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};
const RECORD_LEN: usize = 32;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(2);
#[derive(Clone, Copy)]
#[repr(u16)]
pub(crate) enum Kind {
    ContextReady = 1,
    Call = 2,
    Connected = 3,
    Disconnect = 4,
    Disconnected = 5,
    Exit = 6,
}

pub(crate) fn record(operation: NonZeroU64, epoch: NonZeroU64, kind: Kind) -> [u8; RECORD_LEN] {
    let mut bytes = [0; RECORD_LEN];
    bytes[..4].copy_from_slice(b"LVNI");
    bytes[4..6].copy_from_slice(&1u16.to_be_bytes());
    bytes[6..8].copy_from_slice(&(kind as u16).to_be_bytes());
    bytes[8..16].copy_from_slice(&operation.get().to_be_bytes());
    bytes[16..24].copy_from_slice(&epoch.get().to_be_bytes());
    bytes
}

pub(crate) fn event(channel: &OwnedFd, bytes: &[u8; RECORD_LEN]) -> io::Result<()> {
    send_record(channel, bytes)
}

pub(crate) fn command(channel: &OwnedFd, expected: &[u8; RECORD_LEN]) -> io::Result<()> {
    command_until(channel, expected, Instant::now() + COMMAND_TIMEOUT)
}

fn command_until(
    channel: &OwnedFd,
    expected: &[u8; RECORD_LEN],
    deadline: Instant,
) -> io::Result<()> {
    loop {
        wait_readable(channel, deadline)?;
        match try_command(channel, expected) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// One nonblocking attempt; false means EAGAIN only. Shared transport drains
/// ancillary before exact LVNI record comparison, including malformed rights.
pub(crate) fn try_command(channel: &OwnedFd, expected: &[u8; RECORD_LEN]) -> io::Result<bool> {
    match try_receive::<RECORD_LEN>(channel)? {
        None => Ok(false),
        Some(bytes) if bytes == *expected => Ok(true),
        Some(_) => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{send, sockopt, AddressFamily, SendFlags, SocketType};
    use rustix::net::{
        sendmsg, socketpair, SendAncillaryBuffer, SendAncillaryMessage, SocketFlags,
    };
    use std::io::Read;
    use std::mem::MaybeUninit;
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;

    fn pair() -> (OwnedFd, OwnedFd) {
        socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )
        .unwrap()
    }

    fn expected() -> [u8; RECORD_LEN] {
        record(
            NonZeroU64::new(11).unwrap(),
            NonZeroU64::new(29).unwrap(),
            Kind::Call,
        )
    }

    fn reject_record(bytes: &[u8]) {
        let (sender, receiver) = pair();
        assert_eq!(
            send(&sender, bytes, SendFlags::NOSIGNAL).unwrap(),
            bytes.len()
        );
        assert_eq!(
            command(&receiver, &expected()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    fn reject_rights(count: usize, credentials: bool, wrong_record: bool) {
        let (sender, receiver) = pair();
        if credentials {
            sockopt::set_socket_passcred(&receiver, true).unwrap();
        }
        let (resource, mut peer) = UnixStream::pair().unwrap();
        peer.set_nonblocking(true).unwrap();
        let mut bytes = expected();
        if wrong_record {
            bytes[7] = Kind::Disconnect as u8;
        }
        {
            let descriptors: Vec<_> = (0..count).map(|_| resource.as_fd()).collect();
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(32))];
            let mut ancillary = SendAncillaryBuffer::new(&mut space);
            assert!(ancillary.push(SendAncillaryMessage::ScmRights(&descriptors)));
            assert_eq!(
                sendmsg(
                    &sender,
                    &[std::io::IoSlice::new(&bytes)],
                    &mut ancillary,
                    SendFlags::DONTWAIT | SendFlags::NOSIGNAL
                )
                .unwrap(),
                RECORD_LEN
            );
        }
        // Kernel queue now owns references; no local sender resource remains.
        drop(resource);
        assert_eq!(
            peer.read(&mut [0; 1]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            command(&receiver, &expected()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        // All delivered rights dropped by exact parser; CTRUNC-discarded rights
        // closed by Linux. EOF is checked while receiver still exists, so socket
        // teardown cannot disguise parser retention of a delivered descriptor.
        assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0);
    }

    /// Actual parser/socket tests, no FFI/PipeWire or substitute decoder.
    #[test]
    fn actual_seqpacket_control_matrix() {
        for kind in [
            Kind::ContextReady,
            Kind::Call,
            Kind::Connected,
            Kind::Disconnect,
            Kind::Disconnected,
            Kind::Exit,
        ] {
            let (sender, receiver) = pair();
            validate_socket(&receiver, SocketType::SEQPACKET).unwrap();
            let bytes = record(
                NonZeroU64::new(11).unwrap(),
                NonZeroU64::new(29).unwrap(),
                kind,
            );
            assert!(!try_command(&receiver, &bytes).unwrap());
            event(&sender, &bytes).unwrap();
            command(&receiver, &bytes).unwrap();
            assert!(!try_command(&receiver, &bytes).unwrap());
            // One successful consume, not a reusable readiness boolean.
            assert_eq!(
                command_until(&receiver, &bytes, Instant::now())
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::TimedOut
            );
        }
        for index in [0, 4, 6, 8, 16, 24, 31] {
            let mut bytes = expected();
            bytes[index] ^= 1;
            reject_record(&bytes);
        }
        let mut wrong_kind = expected();
        wrong_kind[7] = Kind::Disconnect as u8;
        reject_record(&wrong_kind);
        reject_record(&expected()[..RECORD_LEN - 1]);
        let mut oversized = [0; RECORD_LEN + 1];
        oversized[..RECORD_LEN].copy_from_slice(&expected());
        reject_record(&oversized); // Valid prefix must still reject MSG_TRUNC.
        let (sender, receiver) = pair();
        assert_eq!(send(&sender, &[], SendFlags::NOSIGNAL).unwrap(), 0);
        assert_eq!(
            command(&receiver, &expected()).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        let (sender, receiver) = pair();
        drop(sender); // Actual peer EOF, separate from zero-length record.
        assert_eq!(
            command(&receiver, &expected()).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );

        reject_rights(1, false, false);
        reject_rights(1, false, true);
        reject_rights(32, false, false); // Genuine ancillary capacity overflow.
        reject_rights(1, true, false); // Exposed credentials plus FD both drained.
        let (resource, _peer) = UnixStream::pair().unwrap();
        let resource: OwnedFd = resource.into();
        validate_socket(&resource, SocketType::STREAM).unwrap();
        let (_sender, receiver) = pair();
        assert_eq!(
            validate_socket(&receiver, SocketType::STREAM)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
}
