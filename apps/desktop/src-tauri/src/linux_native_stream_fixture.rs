//! Opt-in fresh-main stream qualification only. No frame IPC or ingress.
use super::linux_fixed_control::invalid;
use super::linux_native_control::validate_socket;
use super::linux_stream_control::{self as control, Record, Summary};
use rustix::io::{fcntl_setfd, FdFlags};
use rustix::net::SocketType;
use sha2::{Digest, Sha256};
use std::ffi::CString;
use std::io::{self, Write};
use std::marker::PhantomData;
use std::num::NonZeroU64;
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd};
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::{Duration, Instant};

const WIDTH: usize = 32;
const HEIGHT: usize = 24;
const BYTES: usize = WIDTH * HEIGHT * 4;
const COMMAND_BUDGET: Duration = Duration::from_secs(2);

#[repr(C)]
struct NativeInit {
    _opaque: [u8; 0],
}
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Stats {
    dequeued: u64,
    queued: u64,
    queue_errors: u64,
    copied: u64,
    full_drops: u64,
    node_id: u32,
    format_ok: libc::c_int,
}
unsafe extern "C" {
    fn lanvox_native_init_create_stream(
        marker: *const libc::c_char,
        operation: u64,
    ) -> *mut NativeInit;
    fn lanvox_native_init_connect(
        owner: *mut NativeInit,
        remote_fd: libc::c_int,
        early: libc::c_int,
    );
    fn lanvox_native_stream_start(owner: *mut NativeInit, source_node: u32) -> libc::c_int;
    fn lanvox_native_stream_step(owner: *mut NativeInit) -> libc::c_int;
    fn lanvox_native_stream_take(
        owner: *mut NativeInit,
        pixels: *mut libc::c_void,
        capacity: usize,
        stats: *mut Stats,
    ) -> libc::c_int;
    fn lanvox_native_stream_quiesce(owner: *mut NativeInit, stats: *mut Stats) -> libc::c_int;
    fn lanvox_native_stream_stop(owner: *mut NativeInit, stats: *mut Stats) -> libc::c_int;
    fn lanvox_native_init_disconnect(owner: *mut NativeInit);
    fn lanvox_native_init_destroy(owner: *mut NativeInit);
}

