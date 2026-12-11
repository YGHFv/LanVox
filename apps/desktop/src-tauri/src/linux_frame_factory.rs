//! Paired frame preparation and actual diagnostic child-owner handoff.
//! Private child::frame_factory; test + native-frame-fixture only.
//! Named actual LVFP custody operations; never product CaptureReady.
#![allow(dead_code)]

use super::{
    AuthorityGuard, DiagnosticSession, Launch, NativeLaunch, ParentError, ParentLease,
    SessionPermit, TestFault,
};
use crate::linux_frame_control::{self as wire, Control, Summary};
use lanvox_video::{
    prepare_linux_raw_capture_with_authority, CaptureAuthority, CaptureGate, CaptureSize,
    LinuxRawBufferTicket, LinuxRawCaptureIngress, LinuxRawCaptureOptions, LinuxRawFormat,
    LinuxRawFrameCapturer, LinuxRawLayout, VideoError,
};
use rustix::net::{socketpair, AddressFamily, SocketFlags, SocketType};
use std::io;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub(crate) enum PreparationError {
    Parent(ParentError),
    Raw(VideoError),
    Channel(io::Error),
}

// Identity is minted with the original source, never accepted from a caller.
// Arc::ptr_eq can later recheck that exact source across two Slot lock scopes.
struct FrameIdentity {
    _private: (),
}

/// Non-Clone owned preparation. No external authority/binding/ingress/control
/// can be supplied, and no endpoint, authority, ingress or permit getter exists.
/// Fields are private to this trusted factory module. Holding this is not a
/// running Session or frame; start transfers only to the actual child owner.
pub(crate) struct PreparedFrame {
    authority: Option<CaptureAuthority>,
    // Every returned token contains Some(resources). Only start takes this
    // complete private bundle under a replacement revoke guard.
    resources: Option<FrameResources>,
}

struct FrameResources {
    parent: ParentLease,
    ingress: LinuxRawCaptureIngress,
    identity: Arc<FrameIdentity>,
    parent_control: OwnedFd,
    child_control: OwnedFd,
    // Release Session admission after the other token-owned resources drop.
    // ParentLease Drop merely requests release; it is not an actual join.
    permit: SessionPermit,
}

/// Trusted diagnostic configuration only. The original factory endpoint is
/// installed internally; no external parent, authority, binding, raw source,
/// socket or import descriptor can enter this handoff.
pub(crate) struct FrameNativeConfig {
    pub executable: std::path::PathBuf,
    pub home: std::path::PathBuf,
    pub runtime: std::path::PathBuf,
    pub config_home: std::path::PathBuf,
    pub config_file: std::path::PathBuf,
    pub source_node: u32,
    pub marker: String,
    pub announce: std::sync::mpsc::SyncSender<u32>,
    pub stderr: std::fs::File,
}

#[derive(Debug)]
pub(crate) enum FrameStartError {
    RuntimeUnavailable,
    InvalidSourceNode,
    InvalidMarker,
}

