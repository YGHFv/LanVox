//! Trusted launch adapter only; not an arbitrary inherited-socket parser.
use super::*;
use std::io;
use std::os::fd::AsRawFd;
use std::process::Stdio;

const ARMED: &[u8; 8] = b"LVREADY1";

fn error(value: impl std::fmt::Debug) -> io::Error {
    io::Error::other(format!("FD import fixture: {value:?}"))
}

fn readable(fd: &OwnedFd) -> io::Result<()> {
    let mut poll = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid initialized pollfd, borrowed descriptor stays owned.
    let result = unsafe { libc::poll(&mut poll, 1, 2_000) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    if result == 0 {
        return Err(io::ErrorKind::TimedOut.into());
    }
    if poll.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
        return Err(io::ErrorKind::ConnectionAborted.into());
    }
    // HUP is allowed through to recvmsg to classify actual EOF with no record.
    Ok(())
}

impl ImportReceiver {
    /// Consumes the private factory endpoint. Command must be dropped after spawn.
    pub(crate) fn fixture_into_stdio(self) -> Stdio {
        Stdio::from(self.channel)
    }

    /// Only the fresh fixture main may supply its exclusively owned fd0.
    /// Checks shape, not launcher authorization. No stdin duplicate is created.
    pub(crate) fn fixture_from_stdin(channel: OwnedFd) -> io::Result<Self> {
        use rustix::net::{getpeername, sockopt};
        if sockopt::socket_type(&channel).map_err(error)? != SocketType::SEQPACKET
            || sockopt::socket_domain(&channel).map_err(error)? != AddressFamily::UNIX
            || sockopt::socket_passcred(&channel).map_err(error)?
            || getpeername(&channel).map_err(error)?.is_none()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // SAFETY: F_GETFL does not take a variadic argument; channel is owned.
        let flags = unsafe { libc::fcntl(channel.as_raw_fd(), libc::F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if flags & libc::O_NONBLOCK == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // Stdio's fd0 is intentionally inherited; restore CLOEXEC without dup.
        rustix::io::fcntl_setfd(&channel, FdFlags::CLOEXEC).map_err(error)?;
        Ok(Self { channel })
    }

    /// Called only after PDEATHSIG registration and parent check in fresh main.
    pub(crate) fn fixture_announce_armed(&self) -> io::Result<()> {
        let sent = rustix::net::send(
            &self.channel,
            ARMED,
            SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
        )
        .map_err(error)?;
        if sent != ARMED.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }

    pub(crate) fn fixture_wait_readable(&self) -> io::Result<()> {
        // The caller then invokes the unchanged consuming C8a parser once.
        readable(&self.channel)
    }
}

impl ImportSender {
    pub(crate) fn fixture_wait_armed(&self) -> io::Result<()> {
        readable(&self.channel)?;
        let mut bytes = [0; ARMED.len()];
        let mut space = [MaybeUninit::uninit();
            rustix::cmsg_space!(ScmRights(MAX_RECEIVED_FDS), ScmCredentials(1))];
        let mut ancillary = RecvAncillaryBuffer::new(&mut space);
        let message = recvmsg(
            &self.channel,
            &mut [IoSliceMut::new(&mut bytes)],
            &mut ancillary,
            RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC,
        )
        .map_err(error)?;
        let mut unexpected = false;
        for control in ancillary.drain() {
            unexpected = true;
            if let RecvAncillaryMessage::ScmRights(descriptors) = control {
                // Close every actually delivered capability even on rejection.
                for descriptor in descriptors {
                    drop(descriptor);
                }
            }
        }
        if unexpected
            || message
                .flags
                .intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC)
            || message.bytes != ARMED.len()
            || &bytes != ARMED
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
}
