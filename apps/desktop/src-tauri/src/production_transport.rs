//! Linux-only factory-owned packet mechanics. No capture, identity or wait authority.
use std::io;
use std::mem;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};

pub const CONTROL_BYTES: usize = 64;
pub const MAX_RECORD_BYTES: usize = 65_536;
pub const HEADER_BYTES: usize = 64;

struct Channel(OwnedFd);
pub struct ParentChannels {
    control: Channel,
    data: Channel,
}
pub struct HelperChannels {
    control: Channel,
    data: Channel,
}
pub struct DataBuffer {
    bytes: Vec<u8>,
}
static STDIO_IMPORTED: AtomicBool = AtomicBool::new(false);

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl DataBuffer {
    pub fn new() -> io::Result<Self> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(MAX_RECORD_BYTES)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        bytes.resize(MAX_RECORD_BYTES, 0);
        Ok(Self { bytes })
    }
}

fn socket_pair() -> io::Result<(Channel, Channel)> {
    let mut fds = [-1; 2];
    // SAFETY: writable two-int output; success transfers exactly two new fds.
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
    // SAFETY: successful socketpair returned unique newly owned descriptors.
    let left = Channel(unsafe { OwnedFd::from_raw_fd(fds[0]) });
    let right = Channel(unsafe { OwnedFd::from_raw_fd(fds[1]) });
    validate(&left)?;
    validate(&right)?;
    Ok((left, right))
}

