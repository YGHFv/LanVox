//! Copy diagnostic projection; sealed full proof is held separately by Owner/Session.
//! Default/unknown receipts use None in CleanupOutcome, not this initial state.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MethodEvidence {
    NotDispatched,
    InFlight,
    JoinedReturn,
    ValidatedReturn,
    JoinedFailure,
    JoinFailed,
    Unconfirmed,
}
impl MethodEvidence {
    pub(super) fn locally_joined(self) -> bool {
        matches!(
            self,
            Self::JoinedReturn | Self::ValidatedReturn | Self::JoinedFailure | Self::JoinFailed
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResponseEvidence {
    NoneValidated,
    Success,
    Cancelled,
    EndedOtherwise,
    Invalid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionEvidence {
    CreateNotDispatched,
    MayExist,
    Granted,
    /// Protocol unsuccessful Create only; never a physical allocation claim.
    ProtocolNoGrantCancelled,
    ProtocolNoGrantEndedOtherwise,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseStatus {
    NotAttempted,
    Acknowledged,
    Unconfirmed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CloseAttempt {
    pub status: CloseStatus,
    /// All dispatched local exchanges have joined, including possible failure.
    /// This is not proof that remote creation/mutation can no longer occur.
    pub after_local_join: bool,
}
impl CloseAttempt {
    const NONE: Self = Self {
        status: CloseStatus::NotAttempted,
        after_local_join: false,
    };
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CloseEvidence {
    pub attempts: u8,
    pub first: CloseAttempt,
    pub last: CloseAttempt,
}
impl CloseEvidence {
    const NONE: Self = Self {
        attempts: 0,
        first: CloseAttempt::NONE,
        last: CloseAttempt::NONE,
    };
    pub(super) fn record(&mut self, attempt: CloseAttempt) {
        self.attempts = self.attempts.saturating_add(1);
        if self.attempts == 1 {
            self.first = attempt;
        }
        self.last = attempt;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RequestEvidence {
    pub dispatched: bool,
    pub response: ResponseEvidence,
    pub close: CloseEvidence,
}
impl RequestEvidence {
    const INITIAL: Self = Self {
        dispatched: false,
        response: ResponseEvidence::NoneValidated,
        close: CloseEvidence::NONE,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CleanupEvidence {
    pub operation: u64,
    /// Fixed indices: Create, Select, Start. Open has no Request object.
    pub requests: [RequestEvidence; 3],
    /// Same indices followed by OpenPipeWireRemote at index3.
    pub methods: [MethodEvidence; 4],
    pub session: SessionEvidence,
    pub session_closed_signal: bool,
    pub session_close: CloseEvidence,
    pub protocol_conflict: bool,
}
impl CleanupEvidence {
    pub(super) fn initial(operation: u64) -> Self {
        Self {
            operation,
            requests: [RequestEvidence::INITIAL; 3],
            methods: [MethodEvidence::NotDispatched; 4],
            session: SessionEvidence::CreateNotDispatched,
            session_closed_signal: false,
            session_close: CloseEvidence::NONE,
            protocol_conflict: false,
        }
    }
    pub(super) fn all_dispatched_locally_joined(&self) -> bool {
        self.methods
            .iter()
            .all(|method| *method == MethodEvidence::NotDispatched || method.locally_joined())
    }
}
