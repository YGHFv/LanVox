//! Private fixed-record mechanics shared by diagnostic protocols, no native FFI.
use rustix::io::Errno;
use rustix::net::{
    getpeername, recvmsg, send, sockopt, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage,
    RecvFlags, ReturnFlags, SendFlags, SocketType,
};
use std::io::{self, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, OwnedFd};
use std::time::Instant;

fn system(error: Errno) -> io::Error {
    io::Error::from_raw_os_error(error.raw_os_error())
}

pub(crate) fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

pub(crate) fn validate_socket(channel: &OwnedFd, expected: SocketType) -> io::Result<()> {
    // Shape is not launcher authorization. Unknown ancillary filtered by
    // rustix cannot be identified; factory socket options remain constrained.
    if sockopt::socket_type(channel).map_err(system)? != expected
        || sockopt::socket_domain(channel).map_err(system)? != AddressFamily::UNIX
        || sockopt::socket_passcred(channel).map_err(system)?
        || getpeername(channel).map_err(system)?.is_none()
    {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn send_record<const N: usize>(channel: &OwnedFd, bytes: &[u8; N]) -> io::Result<()> {
    // Single bounded send, no ancillary, no retries even on EINTR/EAGAIN.
    if send(channel, bytes, SendFlags::DONTWAIT | SendFlags::NOSIGNAL).map_err(system)? != N {
        return Err(io::ErrorKind::WriteZero.into());
    }
    Ok(())
}

pub(crate) fn wait_readable(channel: &OwnedFd, deadline: Instant) -> io::Result<()> {
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(io::ErrorKind::TimedOut.into());
        };
        let milliseconds = remaining.as_millis().saturating_add(1).min(2_000) as i32;
        let mut descriptor = libc::pollfd {
            fd: channel.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: initialized single descriptor, owned throughout this call.
        let result = unsafe { libc::poll(&mut descriptor, 1, milliseconds) };
        if result < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if result == 0 {
            continue;
        }
        if descriptor.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        // HUP must pass through recvmsg for terminal EOF/drain handling.
        return Ok(());
    }
}

/// EAGAIN is the only Pending outcome. All delivered rights are dropped before
/// flags/length/header validation, while the receiving endpoint remains alive.
pub(crate) fn try_receive<const N: usize>(channel: &OwnedFd) -> io::Result<Option<[u8; N]>> {
    let mut bytes = [0; N];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(8), ScmCredentials(1))];
    let mut ancillary = RecvAncillaryBuffer::new(&mut space);
    let message = match recvmsg(
        channel,
        &mut [IoSliceMut::new(&mut bytes)],
        &mut ancillary,
        RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC,
    ) {
        Ok(message) => message,
        Err(Errno::AGAIN) => return Ok(None),
        Err(error) => return Err(system(error)),
    };
    let mut unexpected = false;
    for control in ancillary.drain() {
        unexpected = true;
        if let RecvAncillaryMessage::ScmRights(descriptors) = control {
            for descriptor in descriptors {
                drop(descriptor);
            }
        }
    }
    if unexpected
        || message
            .flags
            .intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC)
    {
        return Err(invalid());
    }
    // Empty SEQPACKET and actual EOF cannot be distinguished: both terminal.
    if message.bytes == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if message.bytes != N {
        return Err(invalid());
    }
    Ok(Some(bytes))
}
