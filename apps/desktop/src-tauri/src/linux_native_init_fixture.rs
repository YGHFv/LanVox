//! Opt-in fresh-exec diagnostic only. This module never owns or duplicates fd0.
//! `execute` receives the sole fd1 owner from the trusted fresh-main branch, after
//! the existing expected-parent/PDEATHSIG/alarm/import validation. No dispatch,
//! stream, server handshake, frames, or production approval is implied.
use super::linux_native_control::{command, event, record, validate_socket, Kind};
use rustix::io::{fcntl_setfd, FdFlags};
use rustix::net::SocketType;
use std::io;
use std::marker::PhantomData;
use std::num::NonZeroU64;
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd};
use std::ptr::NonNull;
use std::rc::Rc;
const POST_TRANSFER_FAILURE: i32 = 90;
#[repr(C)]
struct NativeInit {
    _opaque: [u8; 0],
}

unsafe extern "C" {
    fn lanvox_native_init_create() -> *mut NativeInit;
    fn lanvox_native_init_connect(owner: *mut NativeInit, remote_fd: i32, early: i32);
    fn lanvox_native_init_disconnect(owner: *mut NativeInit);
    fn lanvox_native_init_destroy(owner: *mut NativeInit);
}

/// All calls, including destruction, remain on the fresh main thread.
struct Context {
    pointer: Option<NonNull<NativeInit>>,
    _same_thread: PhantomData<Rc<()>>,
}

impl Context {
    fn create() -> io::Result<Self> {
        // SAFETY: fixed public shim ABI; no remote FD is transferred here.
        let pointer = NonNull::new(unsafe { lanvox_native_init_create() })
            .ok_or_else(|| io::Error::other("native diagnostic context setup failed"))?;
        Ok(Self {
            pointer: Some(pointer),
            _same_thread: PhantomData,
        })
    }

    fn destroy(mut self) {
        // A completed protocol has disconnected already. Option prevents any
        // later Rust Drop from calling destroy twice. No active-core cleanup.
        if let Some(pointer) = self.pointer.take() {
            // SAFETY: exact context owner, original thread, disconnected core.
            unsafe { lanvox_native_init_destroy(pointer.as_ptr()) };
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        if let Some(pointer) = self.pointer.take() {
            // SAFETY: exclusive original-thread owner. Ordinary early errors
            // occur before connect. The C shim exits89 if an unexpected unwind
            // attempts destruction with a live core; this is not panic recovery.
            unsafe { lanvox_native_init_destroy(pointer.as_ptr()) };
        }
    }
}

fn control_from_stdout(channel: OwnedFd) -> io::Result<OwnedFd> {
    // The fresh-main caller must move its unique fd1 owner, never std::io::stdout
    // or a duplicate; native mode must not print to stdout after this point.
    if channel.as_raw_fd() != libc::STDOUT_FILENO {
        return Err(io::ErrorKind::InvalidData.into());
    }
    validate_socket(&channel, SocketType::SEQPACKET)?;
    // SAFETY: F_GETFL has no variadic argument and channel stays owned.
    let flags = unsafe { libc::fcntl(channel.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if flags & libc::O_NONBLOCK == 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    fcntl_setfd(&channel, FdFlags::CLOEXEC).map_err(io::Error::from)?;
    Ok(channel)
}

fn exit_protocol_failure() -> ! {
    // SAFETY: dedicated fresh diagnostic executable only. No Rust/native
    // destructors or guessed raw-FD reclaim after the irreversible transfer.
    unsafe { libc::_exit(POST_TRANSFER_FAILURE) }
}

/// Fresh-main-only execution. `resource` is the unchanged C8a parser output;
/// `control` is the exclusive inherited fd1 endpoint. All correlation is fixed
/// before native transfer; a numeric operation/epoch is not authorization.
/// Caller already armed parent death/alarm. This function never acquires fd0.
pub(crate) fn execute(
    resource: OwnedFd,
    control: OwnedFd,
    operation: NonZeroU64,
    epoch: NonZeroU64,
    early: bool,
) -> io::Result<u8> {
    let control = control_from_stdout(control)?;
    validate_socket(&resource, SocketType::STREAM)?;
    let context_ready = record(operation, epoch, Kind::ContextReady);
    let call = record(operation, epoch, Kind::Call);
    let connected = record(operation, epoch, Kind::Connected);
    let disconnect = record(operation, epoch, Kind::Disconnect);
    let disconnected = record(operation, epoch, Kind::Disconnected);
    let exit = record(operation, epoch, Kind::Exit);
    let early = i32::from(early);
    let context = Context::create()?;
    // Capture pointer while ownership is still ordinary and before raw FD.
    let pointer = context.pointer.ok_or(io::ErrorKind::InvalidData)?.as_ptr();
    event(&control, &context_ready)?;
    command(&control, &call)?;

    let raw = resource.into_raw_fd();
    // SAFETY: irreversible transfer to exact C owner on original thread. No
    // fallible work/OwnedFd reconstruction/close/log between conversion and call.
    // NULL/error exits inside C; this returns only on successful nonNULL core.
    unsafe { lanvox_native_init_connect(pointer, raw, early) };

    if event(&control, &connected).is_err() || command(&control, &disconnect).is_err() {
        exit_protocol_failure();
    }
    // SAFETY: connect returned success, exactly one disconnect on creating thread.
    unsafe { lanvox_native_init_disconnect(pointer) };
    if event(&control, &disconnected).is_err() || command(&control, &exit).is_err() {
        exit_protocol_failure();
    }
    context.destroy();
    Ok(0)
}
