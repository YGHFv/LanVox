//! Private child module of linux_fd_import. Original parser/custody types retained.
use super::*;
use std::io;
use std::os::fd::AsRawFd;
use std::process::Stdio;
fn io_error(error: Errno) -> io::Error {
    io::Error::from_raw_os_error(error.raw_os_error())
}
impl ImportReceiver {
    pub(crate) fn into_original_stdio(self) -> Stdio {
        self.channel.into()
    }
    /// The exclusively owned fd0 is supplied only by original fresh helper main.
    /// Shape and parent checks are not a replacement for original launcher provenance.
    pub(crate) fn production_from_stdin(channel: OwnedFd, parent: libc::pid_t) -> io::Result<Self> {
        use rustix::net::{getpeername, sockopt};
        if parent <= 1
            || unsafe { libc::getppid() } != parent
            || sockopt::socket_type(&channel).map_err(io_error)? != SocketType::SEQPACKET
            || sockopt::socket_domain(&channel).map_err(io_error)? != AddressFamily::UNIX
            || sockopt::socket_passcred(&channel).map_err(io_error)?
            || getpeername(&channel).map_err(io_error)?.is_none()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let fd = channel.as_raw_fd();
        // SAFETY: query-only F_GETFL; channel owns this exclusive live fd0.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if flags & libc::O_NONBLOCK == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut peer: libc::ucred = unsafe { std::mem::zeroed() };
        let mut length = std::mem::size_of_val(&peer) as libc::socklen_t;
        // SAFETY: exact initialized credential output and length; no option is changed.
        if unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut peer as *mut libc::ucred).cast(),
                &mut length,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        if length as usize != std::mem::size_of_val(&peer)
            || peer.pid != parent
            || peer.uid != unsafe { libc::getuid() }
            || peer.gid != unsafe { libc::getgid() }
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        rustix::io::fcntl_setfd(&channel, FdFlags::CLOEXEC).map_err(io_error)?;
        Ok(Self { channel })
    }
    pub(crate) fn production_announce_armed(&self) -> io::Result<()> {
        let count = rustix::net::send(
            &self.channel,
            b"LVREADY1",
            SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
        )
        .map_err(io_error)?;
        if count != 8 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }
    pub(crate) fn production_readable_now(&self) -> io::Result<bool> {
        let mut descriptor = libc::pollfd {
            fd: self.channel.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one initialized pollfd; zero timeout never waits on parent.
        if unsafe { libc::poll(&mut descriptor, 1, 0) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if descriptor.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        // HUP reaches unchanged receiving parser to classify EOF as terminal.
        Ok(descriptor.revents & (libc::POLLIN | libc::POLLHUP) != 0)
    }
}
impl ImportSender {
    pub(crate) fn try_original_arm(self) -> io::Result<ArmAttempt> {
        // Parent agent extracts the existing fixture parser once into this
        // private parent method and keeps the old fixture as its delegating caller.
        if self.try_receive_original_armed()? {
            Ok(ArmAttempt::Armed(ArmedSender(self)))
        } else {
            Ok(ArmAttempt::Pending(self))
        }
    }
}
