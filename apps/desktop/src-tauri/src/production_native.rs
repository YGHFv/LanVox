//! Single-thread native ownership. Unexpected exits deliberately have no generic post-transfer Drop.
use super::production_native_abi::{Config, Empty, Format, Status};
use std::io;
use std::marker::PhantomData;
use std::os::fd::{IntoRawFd, OwnedFd};
use std::ptr::NonNull;
use std::rc::Rc;

#[repr(C)]
struct Opaque {
    _private: [u8; 0],
}
extern "C" {
    fn lvnc_create(config: *const Config) -> *mut Opaque;
    fn lvnc_connect_fd(owner: *mut Opaque, rawfd: libc::c_int);
    fn lvnc_start(owner: *mut Opaque) -> libc::c_int;
    fn lvnc_step(owner: *mut Opaque, status: *mut Status) -> libc::c_int;
    fn lvnc_format_status(owner: *mut Opaque, format: *mut Format) -> libc::c_int;
    fn lvnc_accept_format(owner: *mut Opaque, format: *const Format) -> libc::c_int;
    fn lvnc_arm_credit(owner: *mut Opaque, request: u64, generation: u64) -> libc::c_int;
    fn lvnc_read_chunk(
        owner: *mut Opaque,
        request: u64,
        generation: u64,
        offset: u32,
        destination: *mut libc::c_void,
        capacity: usize,
        count: *mut u32,
    ) -> libc::c_int;
    fn lvnc_commit_chunk(
        owner: *mut Opaque,
        request: u64,
        generation: u64,
        offset: u32,
        count: u32,
    ) -> libc::c_int;
    fn lvnc_cancel_empty(
        owner: *mut Opaque,
        request: u64,
        generation: u64,
        receipt: *mut Empty,
    ) -> libc::c_int;
    fn lvnc_stop(owner: *mut Opaque, status: *mut Status) -> libc::c_int;
    fn lvnc_disconnect(owner: *mut Opaque);
    fn lvnc_destroy(owner: *mut Opaque);
}
fn result(code: libc::c_int) -> io::Result<()> {
    if code < 0 {
        Err(io::Error::from_raw_os_error(
            code.checked_neg().unwrap_or(libc::EIO),
        ))
    } else if code == 0 {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}
pub struct Setup {
    owner: Option<NonNull<Opaque>>,
    _not_send_sync: PhantomData<Rc<()>>,
}
impl Setup {
    pub fn new(config: Config) -> io::Result<Self> {
        // SAFETY: fixed reprC config lives through call; C copies and validates it.
        let owner =
            NonNull::new(unsafe { lvnc_create(&config) }).ok_or_else(io::Error::last_os_error)?;
        Ok(Self {
            owner: Some(owner),
            _not_send_sync: PhantomData,
        })
    }
    pub fn connect(mut self, resource: OwnedFd) -> Connected {
        let owner = self.owner.take().expect("exclusive pre-transfer owner");
        let raw = resource.into_raw_fd();
        // SAFETY: IMMEDIATE irreversible transfer. No allocation, fallible call,
        // cleanup or reconstruction occurs between into_raw_fd and Cconnect.
        unsafe { lvnc_connect_fd(owner.as_ptr(), raw) };
        Connected {
            owner,
            _not_send_sync: PhantomData,
        }
    }
}
impl Drop for Setup {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.take() {
            // SAFETY: creating-thread-only owner has never received a raw FD.
            unsafe { lvnc_destroy(owner.as_ptr()) };
        }
    }
}
pub struct Connected {
    owner: NonNull<Opaque>,
    _not_send_sync: PhantomData<Rc<()>>,
}
impl Connected {
    pub fn start(&mut self) -> io::Result<()> {
        // SAFETY: exclusive creating-thread owner, original core connected once.
        result(unsafe { lvnc_start(self.owner.as_ptr()) })
    }
    pub fn step(&mut self) -> io::Result<Status> {
        let mut status = Status::default();
        // SAFETY: exclusive owner and fixed writable reprC output.
        result(unsafe { lvnc_step(self.owner.as_ptr(), &mut status) })?;
        Ok(status)
    }
    pub fn format(&mut self) -> io::Result<Option<Format>> {
        let mut format = Format::default();
        // SAFETY: metadata-only call with fixed output, no borrowed pixels.
        match unsafe { lvnc_format_status(self.owner.as_ptr(), &mut format) } {
            0 => Ok(None),
            1 => Ok(Some(format)),
            code if code < 0 => {
                result(code)?;
                unreachable!()
            }
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }
    pub fn accept(&mut self, format: &Format) -> io::Result<()> {
        // SAFETY: C compares the exact first normalized metadata by value.
        result(unsafe { lvnc_accept_format(self.owner.as_ptr(), format) })
    }
    pub fn arm(&mut self, request: u64, generation: u64) -> io::Result<()> {
        // SAFETY: driver serialized the exact new credit; C checks all native state.
        result(unsafe { lvnc_arm_credit(self.owner.as_ptr(), request, generation) })
    }
    pub fn read(
        &mut self,
        request: u64,
        generation: u64,
        offset: u32,
        payload: &mut [u8],
    ) -> io::Result<u32> {
        let mut count = 0;
        // SAFETY: bounded exclusive destination; no native storage pointer escapes.
        result(unsafe {
            lvnc_read_chunk(
                self.owner.as_ptr(),
                request,
                generation,
                offset,
                payload.as_mut_ptr().cast(),
                payload.len(),
                &mut count,
            )
        })?;
        if count == 0 || count as usize > payload.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(count)
    }
    pub fn commit(
        &mut self,
        request: u64,
        generation: u64,
        offset: u32,
        count: u32,
    ) -> io::Result<()> {
        // SAFETY: called only after exact whole-record transport success.
        result(unsafe {
            lvnc_commit_chunk(self.owner.as_ptr(), request, generation, offset, count)
        })
    }
    pub fn cancel_empty(&mut self, request: u64, generation: u64) -> io::Result<Option<Empty>> {
        let mut receipt = Empty::default();
        // SAFETY: C verifies same-thread original armed state and monotonic100ms origin.
        let code =
            unsafe { lvnc_cancel_empty(self.owner.as_ptr(), request, generation, &mut receipt) };
        if code == -libc::EAGAIN {
            return Ok(None);
        }
        result(code)?;
        if receipt.request != request
            || receipt.generation != generation
            || receipt.errors != 0
            || receipt.reserved != 0
            || receipt.dequeued != receipt.queued
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some(receipt))
    }
    pub fn stop(&mut self) -> io::Result<Status> {
        let mut status = Status::default();
        // SAFETY: driver latches terminal before this once-only transition.
        result(unsafe { lvnc_stop(self.owner.as_ptr(), &mut status) })?;
        if status.phase != 4
            || status.error != 0
            || status.dequeued != status.queued
            || status.queue_errors != 0
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(status)
    }
    pub fn finish(self) {
        // SAFETY: only caller after actual successful stop; exact teardown once.
        // Native exits if this ownership stage is invalid.
        unsafe {
            lvnc_disconnect(self.owner.as_ptr());
            lvnc_destroy(self.owner.as_ptr());
        }
    }
}
// No Drop for Connected: every abnormal path proceeds to fresh-process exit.
// This is not parent resource release or a substitute for actual child wait.