fn option(channel: &Channel, name: libc::c_int) -> io::Result<libc::c_int> {
    let mut value: libc::c_int = 0;
    let mut length = mem::size_of_val(&value) as libc::socklen_t;
    // SAFETY: exact initialized integer output and matching length storage.
    if unsafe {
        libc::getsockopt(
            channel.0.as_raw_fd(),
            libc::SOL_SOCKET,
            name,
            (&mut value as *mut libc::c_int).cast(),
            &mut length,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if length as usize != mem::size_of_val(&value) {
        return Err(invalid());
    }
    Ok(value)
}

fn validate(channel: &Channel) -> io::Result<()> {
    let fd = channel.0.as_raw_fd();
    // SAFETY: live owned fd, query-only fcntl calls.
    let status = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    let descriptor = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if status < 0 || descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut peer: libc::sockaddr_storage = unsafe { mem::zeroed() };
    let mut length = mem::size_of_val(&peer) as libc::socklen_t;
    // SAFETY: initialized address output and matching length.
    if unsafe {
        libc::getpeername(
            fd,
            (&mut peer as *mut libc::sockaddr_storage).cast(),
            &mut length,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if status & libc::O_NONBLOCK == 0
        || descriptor & libc::FD_CLOEXEC == 0
        || option(channel, libc::SO_TYPE)? != libc::SOCK_SEQPACKET
        || option(channel, libc::SO_DOMAIN)? != libc::AF_UNIX
        || option(channel, libc::SO_PASSCRED)? != 0
        || peer.ss_family as libc::c_int != libc::AF_UNIX
    {
        return Err(invalid());
    }
    let mut credentials: libc::ucred = unsafe { mem::zeroed() };
    let mut credential_length = mem::size_of_val(&credentials) as libc::socklen_t;
    // SAFETY: initialized fixed credential output on a live owned socket.
    if unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut credentials as *mut libc::ucred).cast(),
            &mut credential_length,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    // socketpair peer credentials describe the factory creator, not later exec
    // identity. UID/positive PID are shape checks, never creator authorization.
    if credential_length as usize != mem::size_of_val(&credentials)
        || credentials.pid <= 1
        || credentials.uid != unsafe { libc::geteuid() }
        || credentials.gid != unsafe { libc::getegid() }
    {
        return Err(invalid());
    }
    Ok(())
}

/// The only endpoint constructor. Shape validation alone never authorizes external fds.
pub fn factory() -> io::Result<(ParentChannels, HelperChannels)> {
    let (parent_control, helper_control) = socket_pair()?;
    let (parent_data, helper_data) = socket_pair()?;
    Ok((
        ParentChannels {
            control: parent_control,
            data: parent_data,
        },
        HelperChannels {
            control: helper_control,
            data: helper_data,
        },
    ))
}

fn send(channel: &Channel, header: &[u8], payload: &[u8]) -> io::Result<()> {
    let mut vectors = [
        libc::iovec {
            iov_base: header.as_ptr().cast_mut().cast(),
            iov_len: header.len(),
        },
        libc::iovec {
            iov_base: payload.as_ptr().cast_mut().cast(),
            iov_len: payload.len(),
        },
    ];
    let mut message: libc::msghdr = unsafe { mem::zeroed() };
    message.msg_iov = vectors.as_mut_ptr();
    message.msg_iovlen = if payload.is_empty() { 1 } else { 2 };
    // SAFETY: borrowed slices/vectors remain live; sendmsg reads them once, no ancillary.
    let sent = unsafe {
        libc::sendmsg(
            channel.0.as_raw_fd(),
            &message,
            libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
        )
    };
    if sent < 0 {
        return Err(io::Error::last_os_error());
    }
    if sent as usize != header.len() + payload.len() {
        return Err(io::ErrorKind::WriteZero.into());
    }
    Ok(())
}

/// Drops every complete delivered SCM_RIGHTS descriptor before any record validation.
/// Kernel closes rights omitted by MSG_CTRUNC. Any ancillary byte is rejected,
/// including unknown types which a high-level iterator might otherwise filter.
fn drain_rights(message: &libc::msghdr) {
    // SAFETY: message/control are initialized by recvmsg; CMSG macros stay within msg_controllen.
    unsafe {
        let mut item = libc::CMSG_FIRSTHDR(message);
        while !item.is_null() {
            let minimum = libc::CMSG_LEN(0) as usize;
            let length = (*item).cmsg_len as usize;
            if length < minimum {
                break;
            }
            if (*item).cmsg_level == libc::SOL_SOCKET && (*item).cmsg_type == libc::SCM_RIGHTS {
                let count = (length - minimum) / mem::size_of::<libc::c_int>();
                let data = libc::CMSG_DATA(item).cast::<libc::c_int>();
                for i in 0..count {
                    let fd = data.add(i).read_unaligned();
                    if fd >= 0 {
                        drop(OwnedFd::from_raw_fd(fd));
                    }
                }
            }
            item = libc::CMSG_NXTHDR(message, item);
        }
    }
}

fn receive(channel: &Channel, bytes: &mut [u8]) -> io::Result<Option<usize>> {
    // Aligned bounded control storage; enough for many rights, but never assumes no truncation.
    let mut control = [0usize; 64];
    let mut vector = libc::iovec {
        iov_base: bytes.as_mut_ptr().cast(),
        iov_len: bytes.len(),
    };
    let mut message: libc::msghdr = unsafe { mem::zeroed() };
    message.msg_iov = &mut vector;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = mem::size_of_val(&control);
    // SAFETY: exclusive writable buffer and aligned ancillary storage are live for this one call.
    let count = unsafe {
        libc::recvmsg(
            channel.0.as_raw_fd(),
            &mut message,
            libc::MSG_DONTWAIT | libc::MSG_CMSG_CLOEXEC,
        )
    };
    if count < 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::EAGAIN) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    drain_rights(&message);
    if message.msg_controllen != 0 || message.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0
    {
        return Err(invalid());
    }
    if count == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if count as usize > bytes.len() {
        return Err(invalid());
    }
    Ok(Some(count as usize))
}

fn receive_control(channel: &Channel) -> io::Result<Option<[u8; CONTROL_BYTES]>> {
    let mut bytes = [0; CONTROL_BYTES];
    match receive(channel, &mut bytes)? {
        None => Ok(None),
        Some(CONTROL_BYTES) => Ok(Some(bytes)),
        Some(_) => Err(invalid()),
    }
}

impl ParentChannels {
    /// Actual original owned endpoint, one syscall; never imports or exposes fds.
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(super) fn qualification_disconnect_control(&self) -> io::Result<()> {
        // SAFETY: exclusively owned live factory socket; shutdown retains fd custody.
        if unsafe { libc::shutdown(self.control.0.as_raw_fd(), libc::SHUT_RDWR) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    pub fn send_control(&self, bytes: &[u8; CONTROL_BYTES]) -> io::Result<()> {
        send(&self.control, bytes, &[])
    }
    pub fn receive_control(&self) -> io::Result<Option<[u8; CONTROL_BYTES]>> {
        receive_control(&self.control)
    }
    pub fn receive_data<'a>(&self, buffer: &'a mut DataBuffer) -> io::Result<Option<&'a [u8]>> {
        Ok(receive(&self.data, &mut buffer.bytes)?.map(|length| &buffer.bytes[..length]))
    }
    /// EAGAIN only: an instantaneous observation, never a future data barrier.
    /// A consumed packet, EOF or malformed transport is terminal for NoFrame.
    pub fn data_empty_now(&self, buffer: &mut DataBuffer) -> io::Result<bool> {
        match self.receive_data(buffer)? {
            None => Ok(true),
            Some(_) => Err(invalid()),
        }
    }
}

impl HelperChannels {
    /// Import only original launcher-installed fd1(control)/fd2(data), once.
    ///
    /// # Safety
    /// Fresh helper must already have validated original exclusive LVFD stdin
    /// setup, PDEATHSIG and parent/launcher provenance. Import both channels
    /// BEFORE announcing LVREADY1/ARMED or accepting the actual FD handoff. Caller transfers exclusive fd1
    /// and fd2 ownership, has no Rust stdio locks/writers or other fd owners,
    /// and never logs to stdout/stderr afterward. Shape/peercred cannot prove
    /// this launch provenance. Do not expose this entry to application callers.
    pub unsafe fn from_original_stdio(expected_parent: libc::pid_t) -> io::Result<Self> {
        if STDIO_IMPORTED.swap(true, Ordering::AcqRel) {
            return Err(invalid());
        }
        if expected_parent <= 1 || expected_parent != unsafe { libc::getppid() } {
            return Err(invalid());
        }
        // SAFETY: caller transfers exact fixed original stdio fds exclusively.
        let control = Channel(unsafe { OwnedFd::from_raw_fd(1) });
        let data = Channel(unsafe { OwnedFd::from_raw_fd(2) });
        for channel in [&control, &data] {
            // Command installs stdio without CLOEXEC; restore it in this owner
            // before validating. Never duplicate or clear NONBLOCK.
            if unsafe { libc::fcntl(channel.0.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                return Err(io::Error::last_os_error());
            }
            validate(channel)?;
            let mut peer: libc::ucred = unsafe { mem::zeroed() };
            let mut length = mem::size_of_val(&peer) as libc::socklen_t;
            // SAFETY: exact initialized credential output on owned fixed fd.
            if unsafe {
                libc::getsockopt(
                    channel.0.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_PEERCRED,
                    (&mut peer as *mut libc::ucred).cast(),
                    &mut length,
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
            if length as usize != mem::size_of_val(&peer) || peer.pid != expected_parent {
                return Err(invalid());
            }
        }
        let mut identities = [(0, 0); 3];
        for (index, fd) in [0, 1, 2].into_iter().enumerate() {
            let mut status: libc::stat = unsafe { mem::zeroed() };
            // SAFETY: fixed original live descriptor and initialized stat output.
            if unsafe { libc::fstat(fd, &mut status) } != 0 {
                return Err(io::Error::last_os_error());
            }
            identities[index] = (status.st_dev, status.st_ino);
        }
        if identities[0] == identities[1]
            || identities[0] == identities[2]
            || identities[1] == identities[2]
        {
            return Err(invalid());
        }
        if expected_parent != unsafe { libc::getppid() } {
            return Err(invalid());
        }
        Ok(Self { control, data })
    }
    /// Irreversibly move the two factory child endpoints into original Command
    /// stdout(control)/stderr(data). LVFD stdin remains original launch-owned.
    /// No duplicated fd, pre_exec hook or external-fd import is provided.
    pub fn into_stdio(self) -> (std::process::Stdio, std::process::Stdio) {
        (self.control.0.into(), self.data.0.into())
    }
    pub fn send_control(&self, bytes: &[u8; CONTROL_BYTES]) -> io::Result<()> {
        send(&self.control, bytes, &[])
    }
    pub fn receive_control(&self) -> io::Result<Option<[u8; CONTROL_BYTES]>> {
        receive_control(&self.control)
    }
    /// Header and payload borrow caller-owned storage; EAGAIN never consumes it.
    /// Codec/phase/currentness validation belongs to the original helper driver.
    pub fn send_data(&self, header: &[u8; HEADER_BYTES], payload: &[u8]) -> io::Result<()> {
        if payload.is_empty() || payload.len() > MAX_RECORD_BYTES - HEADER_BYTES {
            return Err(invalid());
        }
        send(&self.data, header, payload)
    }
}

#[cfg(test)]
#[path = "production_transport_tests.rs"]
mod tests;
