//! Private Linux-only single-use socketpair import; opt-in trusted fixture handoff.
// This private pre-integration slice has no product caller yet.
#![allow(dead_code)]
use std::io::{IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::num::NonZeroU64;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::io::{fcntl_getfd, Errno, FdFlags};
use rustix::net::{
    recvmsg, sendmsg, socketpair, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage,
    RecvFlags, ReturnFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags,
    SocketType,
};

const RECORD_LEN: usize = 32;
const MAX_RECEIVED_FDS: usize = 8;

/// Correlation only. Original portal/parent capabilities remain authoritative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ImportIdentity {
    operation: NonZeroU64,
    epoch: NonZeroU64,
}

impl ImportIdentity {
    pub(crate) fn new(operation: NonZeroU64, epoch: NonZeroU64) -> Self {
        Self { operation, epoch }
    }

    fn record(self) -> [u8; RECORD_LEN] {
        let mut bytes = [0; RECORD_LEN];
        bytes[..4].copy_from_slice(b"LVFD");
        bytes[4..6].copy_from_slice(&1u16.to_be_bytes());
        bytes[6..8].copy_from_slice(&1u16.to_be_bytes());
        bytes[8..16].copy_from_slice(&self.operation.get().to_be_bytes());
        bytes[16..24].copy_from_slice(&self.epoch.get().to_be_bytes());
        bytes
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ImportError {
    System(Errno),
    AncillaryCapacity,
    UnexpectedSendLength,
    Truncated,
    InvalidRecord,
    InvalidDescriptors,
    UnexpectedAncillary,
    MissingCloseOnExec,
}

impl From<Errno> for ImportError {
    fn from(value: Errno) -> Self {
        Self::System(value)
    }
}

pub(crate) struct ImportSender {
    channel: OwnedFd,
}

pub(crate) struct ImportReceiver {
    channel: OwnedFd,
}

/// Neither wrapper exposes/clones its socket or permits option mutation.
pub(crate) fn import_pair() -> Result<(ImportSender, ImportReceiver), ImportError> {
    let (sender, receiver) = socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?;
    Ok((
        ImportSender { channel: sender },
        ImportReceiver { channel: receiver },
    ))
}

/// A send receipt proves queued reference creation only, never peer receipt.
pub(crate) struct ImportQueued;

impl ImportSender {
    pub(crate) fn send(
        self,
        identity: ImportIdentity,
        resource: OwnedFd,
    ) -> Result<ImportQueued, ImportError> {
        self.send_core(identity, resource.as_fd())
    }

    fn send_core(
        self,
        identity: ImportIdentity,
        resource: BorrowedFd<'_>,
    ) -> Result<ImportQueued, ImportError> {
        let bytes = identity.record();
        let descriptors = [resource];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut ancillary = SendAncillaryBuffer::new(&mut space);
        if !ancillary.push(SendAncillaryMessage::ScmRights(&descriptors)) {
            return Err(ImportError::AncillaryCapacity);
        }
        let count = sendmsg(
            &self.channel,
            &[IoSlice::new(&bytes)],
            &mut ancillary,
            SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
        )?;
        if count != RECORD_LEN {
            return Err(ImportError::UnexpectedSendLength);
        }
        // Sender always drops; caller retains the borrowed resource. No retry.
        Ok(ImportQueued)
    }
}

// Only the actual parser creates ArmedSender; no caller readiness boolean.
pub(super) enum ArmAttempt {
    Pending(ImportSender),
    Armed(ArmedSender),
}
pub(super) struct ArmedSender(ImportSender);
impl ArmedSender {
    pub(super) fn queue_borrowed(
        self,
        identity: ImportIdentity,
        resource: BorrowedFd<'_>,
    ) -> Result<ImportQueued, ImportError> {
        self.0.send_core(identity, resource)
    }
}

pub(crate) struct ImportedDescriptor {
    identity: ImportIdentity,
    resource: OwnedFd,
}

impl ImportedDescriptor {
    /// Private owning extraction for the eventual reviewed owner adapter.
    pub(crate) fn into_parts(self) -> (ImportIdentity, OwnedFd) {
        (self.identity, self.resource)
    }
}

impl ImportReceiver {
    pub(crate) fn receive(
        self,
        expected: ImportIdentity,
    ) -> Result<ImportedDescriptor, ImportError> {
        let mut bytes = [0; RECORD_LEN];
        // Fixed room also lets exposed credentials be rejected without first
        // truncating away a delivered capability. PASSCRED stays disabled here.
        let mut space = [MaybeUninit::uninit();
            rustix::cmsg_space!(ScmRights(MAX_RECEIVED_FDS), ScmCredentials(1))];
        let mut ancillary = RecvAncillaryBuffer::new(&mut space);
        let message = recvmsg(
            &self.channel,
            &mut [IoSliceMut::new(&mut bytes)],
            &mut ancillary,
            RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC,
        )?;

        // Collect/close all delivered capabilities before ANY metadata check.
        // The rustix buffer/iterator also own undrained rights on early unwind.
        let mut resources: [Option<OwnedFd>; MAX_RECEIVED_FDS] = std::array::from_fn(|_| None);
        let mut count = 0usize;
        let mut unexpected = false;
        for control in ancillary.drain() {
            match control {
                RecvAncillaryMessage::ScmRights(descriptors) => {
                    for descriptor in descriptors {
                        let slot = count;
                        count = count.saturating_add(1);
                        if let Some(target) = resources.get_mut(slot) {
                            *target = Some(descriptor);
                        }
                        // Beyond the fixed stack slots, OwnedFd drops here.
                    }
                }
                _ => unexpected = true,
            }
        }
        if message
            .flags
            .intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC)
        {
            return Err(ImportError::Truncated);
        }
        if unexpected {
            return Err(ImportError::UnexpectedAncillary);
        }
        if message.bytes != RECORD_LEN || bytes != expected.record() {
            return Err(ImportError::InvalidRecord);
        }
        if count != 1 {
            return Err(ImportError::InvalidDescriptors);
        }
        let resource = resources[0].take().ok_or(ImportError::InvalidDescriptors)?;
        if !fcntl_getfd(&resource)?.contains(FdFlags::CLOEXEC) {
            return Err(ImportError::MissingCloseOnExec);
        }
        Ok(ImportedDescriptor {
            identity: expected,
            resource,
        })
    }
}

#[cfg(test)]
#[path = "linux_fd_import_tests.rs"]
mod tests;

// Only the opt-in qualification executable may bridge a fresh exec boundary.
#[cfg(feature = "fd-import-fixture")]
#[path = "linux_fd_import_fixture.rs"]
mod fixture;

// Original trusted launch handshake, shared by production and diagnostic parser.
const ORIGINAL_ARMED: &[u8; 8] = b"LVREADY1";
#[path = "production_fd_import_adapter.rs"]
mod production_adapter;
impl ImportSender {
    fn try_receive_original_armed(&self) -> std::io::Result<bool> {
        let mut bytes = [0; ORIGINAL_ARMED.len()];
        let mut space = [MaybeUninit::uninit();
            rustix::cmsg_space!(ScmRights(MAX_RECEIVED_FDS), ScmCredentials(1))];
        let mut ancillary = RecvAncillaryBuffer::new(&mut space);
        let message = match recvmsg(
            &self.channel,
            &mut [IoSliceMut::new(&mut bytes)],
            &mut ancillary,
            RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC,
        ) {
            Ok(message) => message,
            Err(Errno::AGAIN) => return Ok(false),
            Err(error_code) => {
                return Err(std::io::Error::from_raw_os_error(error_code.raw_os_error()))
            }
        };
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
            || message.bytes != ORIGINAL_ARMED.len()
            || &bytes != ORIGINAL_ARMED
        {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        Ok(true)
    }
}
