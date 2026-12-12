//! Bounded metadata from the original Owner and its sole raw exchange engine.
//! Private constructors; no message bodies, FD, authority, watcher or task here.
use super::{session_result, validate_results, CleanupOutcome, Message, PortalError, Results};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub(crate) struct CleanupProof(Arc<Mutex<Journal>>);

#[derive(Clone, Copy)]
pub(super) enum CallKey {
    Method(usize),
    RequestClose(usize),
    SessionClose,
}

// A reply has no object path. Its path binding is the original outbound call,
// together with pinned unique owner/client and original serial, not reply text.
struct CallWitness {
    path: String,
    interface: String,
    member: String,
    client: String,
    owner: String,
    serial: u32,
    issued: u64,
    returned: Option<u64>,
    causal_ready: bool,
}

#[derive(Default)]
struct RequestWitness {
    path: Option<String>,
    response: Option<(u32, bool, u64)>, // code, exact Create grant, observation order
    method: Option<CallWitness>,
    closes: [Option<CallWitness>; 2],
}

struct Journal {
    operation: u64,
    clock: u64,
    conflict: bool,
    session: Option<String>,
    requests: [RequestWitness; 3],
    open: Option<CallWitness>,
    session_close: Option<CallWitness>,
    final_outcome: Option<CleanupOutcome>,
}
impl Journal {
    fn tick(&mut self) -> u64 {
        // The fixed slots admit fewer than 32 events. Exhaustion cannot wrap.
        self.clock = self.clock.checked_add(1).unwrap_or_else(|| {
            self.conflict = true;
            u64::MAX
        });
        self.clock
    }
    fn request_terminal(request: &RequestWitness) -> bool {
        let Some(returned) = request.method.as_ref().and_then(|m| m.returned) else {
            return false;
        };
        request.response.is_some()
            || request
                .closes
                .iter()
                .flatten()
                .any(|close| close.issued > returned && close.returned.is_some())
    }
    fn mutators_terminal(&self) -> bool {
        self.requests
            .iter()
            .all(|request| request.path.is_none() || Self::request_terminal(request))
            && self
                .open
                .as_ref()
                .is_none_or(|open| open.returned.is_some())
    }
    fn last_mutator_terminal(&self) -> u64 {
        let methods = self
            .requests
            .iter()
            .flat_map(|request| request.method.iter().chain(request.closes.iter().flatten()))
            .chain(self.open.iter())
            .filter_map(|call| call.returned);
        methods
            .chain(
                self.requests
                    .iter()
                    .filter_map(|request| request.response.map(|(_, _, observed)| observed)),
            )
            .max()
            .unwrap_or(0)
    }
    fn call_mut(&mut self, key: CallKey) -> Option<&mut CallWitness> {
        match key {
            CallKey::Method(index @ 0..=2) => self.requests[index].method.as_mut(),
            CallKey::Method(3) => self.open.as_mut(),
            CallKey::Method(_) => None,
            CallKey::RequestClose(index) => self
                .requests
                .get_mut(index)?
                .closes
                .iter_mut()
                .rev()
                .find_map(Option::as_mut),
            CallKey::SessionClose => self.session_close.as_mut(),
        }
    }
}
impl CleanupProof {
    pub(super) fn new(operation: u64) -> Self {
        Self(Arc::new(Mutex::new(Journal {
            operation,
            clock: 0,
            conflict: false,
            session: None,
            requests: std::array::from_fn(|_| RequestWitness::default()),
            open: None,
            session_close: None,
            final_outcome: None,
        })))
    }
    pub(super) fn register(&self, stage: usize, path: &str, session: &str) {
        let mut journal = self.0.lock().unwrap();
        if stage >= 3
            || journal.requests[stage].path.is_some()
            || journal.final_outcome.is_some()
            || journal.session.as_deref().is_some_and(|old| old != session)
        {
            journal.conflict = true;
            return;
        }
        journal.session = Some(session.to_owned());
        journal.requests[stage].path = Some(path.to_owned());
    }
    pub(super) fn request_stage(&self, path: &str) -> Option<usize> {
        self.0
            .lock()
            .unwrap()
            .requests
            .iter()
            .position(|request| request.path.as_deref() == Some(path))
    }
    pub(super) fn response(
        &self,
        stage: usize,
        message: &Message,
        client: &str,
        owner: &str,
    ) -> Result<(), PortalError> {
        let mut journal = self.0.lock().unwrap();
        let header = message.header();
        let body = message.body();
        let valid = header.message_type() == zbus::message::Type::Signal
            && header.sender().map(|s| s.as_str()) == Some(owner)
            && header.destination().map(|s| s.as_str()) == Some(client)
            && header.path().map(|p| p.as_str()) == journal.requests[stage].path.as_deref()
            && header.interface().map(|i| i.as_str()) == Some(super::REQUEST)
            && header.member().map(|m| m.as_str()) == Some("Response")
            && body.len() <= super::MAX_BODY
            && body.validate().is_ok()
            && header.unix_fds().unwrap_or(0) == 0
            && message.data().fds().is_empty();
        let result = (|| {
            if !valid || journal.requests[stage].response.is_some() {
                return Err(PortalError::Protocol);
            }
            let (code, values): (u32, Results) =
                body.deserialize().map_err(|_| PortalError::Protocol)?;
            validate_results(&values)?;
            if code > 2 {
                return Err(PortalError::Protocol);
            }
            let disclosed = values.contains_key("session_handle");
            if stage == 0 {
                if code == 0 {
                    let session = session_result(&values)?;
                    if Some(session.as_str()) != journal.session.as_deref() {
                        return Err(PortalError::Protocol);
                    }
                } else if disclosed {
                    return Err(PortalError::Protocol);
                }
            }
            let observed = journal.tick();
            journal.requests[stage].response = Some((code, stage == 0 && code == 0, observed));
            Ok(())
        })();
        if result.is_err() {
            journal.conflict = true;
        }
        result
    }
    pub(super) fn call_started(&self, key: CallKey, call: &Message, owner: &str, client: &str) {
        let header = call.header();
        let mut journal = self.0.lock().unwrap();
        let causal_ready = journal.mutators_terminal();
        let issued = journal.tick();
        let witness = CallWitness {
            path: header.path().map(|p| p.as_str()).unwrap_or("").to_owned(),
            interface: header
                .interface()
                .map(|i| i.as_str())
                .unwrap_or("")
                .to_owned(),
            member: header.member().map(|m| m.as_str()).unwrap_or("").to_owned(),
            client: client.to_owned(),
            owner: owner.to_owned(),
            serial: call.primary_header().serial_num().get(),
            issued,
            returned: None,
            causal_ready,
        };
        let expected_path = match key {
            CallKey::Method(0..=3) => Some(super::DESKTOP),
            CallKey::RequestClose(index) => {
                journal.requests.get(index).and_then(|r| r.path.as_deref())
            }
            CallKey::SessionClose => journal.session.as_deref(),
            _ => None,
        };
        let (interface, member) = match key {
            CallKey::Method(index @ 0..=3) => (
                super::SCREENCAST,
                [
                    "CreateSession",
                    "SelectSources",
                    "Start",
                    "OpenPipeWireRemote",
                ][index],
            ),
            CallKey::RequestClose(_) => (super::REQUEST, "Close"),
            CallKey::SessionClose => (super::SESSION, "Close"),
            _ => ("", ""),
        };
        if expected_path != Some(witness.path.as_str())
            || witness.interface != interface
            || witness.member != member
            || client.is_empty()
            || !owner.starts_with(':')
        {
            journal.conflict = true;
            return;
        }
        let slot = match key {
            CallKey::Method(index @ 0..=2) => Some(&mut journal.requests[index].method),
            CallKey::Method(3) => Some(&mut journal.open),
            CallKey::RequestClose(index) => journal
                .requests
                .get_mut(index)
                .and_then(|r| r.closes.iter_mut().find(|slot| slot.is_none())),
            CallKey::SessionClose => Some(&mut journal.session_close),
            _ => None,
        };
        match slot {
            Some(slot) if slot.is_none() => *slot = Some(witness),
            _ => journal.conflict = true,
        }
    }
    pub(super) fn returned(&self, key: CallKey, reply: &Message) {
        let mut journal = self.0.lock().unwrap();
        let header = reply.header();
        let body = reply.body();
        let expected_request = match key {
            CallKey::Method(index @ 0..=2) => journal.requests[index].path.clone(),
            _ => None,
        };
        let Some(call) = journal.call_mut(key) else {
            journal.conflict = true;
            return;
        };
        let envelope = header.message_type() == zbus::message::Type::MethodReturn
            && header.sender().map(|s| s.as_str()) == Some(call.owner.as_str())
            && header.destination().map(|s| s.as_str()) == Some(call.client.as_str())
            && header.reply_serial().map(|s| s.get()) == Some(call.serial)
            && body.validate().is_ok()
            && call.returned.is_none();
        let shape = match key {
            CallKey::Method(0..=2) => {
                header.unix_fds().unwrap_or(0) == 0
                    && reply.data().fds().is_empty()
                    && body
                        .deserialize::<zbus::OwnedObjectPath>()
                        .is_ok_and(|path| Some(path.as_str()) == expected_request.as_deref())
            }
            CallKey::Method(3) => {
                body.signature() == &zbus::Signature::Fd
                    && body.len() == 4
                    && header.unix_fds() == Some(1)
                    && reply.data().fds().len() == 1
            }
            CallKey::RequestClose(_) | CallKey::SessionClose => {
                body.is_empty()
                    && body.signature() == &zbus::Signature::Unit
                    && header.unix_fds().unwrap_or(0) == 0
                    && reply.data().fds().is_empty()
            }
            _ => false,
        };
        if !envelope || !shape {
            journal.conflict = true;
            return;
        }
        let stamp = journal.tick();
        journal.call_mut(key).unwrap().returned = Some(stamp);
    }
    pub(super) fn finish(&self, outcome: CleanupOutcome) {
        let mut journal = self.0.lock().unwrap();
        if journal.final_outcome.replace(outcome).is_some() {
            journal.conflict = true;
        }
    }
    // Accessible only through the original Session's retained proof capability.
    // Receipt equality alone cannot manufacture this Arc, nor its final journal.
    pub(crate) fn confirms(&self, outcome: &CleanupOutcome) -> bool {
        let journal = self.0.lock().unwrap();
        let Some(evidence) = outcome.evidence else {
            return false;
        };
        if journal.conflict
            || evidence.protocol_conflict
            || journal.operation != evidence.operation
            || journal.final_outcome.as_ref() != Some(outcome)
            || !outcome.client_disconnected
            || !evidence.methods.iter().all(|method| {
                matches!(
                    method,
                    super::cleanup_evidence::MethodEvidence::NotDispatched
                        | super::cleanup_evidence::MethodEvidence::ValidatedReturn
                        | super::cleanup_evidence::MethodEvidence::JoinedReturn
                )
            })
        {
            return false;
        }
        for (index, request) in journal.requests.iter().enumerate() {
            if evidence.requests[index].dispatched != request.path.is_some()
                || (request.path.is_some() && !Journal::request_terminal(request))
            {
                return false;
            }
        }
        if !journal.mutators_terminal() {
            return false;
        }
        if journal.requests[0].path.is_none() {
            return journal.requests[1..].iter().all(|r| r.path.is_none())
                && journal.open.is_none();
        }
        if matches!(journal.requests[0].response, Some((1 | 2, false, _))) {
            // Portal unsuccessful Create protocol promise, not physical absence.
            return journal.requests[1..].iter().all(|r| r.path.is_none())
                && journal.open.is_none();
        }
        // Session.Closed is retained diagnostic evidence only: observation after
        // a local join is not a remote causal barrier. Require the actual Close
        // call to be issued after all successful mutator/Request settlements.
        journal.session_close.as_ref().is_some_and(|close| {
            close.causal_ready
                && close.returned.is_some()
                && close.issued > journal.last_mutator_terminal()
        })
    }
}