struct Context {
    pointer: NonNull<NativeInit>,
    _same_thread: PhantomData<Rc<()>>,
}
impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: creating thread only. Live core on an unexpected unwind makes
        // the shim exit89; not arbitrary panic-safe native cleanup.
        unsafe { lanvox_native_init_destroy(self.pointer.as_ptr()) };
    }
}
fn checked(result: libc::c_int) -> io::Result<()> {
    if result < 0 {
        Err(io::Error::from_raw_os_error(
            result.checked_neg().unwrap_or(libc::EIO),
        ))
    } else {
        Ok(())
    }
}
fn stage_deadline(total: Instant) -> io::Result<Instant> {
    if Instant::now() >= total {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(total.min(Instant::now() + COMMAND_BUDGET))
}
fn tick(pointer: *mut NativeInit) -> io::Result<()> {
    // SAFETY: live same-thread entered stream, never invoked after quiesce.
    checked(unsafe { lanvox_native_stream_step(pointer) })
}
fn wait_command(
    channel: &OwnedFd,
    operation: NonZeroU64,
    epoch: NonZeroU64,
    expected: Record,
    pointer: Option<*mut NativeInit>,
    total: Instant,
) -> io::Result<()> {
    let deadline = stage_deadline(total)?;
    loop {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        // Process live native errors before accepting the next healthy phase.
        if let Some(pointer) = pointer {
            tick(pointer)?;
        }
        if control::try_expected(channel, operation, epoch, expected)? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn sample(pointer: *mut NativeInit, pixels: &mut [u8; BYTES]) -> io::Result<(bool, Stats)> {
    let mut stats = Stats::default();
    // SAFETY: original thread, fixed owned writable array and exact ABI stats.
    let result = unsafe {
        lanvox_native_stream_take(
            pointer,
            pixels.as_mut_ptr().cast(),
            pixels.len(),
            &mut stats,
        )
    };
    checked(result)?;
    if result > 1 {
        return Err(invalid());
    }
    Ok((result == 1, stats))
}
fn pattern(pixels: &[u8; BYTES], prior: u32) -> io::Result<(u32, [u8; 16])> {
    let n = pixels[0];
    if n == 0 || u32::from(n) <= prior {
        return Err(invalid());
    }
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let offset = (y * WIDTH + x) * 4;
            let expected = [
                (x as u8).wrapping_add(n),
                y as u8 ^ n,
                (x as u8)
                    .wrapping_add(y as u8)
                    .wrapping_add(n.wrapping_mul(3)),
                255,
            ];
            if pixels[offset..offset + 4] != expected {
                return Err(invalid());
            }
        }
    }
    let digest = Sha256::digest(pixels);
    Ok((
        u32::from(n),
        digest[..16].try_into().expect("SHA256 prefix"),
    ))
}
fn summary(stats: Stats) -> io::Result<Summary> {
    if stats.queue_errors != 0
        || stats.dequeued != stats.queued
        || stats.copied < 2
        || stats.copied > stats.dequeued
        || stats.full_drops > stats.dequeued - stats.copied
        || stats.format_ok != 1
    {
        return Err(invalid());
    }
    Ok(Summary {
        dequeued: stats.dequeued,
        queued: stats.queued,
        queue_errors: stats.queue_errors,
        copied: stats.copied,
    })
}

/// Caller provides the original fresh-main absolute8s deadline (alarm9 remains
/// independent), imported sole remote owner and unique fd1 control owner. Caller
/// already validated expected-parent/PDEATHSIG and original PortalStream target.
/// Never acquires fd0, reconnects, duplicates a remote FD, or resets total time.
pub(crate) fn execute(
    resource: OwnedFd,
    channel: OwnedFd,
    operation: NonZeroU64,
    epoch: NonZeroU64,
    source_node: u32,
    marker: &str,
    deadline: Instant,
) -> io::Result<u8> {
    if channel.as_raw_fd() != libc::STDOUT_FILENO
        || resource.as_raw_fd() == channel.as_raw_fd()
        || source_node == 0
        || source_node == u32::MAX
        || marker.len() != 32
        || !marker
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(invalid());
    }
    stage_deadline(deadline)?;
    validate_socket(&channel, SocketType::SEQPACKET)?;
    validate_socket(&resource, SocketType::STREAM)?;
    // SAFETY: fcntl no variadic argument for F_GETFL, exclusively owned fd.
    let flags = unsafe { libc::fcntl(channel.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if flags & libc::O_NONBLOCK == 0 {
        return Err(invalid());
    }
    fcntl_setfd(&channel, FdFlags::CLOEXEC).map_err(io::Error::from)?;
    let marker = CString::new(marker).map_err(|_| invalid())?;
    // SAFETY: NUL-terminated validated fixed marker; no native remote transfer.
    let pointer =
        NonNull::new(unsafe { lanvox_native_init_create_stream(marker.as_ptr(), operation.get()) })
            .ok_or_else(|| io::Error::other("stream context setup failed"))?;
    let context = Context {
        pointer,
        _same_thread: PhantomData,
    };
    let pointer = context.pointer.as_ptr();
    control::send(&channel, operation, epoch, Record::ContextReady)?;
    wait_command(
        &channel,
        operation,
        epoch,
        Record::ConnectStart(source_node),
        None,
        deadline,
    )?;
    let raw = resource.into_raw_fd();
    // SAFETY: immediate irreversible native transfer; no raw reconstruction or
    // fallible operation in between. NULL terminates inside the fresh process.
    unsafe { lanvox_native_init_connect(pointer, raw, 0) };

    let mut phase = "stream-start";
    let mut pattern_attempt = 0u8;
    let result = (|| -> io::Result<Summary> {
        // SAFETY: successfully connected same-thread owner, exactly one start.
        checked(unsafe { lanvox_native_stream_start(pointer, source_node) })?;
        phase = "input-node";
        let mut pixels = [0; BYTES];
        let mut prefetched = None;
        let start_deadline = stage_deadline(deadline)?;
        let node = loop {
            if Instant::now() >= start_deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            tick(pointer)?;
            let (available, stats) = sample(pointer, &mut pixels)?;
            if available {
                prefetched = Some((pixels, stats));
            }
            if stats.node_id != 0 && stats.node_id != u32::MAX {
                break stats.node_id;
            }
            if prefetched.is_some() {
                return Err(invalid());
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        phase = "input-started";
        control::send(&channel, operation, epoch, Record::InputStarted(node))?;
        let mut prior = 0;
        let mut prior_copied = 0;
        for _ in 0..2 {
            pattern_attempt += 1;
            phase = "take-command";
            wait_command(
                &channel,
                operation,
                epoch,
                Record::TakePattern,
                Some(pointer),
                deadline,
            )?;
            phase = "pattern-copy";
            let frame_deadline = stage_deadline(deadline)?;
            let stats = loop {
                if Instant::now() >= frame_deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                if let Some((frame, stats)) = prefetched.take() {
                    pixels = frame;
                    break stats;
                }
                tick(pointer)?;
                let (available, stats) = sample(pointer, &mut pixels)?;
                if available {
                    break stats;
                }
                std::thread::sleep(Duration::from_millis(1));
            };
            phase = "pattern-counters";
            if stats.node_id != node
                || stats.format_ok != 1
                || stats.queue_errors != 0
                || stats.dequeued != stats.queued
                || stats.copied <= prior_copied
            {
                return Err(invalid());
            }
            phase = "pattern-bytes";
            let (ordinal, digest) = pattern(&pixels, prior)?;
            prior = ordinal;
            prior_copied = stats.copied;
            phase = "pattern-report";
            control::send(
                &channel,
                operation,
                epoch,
                Record::PatternVerified {
                    ordinal,
                    digest,
                    copied: stats.copied,
                },
            )?;
        }
        phase = "quiesce-command";
        wait_command(
            &channel,
            operation,
            epoch,
            Record::Quiesce,
            Some(pointer),
            deadline,
        )?;
        phase = "quiesce-native";
        let mut stats = Stats::default();
        // SAFETY: healthy original-thread stream; no further native dispatch.
        checked(unsafe { lanvox_native_stream_quiesce(pointer, &mut stats) })?;
        let quiesced = summary(stats)?;
        phase = "quiesce-report";
        control::send(&channel, operation, epoch, Record::Quiesced(quiesced))?;
        // Crucial: None means PRIVATE CONTROL ONLY, even after server exit.
        phase = "final-stop-command";
        wait_command(
            &channel,
            operation,
            epoch,
            Record::FinalStop,
            None,
            deadline,
        )?;
        phase = "stop-native";
        // SAFETY: once after quiesce, same thread, no intervening dispatch.
        checked(unsafe { lanvox_native_stream_stop(pointer, &mut stats) })?;
        let finished = summary(stats)?;
        if finished != quiesced {
            return Err(invalid());
        }
        // SAFETY: stopped stream/left loop; exact connected original core once.
        unsafe { lanvox_native_init_disconnect(pointer) };
        Ok(finished)
    })();
    let finished = match result {
        Ok(finished) => finished,
        Err(error) => {
            // Fixed enum/scalars only; retain the same fatal native error path.
            let _ = writeln!(
                std::io::stderr().lock(),
                "lanvox-stream-error phase={phase} pattern={pattern_attempt} kind={:?} errno={}",
                error.kind(),
                error.raw_os_error().unwrap_or(0)
            );
            // SAFETY: fresh diagnostic helper only. Never guess raw ownership
            // or run generic RAII recovery after irreversible native transfer.
            unsafe { libc::_exit(90) }
        }
    };
    // Disconnected owner; actual destroy finishes before final event.
    drop(context);
    // Final event is evidence of local calls, never substitute for Owner wait.
    stage_deadline(deadline)?;
    control::send(&channel, operation, epoch, Record::Finished(finished))?;
    Ok(0)
}