#[derive(Debug)]
pub(crate) enum FrameError {
    Unavailable,
    WrongPhase,
    Protocol,
    Transport(io::Error),
    Raw(VideoError),
    SubmissionRejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameProgress {
    Pending,
    ContextReady,
    InputStarted(u32),
    FormatReady(u32),
    CreditQueued(u64),
    FrameAccepted { request: u64, ordinal: u32 },
    FramesComplete,
    Quiesced(Summary),
    Finished(Summary),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameTerminal {
    Confirmed(Summary),
    UnconfirmedChild,
    InvalidPhase,
    InvalidRecord,
    MissingRecord,
    MissingEof,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FramePhase {
    AwaitContext,
    ContextReady,
    AwaitInput,
    AwaitFormat,
    Formatting,
    Ready,
    AwaitFrame,
    FramesComplete,
    AwaitQuiesced,
    Quiesced(Summary),
    AwaitFinished(Summary),
    Finished(Summary),
    Failed,
}

struct PendingFrame {
    ticket: LinuxRawBufferTicket,
    request: std::num::NonZeroU64,
    generation: std::num::NonZeroU64,
}

// No external ingress/ticket getter. Child's concrete wrappers carry only
// these opaque objects between the escrow's two synchronous lock scopes.
pub(super) struct FrameSnapshot {
    ingress: LinuxRawCaptureIngress,
    identity: Arc<FrameIdentity>,
    generation: u64,
}
pub(super) struct FrameReservation {
    snapshot: FrameSnapshot,
    ticket: Option<LinuxRawBufferTicket>,
    reserved_at: Option<Instant>,
}
impl FrameReservation {
    pub(super) fn reserve_original_buffer(&mut self) -> bool {
        if self.ticket.is_some() {
            return false;
        }
        self.ticket = self
            .snapshot
            .ingress
            .reserve_buffer(self.snapshot.generation);
        if self.ticket.is_some() {
            // This is after the original ticket's real acquisition Instant.
            // Next reservation waits a full period after this conservative time.
            self.reserved_at = Some(Instant::now());
        }
        self.ticket.is_some()
    }
}
impl FrameSnapshot {
    pub(super) fn apply_original_format(&self) -> Result<(), FrameError> {
        self.ingress
            .format_ready(
                self.generation,
                CaptureSize {
                    width: 32,
                    height: 24,
                },
                LinuxRawFormat::Bgrx,
            )
            .map_err(FrameError::Raw)
    }
    pub(super) fn close_original(&self) {
        self.ingress
            .close(lanvox_video::CaptureCloseReason::OwnerFailed);
    }
}

pub(super) enum FramePoll {
    Progress(FrameProgress),
    Format(FrameSnapshot),
}

// The parent can store this type but cannot construct/recombine its fields.
// Strong original ingress and private identity never leave this trusted module.
pub(super) struct FrameBinding {
    ingress: LinuxRawCaptureIngress,
    identity: Arc<FrameIdentity>,
    parent_control: OwnedFd,
    generation: u64,
    source_node: u32,
    input_node: Option<u32>,
    phase: FramePhase,
    next_request: u64,
    submitted: u64,
    last_ordinal: u32,
    last_reserved: Option<Instant>,
    pending: Option<PendingFrame>,
}

impl FrameBinding {
    fn snapshot(&self) -> FrameSnapshot {
        FrameSnapshot {
            ingress: self.ingress.clone(),
            identity: self.identity.clone(),
            generation: self.generation,
        }
    }
    fn same_source(&self, snapshot: &FrameSnapshot) -> bool {
        Arc::ptr_eq(&self.identity, &snapshot.identity) && self.generation == snapshot.generation
    }
    pub(super) fn revoked_snapshot(&self) -> FrameSnapshot {
        // A normal child exit revokes current authority before terminal drain.
        // Preserve its private terminal phase; this never authorizes pixels.
        self.snapshot()
    }
    pub(super) fn fail(&mut self) -> FrameSnapshot {
        self.phase = FramePhase::Failed;
        // Pending remains with the actual bundle until actual wait/cleanup.
        self.snapshot()
    }
    fn send(&self, record: Control) -> Result<(), FrameError> {
        wire::send_control(
            &self.parent_control,
            std::num::NonZeroU64::new(7).expect("original diagnostic operation"),
            std::num::NonZeroU64::new(11).expect("original diagnostic epoch"),
            record,
        )
        .map_err(FrameError::Transport)
    }
    fn receive_control(&self) -> Result<Option<Control>, FrameError> {
        wire::try_control(
            &self.parent_control,
            std::num::NonZeroU64::new(7).expect("original diagnostic operation"),
            std::num::NonZeroU64::new(11).expect("original diagnostic epoch"),
        )
        .map_err(FrameError::Transport)
    }
    fn no_extra_control(&self) -> Result<(), FrameError> {
        if self.receive_control()?.is_some() {
            return Err(FrameError::Protocol);
        }
        Ok(())
    }
    pub(super) fn connect(&mut self) -> Result<FrameProgress, FrameError> {
        if self.phase != FramePhase::ContextReady || self.pending.is_some() {
            return Err(FrameError::WrongPhase);
        }
        self.no_extra_control()?;
        self.send(Control::ConnectStart(self.source_node))?;
        self.phase = FramePhase::AwaitInput;
        Ok(FrameProgress::Pending)
    }
    pub(super) fn prepare_reservation(&self) -> Result<Option<FrameReservation>, FrameError> {
        if self.phase != FramePhase::Ready || self.pending.is_some() || self.submitted >= 2 {
            return Err(FrameError::WrongPhase);
        }
        let period = Duration::from_nanos(1_000_000_000u64.div_ceil(30));
        if self
            .last_reserved
            .is_some_and(|last| last.elapsed() < period)
        {
            return Ok(None);
        }
        Ok(Some(FrameReservation {
            snapshot: self.snapshot(),
            ticket: None,
            reserved_at: None,
        }))
    }
    pub(super) fn install_credit(
        &mut self,
        candidate: &mut FrameReservation,
    ) -> Result<FrameProgress, FrameError> {
        if self.phase != FramePhase::Ready
            || self.pending.is_some()
            || self.submitted >= 2
            || !self.same_source(&candidate.snapshot)
            || candidate.ticket.is_none()
            || candidate.reserved_at.is_none()
        {
            return Err(FrameError::WrongPhase);
        }
        self.no_extra_control()?;
        let request = self
            .next_request
            .checked_add(1)
            .filter(|n| *n <= 2)
            .and_then(std::num::NonZeroU64::new)
            .ok_or(FrameError::Protocol)?;
        let generation = std::num::NonZeroU64::new(self.generation).ok_or(FrameError::Protocol)?;
        // All fallible checks before moving the sole original ticket. No old
        // pending value exists, and send failure MUST keep this exact ticket.
        self.pending = Some(PendingFrame {
            ticket: candidate.ticket.take().expect("checked original ticket"),
            request,
            generation,
        });
        self.next_request = request.get();
        self.last_reserved = candidate.reserved_at;
        self.phase = FramePhase::AwaitFrame;
        self.send(Control::Credit {
            request,
            generation,
        })?;
        Ok(FrameProgress::CreditQueued(request.get()))
    }
    pub(super) fn finish_format(
        &mut self,
        snapshot: &FrameSnapshot,
    ) -> Result<FrameProgress, FrameError> {
        if self.phase != FramePhase::Formatting
            || self.pending.is_some()
            || !self.same_source(snapshot)
        {
            return Err(FrameError::WrongPhase);
        }
        self.phase = FramePhase::Ready;
        Ok(FrameProgress::FormatReady(
            self.input_node.ok_or(FrameError::Protocol)?,
        ))
    }
    pub(super) fn quiesce(&mut self) -> Result<FrameProgress, FrameError> {
        if self.phase != FramePhase::FramesComplete || self.pending.is_some() || self.submitted != 2
        {
            return Err(FrameError::WrongPhase);
        }
        self.no_extra_control()?;
        self.send(Control::Quiesce)?;
        self.phase = FramePhase::AwaitQuiesced;
        Ok(FrameProgress::Pending)
    }
    pub(super) fn finish_stop(&mut self) -> Result<FrameProgress, FrameError> {
        let FramePhase::Quiesced(summary) = self.phase else {
            return Err(FrameError::WrongPhase);
        };
        if self.pending.is_some() {
            return Err(FrameError::WrongPhase);
        }
        self.no_extra_control()?;
        // Teardown request only. The actual combined caller independently
        // proves SourceWait before invoking this; no boolean authorizes pixels.
        self.send(Control::FinalStop)?;
        self.phase = FramePhase::AwaitFinished(summary);
        Ok(FrameProgress::Pending)
    }
    fn strict_summary(&self, summary: Summary) -> bool {
        self.submitted == 2
            && summary.dequeued == 2
            && summary.queued == 2
            && summary.queue_errors == 0
            && summary.copied == 2
    }
    pub(super) fn poll(&mut self) -> Result<FramePoll, FrameError> {
        if self.phase == FramePhase::AwaitFrame {
            return self.submit_owned_frame().map(FramePoll::Progress);
        }
        let progress = match self.phase {
            FramePhase::AwaitContext
            | FramePhase::AwaitInput
            | FramePhase::AwaitFormat
            | FramePhase::AwaitQuiesced
            | FramePhase::AwaitFinished(_) => {
                let Some(record) = self.receive_control()? else {
                    return Ok(FramePoll::Progress(FrameProgress::Pending));
                };
                match (self.phase, record) {
                    (FramePhase::AwaitContext, Control::ContextReady) => {
                        self.phase = FramePhase::ContextReady;
                        FrameProgress::ContextReady
                    }
                    (FramePhase::AwaitInput, Control::InputStarted(node))
                        if node != self.source_node =>
                    {
                        self.input_node = Some(node);
                        self.phase = FramePhase::AwaitFormat;
                        FrameProgress::InputStarted(node)
                    }
                    (FramePhase::AwaitFormat, Control::FormatReady(node))
                        if Some(node) == self.input_node =>
                    {
                        self.phase = FramePhase::Formatting;
                        return Ok(FramePoll::Format(self.snapshot()));
                    }
                    (FramePhase::AwaitQuiesced, Control::Quiesced(summary))
                        if self.strict_summary(summary) =>
                    {
                        self.phase = FramePhase::Quiesced(summary);
                        FrameProgress::Quiesced(summary)
                    }
                    (FramePhase::AwaitFinished(expected), Control::Finished(summary))
                        if summary == expected && self.strict_summary(summary) =>
                    {
                        self.phase = FramePhase::Finished(summary);
                        FrameProgress::Finished(summary)
                    }
                    _ => return Err(FrameError::Protocol),
                }
            }
            FramePhase::ContextReady => {
                self.no_extra_control()?;
                FrameProgress::ContextReady
            }
            FramePhase::Ready => {
                self.no_extra_control()?;
                FrameProgress::FormatReady(self.input_node.ok_or(FrameError::Protocol)?)
            }
            FramePhase::FramesComplete => {
                self.no_extra_control()?;
                FrameProgress::FramesComplete
            }
            FramePhase::Quiesced(summary) => {
                self.no_extra_control()?;
                FrameProgress::Quiesced(summary)
            }
            FramePhase::Finished(summary) => FrameProgress::Finished(summary),
            FramePhase::Formatting | FramePhase::Failed | FramePhase::AwaitFrame => {
                return Err(FrameError::WrongPhase)
            }
        };
        Ok(FramePoll::Progress(progress))
    }
    // Called only on a bundle returned by actual custody after real child wait.
    // No capabilities are reauthorized, no retry/poll/await; endpoint stays here.
    pub(super) fn terminal_after_wait(&mut self, child: super::ChildState) -> FrameTerminal {
        use crate::linux_child_lifetime::{Cause, CleanupReceipt, State};
        let State::Finished {
            child,
            cleanup: CleanupReceipt::ReturnedOk,
        } = child
        else {
            return FrameTerminal::UnconfirmedChild;
        };
        if !child.spawned
            || !child.reaped()
            || child.cause != Cause::Exited
            || !child.exit.is_some_and(|exit| exit.success())
            || child.wait_error.is_some()
            || child.kill_attempted
        {
            return FrameTerminal::UnconfirmedChild;
        }
        if self.pending.is_some() || self.submitted != 2 {
            return FrameTerminal::InvalidPhase;
        }
        let summary = match self.phase {
            FramePhase::AwaitFinished(expected) if self.strict_summary(expected) => {
                match self.receive_control() {
                    Ok(Some(Control::Finished(summary)))
                        if summary == expected && self.strict_summary(summary) =>
                    {
                        self.phase = FramePhase::Finished(summary);
                        summary
                    }
                    Ok(None) => return FrameTerminal::MissingRecord,
                    _ => return FrameTerminal::InvalidRecord,
                }
            }
            FramePhase::Finished(summary) if self.strict_summary(summary) => summary,
            _ => return FrameTerminal::InvalidPhase,
        };
        // Shared receive drains all exposed ancillary before rejecting it.
        // Zero-record is indistinguishable from EOF on SEQPACKET; the trusted
        // helper emits nonempty records only. Actual wait is separate evidence.
        match self.receive_control() {
            Err(FrameError::Transport(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
                FrameTerminal::Confirmed(summary)
            }
            _ => FrameTerminal::MissingEof,
        }
    }
    // Concrete synchronous Slot -> raw exception. The public original submit
    // has no callback, but its consumed ticket Drop locks raw state and may
    // block. No pending ticket crosses an async future or foreign accessor.
    fn submit_owned_frame(&mut self) -> Result<FrameProgress, FrameError> {
        let Some(packet) = wire::try_frame(&self.parent_control).map_err(FrameError::Transport)?
        else {
            return Ok(FrameProgress::Pending);
        };
        let frame = wire::decode_frame(
            &packet,
            std::num::NonZeroU64::new(7).expect("original diagnostic operation"),
            std::num::NonZeroU64::new(11).expect("original diagnostic epoch"),
        )
        .map_err(FrameError::Transport)?;
        let pending = self.pending.as_ref().ok_or(FrameError::Protocol)?;
        if frame.request != pending.request
            || frame.generation != pending.generation
            || Some(frame.node) != self.input_node
            || frame.generation.get() != self.generation
        {
            return Err(FrameError::Protocol);
        }
        let ordinal = pattern_ordinal(frame.pixels, self.last_ordinal)?;
        // Only a complete validated matching response can consume the ticket.
        // Ambiguous transport/protocol errors above leave it in the bundle.
        let pending = self.pending.take().expect("checked actual pending");
        let accepted = self
            .ingress
            .submit_rows(
                pending.ticket,
                LinuxRawLayout {
                    size: CaptureSize {
                        width: 32,
                        height: 24,
                    },
                    format: LinuxRawFormat::Bgrx,
                    row_stride: 128,
                    chunk_offset: 0,
                    chunk_size: wire::PIXEL_BYTES,
                },
                frame.pixels,
            )
            .map_err(FrameError::Raw)?;
        if !accepted {
            return Err(FrameError::SubmissionRejected);
        }
        self.submitted = self.submitted.checked_add(1).ok_or(FrameError::Protocol)?;
        self.last_ordinal = ordinal;
        self.phase = if self.submitted == 2 {
            FramePhase::FramesComplete
        } else {
            FramePhase::Ready
        };
        Ok(FrameProgress::FrameAccepted {
            request: frame.request.get(),
            ordinal,
        })
    }
}

fn pattern_ordinal(pixels: &[u8; wire::PIXEL_BYTES], prior: u32) -> Result<u32, FrameError> {
    let n = pixels[0];
    if n == 0 || u32::from(n) <= prior {
        return Err(FrameError::Protocol);
    }
    for y in 0..24usize {
        for x in 0..32usize {
            let offset = (y * 32 + x) * 4;
            if pixels[offset..offset + 4]
                != [
                    (x as u8).wrapping_add(n),
                    y as u8 ^ n,
                    (x as u8)
                        .wrapping_add(y as u8)
                        .wrapping_add(n.wrapping_mul(3)),
                    255,
                ]
            {
                return Err(FrameError::Protocol);
            }
        }
    }
    Ok(u32::from(n))
}

// Only PreparedFrame::start constructs this private parent-visible transfer.
pub(super) struct FrameLaunch {
    pub(super) native: NativeLaunch,
    pub(super) source_node: u32,
    pub(super) marker: String,
    pub(super) binding: FrameBinding,
    pub(super) publisher: Option<
        tokio::sync::watch::Sender<Option<super::CleanupObserver<super::PortalChildBundle>>>,
    >,
}

impl PreparedFrame {
    /// Starts actual acquisition/import and child wait/cleanup, not capture.
    /// Caller retains the real capturer/observer and drives only named Session
    /// operations. Actual capture must be polled before helper teardown revokes.
    pub(crate) fn start(
        mut self,
        config: FrameNativeConfig,
    ) -> Result<DiagnosticSession, FrameStartError> {
        tokio::runtime::Handle::try_current().map_err(|_| FrameStartError::RuntimeUnavailable)?;
        if config.source_node == 0 || config.source_node == u32::MAX {
            return Err(FrameStartError::InvalidSourceNode);
        }
        if config.marker.len() != 32
            || !config
                .marker
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(FrameStartError::InvalidMarker);
        }
        // Preconstruct before taking anything out of the token. The original
        // token stays armed until the actual SessionCustody exists. This guard
        // is an additional revoke path, not a promise of panic-safe teardown.
        let replacement = AuthorityGuard::new(self.authority.clone());
        let FrameResources {
            parent,
            ingress,
            identity,
            parent_control,
            child_control,
            permit,
        } = self
            .resources
            .take()
            .expect("private prepared frame resources");
        let binding = FrameBinding {
            ingress,
            identity,
            parent_control,
            generation: 1,
            source_node: config.source_node,
            input_node: None,
            phase: FramePhase::AwaitContext,
            next_request: 0,
            submitted: 0,
            last_ordinal: 0,
            last_reserved: None,
            pending: None,
        };
        let native = NativeLaunch {
            executable: config.executable,
            control: child_control,
            home: config.home,
            runtime: config.runtime,
            config_home: config.config_home,
            config_file: config.config_file,
            early: false,
            announce: config.announce,
            stderr: config.stderr,
        };
        let launch = Launch::Frame(Box::new(FrameLaunch {
            native,
            source_node: config.source_node,
            marker: config.marker,
            binding,
            publisher: None,
        }));
        // Same dedicated connection future as OwnedPortalSession::begin.
        // No caller connector closure can exchange the original parent/source.
        let session = super::begin_configured(
            parent,
            zbus::Connection::session(),
            permit,
            launch,
            TestFault::None,
        );
        // Actual Owner + independent custody revoke are now preconstructed.
        // Transfer, never invalidate a successfully handed-off authority here.
        drop(self.authority.take());
        replacement.disarm();
        Ok(session)
    }
}

impl Drop for PreparedFrame {
    fn drop(&mut self) {
        // Atomic only, before parent dispatch, ingress/endpoint destruction or
        // admission release. External capturer/gate clones cannot authorize
        // further use once the original token is abandoned.
        if let Some(authority) = &self.authority {
            authority.invalidate();
        }
    }
}

type RawParts = (LinuxRawFrameCapturer, LinuxRawCaptureIngress, CaptureGate);
type PreparedParts = (PreparedFrame, LinuxRawFrameCapturer, CaptureGate);

// A real synchronous construction transaction, never exposed as a prepared
// token. Its Drop invalidates first, then ordinary field destruction releases
// all resources already acquired. There is no async work or success publisher.
struct Preparation {
    authority: Option<CaptureAuthority>,
    raw: Option<RawParts>,
    identity: Option<Arc<FrameIdentity>>,
    control: Option<(OwnedFd, OwnedFd)>,
    permit: Option<SessionPermit>,
}

impl Preparation {
    fn new() -> Result<Self, PreparationError> {
        tokio::runtime::Handle::try_current()
            .map_err(|_| PreparationError::Parent(ParentError::Unavailable))?;
        // Real global Session admission precedes source creation, socket
        // allocation, either concrete parent dispatch, and any later connect.
        let permit = SessionPermit::reserve().map_err(PreparationError::Parent)?;
        let (authority, binding) = CaptureAuthority::pair();
        let mut preparation = Self {
            authority: Some(authority),
            raw: None,
            identity: None,
            control: None,
            permit: Some(permit),
        };
        preparation.raw = Some(
            prepare_linux_raw_capture_with_authority(
                LinuxRawCaptureOptions {
                    max_native: CaptureSize {
                        width: 32,
                        height: 24,
                    },
                    max_fps: 30,
                },
                binding,
            )
            .map_err(PreparationError::Raw)?,
        );
        preparation.identity = Some(Arc::new(FrameIdentity { _private: () }));
        preparation.control = Some(
            socketpair(
                AddressFamily::UNIX,
                SocketType::SEQPACKET,
                SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
                None,
            )
            .map_err(|error| {
                PreparationError::Channel(io::Error::from_raw_os_error(error.raw_os_error()))
            })?,
        );
        Ok(preparation)
    }

    fn original_authority(&self) -> CaptureAuthority {
        self.authority
            .as_ref()
            .expect("private preparation authority")
            .clone()
    }

    // Only the two concrete constructors below invoke this private method.
    // All fields are already present; no fallible work follows their transfer.
    fn finish(mut self, parent: ParentLease) -> PreparedParts {
        let (capturer, ingress, gate) = self.raw.take().expect("private raw preparation");
        let identity = self.identity.take().expect("private source identity");
        let (parent_control, child_control) =
            self.control.take().expect("private factory socketpair");
        let permit = self.permit.take().expect("private Session admission");
        let authority = self.authority.take().expect("private original authority");
        (
            PreparedFrame {
                authority: Some(authority),
                resources: Some(FrameResources {
                    parent,
                    ingress,
                    identity,
                    parent_control,
                    child_control,
                    permit,
                }),
            },
            capturer,
            gate,
        )
    }
}

impl Drop for Preparation {
    fn drop(&mut self) {
        if let Some(authority) = &self.authority {
            authority.invalidate();
        }
    }
}

/// Prepare the real original window and real raw source from one internally
/// minted pair. Caller installs the real observer using returned capturer/gate.
/// This does not await parent acquisition, create a portal connection, start a
/// helper or promise successful async release if the returned token is dropped.
pub(crate) fn prepare_window(
    original: tauri::WebviewWindow,
) -> Result<PreparedParts, PreparationError> {
    let preparation = Preparation::new()?;
    let parent =
        ParentLease::begin_with_authority(original, Some(preparation.original_authority()))
            .map_err(PreparationError::Parent)?;
    Ok(preparation.finish(parent))
}

/// Actual GTK diagnostic equivalent; no fake Tauri, caller closure or external
/// ParentLease. GTK owner stays with its original thread; it is not in token.
#[cfg(test)]
pub(crate) fn prepare_fixture(
    application: &gtk::Application,
) -> Result<
    (
        crate::linux_portal_parent::combined_fixture::TestParentOwner,
        PreparedFrame,
        LinuxRawFrameCapturer,
        CaptureGate,
    ),
    PreparationError,
> {
    let preparation = Preparation::new()?;
    let (gtk_owner, parent) =
        crate::linux_portal_parent::combined_fixture::TestParentOwner::begin_with_authority(
            application,
            Some(preparation.original_authority()),
        );
    let (frame, capturer, gate) = preparation.finish(parent);
    Ok((gtk_owner, frame, capturer, gate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires an isolated paired-factory qualification process"]
    async fn abandoned_actual_raw_preparation_revokes_original_source() {
        let mut preparation = Preparation::new().unwrap();
        let authority = preparation.original_authority();
        // Test-only transfer keeps BOTH actual source owners alive. No
        // capturer Drop/close can mask a missing transaction revocation.
        let (capturer, ingress, gate) = preparation.raw.take().unwrap();
        gate.install_observer(Arc::new(|_| {})).unwrap();
        ingress
            .format_ready(
                1,
                CaptureSize {
                    width: 32,
                    height: 24,
                },
                lanvox_video::LinuxRawFormat::Bgrx,
            )
            .unwrap();
        assert!(authority.is_current());
        assert!(gate.terminal_reason().is_none());
        drop(ingress.reserve_buffer(1).expect("actual source ready"));
        drop(preparation);
        assert!(!authority.is_current());
        assert!(gate.terminal_reason().is_some());
        assert!(ingress.reserve_buffer(1).is_none());
        drop(capturer);
    }

    #[tokio::test]
    #[ignore = "requires an isolated paired-factory qualification process"]
    async fn actual_factory_endpoints_start_empty_and_cloexec() {
        let preparation = Preparation::new().unwrap();
        let (parent, child) = preparation.control.as_ref().unwrap();
        for endpoint in [parent, child] {
            crate::linux_fixed_control::validate_socket(endpoint, SocketType::SEQPACKET).unwrap();
            assert!(rustix::io::fcntl_getfd(endpoint)
                .unwrap()
                .contains(rustix::io::FdFlags::CLOEXEC));
            // The original nonblocking receive path must return Pending with
            // the other factory endpoint still alive, never wait or infer EOF.
            assert!(crate::linux_fixed_control::try_receive::<64>(endpoint)
                .unwrap()
                .is_none());
        }
    }
}

#[cfg(test)]
#[path = "linux_frame_factory_socket_tests.rs"]
mod socket_tests;
