//! Pure bounded member-state authentication/session machine. Caller validates
//! the current overlay peer/IP/port binding before receive, and supplies secure
//! random nonce/session IDs plus independent wall and monotonic milliseconds.
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use lanvox_proto::{
    LocalMemberState, MemberChallenge, MemberCodecError, MemberIdentity, MemberMessage,
    MemberPacket, MemberStateEnvelope, RoomTicket,
};
use sha2::Sha256;
use std::collections::BTreeMap;

const MAX_PEERS: usize = 64;
const CHALLENGE_TTL: u64 = 5_000;
const STALE_AFTER: u64 = 5_000;
const CLOCK_SKEW: u64 = 30_000;
const STATE_DOMAIN: &[u8] = b"lanvox/member-state/v2";
const CHALLENGE_DOMAIN: &[u8] = b"lanvox/member-challenge/v2";
const RESPONSE_DOMAIN: &[u8] = b"lanvox/member-challenge-response/v2";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MemberSyncError {
    #[error("invalid member-state encoding")]
    Codec,
    #[error("invalid member-state authentication or source binding")]
    Authentication,
    #[error("member-state replay, retired session, or version conflict")]
    Replay,
    #[error("member-state resource limit or challenge backoff")]
    Limited,
    #[error("member-state version exhausted; rejoin required")]
    Exhausted,
}
impl From<MemberCodecError> for MemberSyncError {
    fn from(_: MemberCodecError) -> Self {
        Self::Codec
    }
}
#[derive(Clone, PartialEq, Eq)]
pub enum MemberSyncAction {
    Send {
        peer_id: String,
        packet: Vec<u8>,
    },
    Apply {
        identity: MemberIdentity,
        state_revision: u64,
        state: LocalMemberState,
        new_session: bool,
    },
    Stale {
        peer_id: String,
    },
    Disabled {
        peer_id: String,
    },
}
struct Confirmed {
    envelope: MemberStateEnvelope,
    last_seen: u64,
    stale: bool,
}
struct Pending {
    identity: MemberIdentity,
    sequence: u64,
    revision: u64,
    state: LocalMemberState,
    nonce: [u8; 32],
    deadline: u64,
}
#[derive(Default)]
struct Remote {
    confirmed: Option<Confirmed>,
    pending: Option<Pending>,
    retired: Vec<[u8; 16]>,
    disabled: bool,
    failures: u32,
    retry_at: u64,
    // Remember at most eight answered nonces for the entire possible wall-clock
    // validity window, including a challenge issued 30 seconds in the future.
    answered: Vec<([u8; 32], u64)>,
}
pub struct MemberSync {
    room_id: [u8; 16],
    secret: [u8; 32],
    identity: MemberIdentity,
    state: LocalMemberState,
    sequence: u64,
    revision: u64,
    exhausted: bool,
    peers: BTreeMap<String, Remote>,
}
impl MemberSync {
    pub fn new(
        ticket: &RoomTicket,
        identity: MemberIdentity,
        state: LocalMemberState,
    ) -> Result<Self, MemberSyncError> {
        identity.validate()?;
        state.validate()?;
        Ok(Self {
            room_id: ticket.room_id,
            secret: ticket.master_secret,
            identity,
            state,
            sequence: 0,
            revision: 1,
            exhausted: false,
            peers: BTreeMap::new(),
        })
    }
    #[cfg(test)]
    pub fn local_revision(&self) -> u64 {
        self.revision
    }
    #[cfg(test)]
    pub fn update_local(&mut self, state: LocalMemberState) -> Result<bool, MemberSyncError> {
        if self.exhausted {
            return Err(MemberSyncError::Exhausted);
        }
        state.validate()?;
        if state == self.state {
            return Ok(false);
        }
        let Some(revision) = self.revision.checked_add(1) else {
            self.exhausted = true;
            return Err(MemberSyncError::Exhausted);
        };
        self.update_local_at_revision(state, revision)
    }
    pub fn update_local_at_revision(
        &mut self,
        state: LocalMemberState,
        revision: u64,
    ) -> Result<bool, MemberSyncError> {
        if self.exhausted {
            return Err(MemberSyncError::Exhausted);
        }
        state.validate()?;
        if revision < self.revision
            || (state != self.state && revision == self.revision)
            || revision == 0
        {
            return Err(MemberSyncError::Replay);
        }
        let changed = state != self.state;
        self.state = state;
        self.revision = revision;
        Ok(changed)
    }
    fn envelope(&mut self, now_ms: u64) -> Result<MemberStateEnvelope, MemberSyncError> {
        if self.exhausted {
            return Err(MemberSyncError::Exhausted);
        }
        let Some(sequence) = self.sequence.checked_add(1) else {
            self.exhausted = true;
            return Err(MemberSyncError::Exhausted);
        };
        self.sequence = sequence;
        Ok(MemberStateEnvelope {
            room_id: self.room_id,
            identity: self.identity.clone(),
            sequence: self.sequence,
            state_revision: self.revision,
            issued_at_ms: now_ms,
            state: self.state.clone(),
        })
    }
    fn authenticator(&self, message: &MemberMessage) -> Hmac<Sha256> {
        let domain = match message {
            MemberMessage::State(_) => STATE_DOMAIN,
            MemberMessage::Challenge(_) => CHALLENGE_DOMAIN,
            MemberMessage::Response { .. } => RESPONSE_DOMAIN,
        };
        let mut key = [0; 32];
        Hkdf::<Sha256>::new(Some(&self.room_id), &self.secret)
            .expand(domain, &mut key)
            .expect("valid HKDF output");
        let mut mac = Hmac::<Sha256>::new_from_slice(&key).expect("valid HMAC key");
        mac.update(domain);
        mac
    }
    fn sign(&self, message: MemberMessage) -> Result<Vec<u8>, MemberSyncError> {
        let mut packet = MemberPacket {
            message,
            mac: [0; 32],
        };
        let mut auth = self.authenticator(&packet.message);
        auth.update(&packet.unsigned_bytes()?);
        packet.mac = auth.finalize().into_bytes().into();
        Ok(packet.encode()?)
    }
    pub fn full_state(&mut self, now_ms: u64) -> Result<Vec<u8>, MemberSyncError> {
        let state = self.envelope(now_ms)?;
        self.sign(MemberMessage::State(state))
    }
    /// Only for an explicit overlay peer departure, never an IP/route change.
    pub fn remove_peer(&mut self, peer_id: &str) {
        self.peers.remove(peer_id);
    }
    /// Caller invokes this when the live peer's source address changes.
    /// The old route's challenge must not authenticate a new source route.
    pub fn invalidate_pending(&mut self, peer_id: &str) {
        if let Some(remote) = self.peers.get_mut(peer_id) {
            remote.pending = None;
        }
    }
    /// Keep the confirmed pin through staleness/disablement. Neither condition
    /// permits falling back to an older connection's legacy media identity.
    pub fn confirmed_fingerprint(&self, peer_id: &str) -> Option<[u8; 32]> {
        self.peers
            .get(peer_id)?
            .confirmed
            .as_ref()
            .map(|confirmed| confirmed.envelope.identity.fingerprint)
    }
    /// The caller supplies this connection's authenticated peer and TLS pin,
    /// not the identity claimed in Hello. Only UDP's challenge exchange may
    /// install a session. This path emits Apply or nothing, never Send, and
    /// shares UDP's high-water mark so duplicates cannot refresh freshness.
    pub fn receive_confirmed(
        &mut self,
        peer_id: &str,
        fingerprint: [u8; 32],
        bytes: &[u8],
        now_ms: u64,
        monotonic_ms: u64,
    ) -> Result<Vec<MemberSyncAction>, MemberSyncError> {
        let packet = MemberPacket::decode(bytes)?;
        let MemberMessage::State(envelope) = &packet.message else {
            return Err(MemberSyncError::Authentication);
        };
        if envelope.room_id != self.room_id
            || envelope.identity.peer_id != peer_id
            || peer_id == self.identity.peer_id
            || envelope.identity.fingerprint != fingerprint
            || now_ms.abs_diff(envelope.issued_at_ms) > CLOCK_SKEW
        {
            return Err(MemberSyncError::Authentication);
        }
        let mut auth = self.authenticator(&packet.message);
        auth.update(&packet.unsigned_bytes()?);
        auth.verify_slice(&packet.mac)
            .map_err(|_| MemberSyncError::Authentication)?;
        let remote = self
            .peers
            .get_mut(peer_id)
            .ok_or(MemberSyncError::Authentication)?;
        if remote.disabled {
            return Err(MemberSyncError::Replay);
        }
        let confirmed = remote
            .confirmed
            .as_mut()
            .ok_or(MemberSyncError::Authentication)?;
        if confirmed.envelope.identity != envelope.identity {
            return Err(MemberSyncError::Authentication);
        }
        let MemberMessage::State(envelope) = packet.message else {
            unreachable!("checked state variant")
        };
        Self::apply_current(confirmed, envelope, monotonic_ms)
    }
    fn remote(&mut self, id: &str) -> Result<&mut Remote, MemberSyncError> {
        if !self.peers.contains_key(id) && self.peers.len() >= MAX_PEERS {
            return Err(MemberSyncError::Limited);
        }
        Ok(self.peers.entry(id.to_owned()).or_default())
    }
    fn expire_remote(remote: &mut Remote, now: u64) {
        if remote.pending.as_ref().is_some_and(|p| now >= p.deadline) {
            remote.pending = None;
            let delay = 750_u64
                .saturating_mul(1_u64 << remote.failures.min(6))
                .min(30_000);
            remote.failures = remote.failures.saturating_add(1);
            remote.retry_at = now.saturating_add(delay);
        }
        remote.answered.retain(|(_, expiry)| now < *expiry);
    }
    pub fn expire(&mut self, monotonic_ms: u64) -> Vec<MemberSyncAction> {
        let mut actions = Vec::new();
        for (id, remote) in &mut self.peers {
            Self::expire_remote(remote, monotonic_ms);
            if let Some(c) = &mut remote.confirmed {
                if !c.stale && monotonic_ms.saturating_sub(c.last_seen) >= STALE_AFTER {
                    c.stale = true;
                    actions.push(MemberSyncAction::Stale {
                        peer_id: id.clone(),
                    });
                }
            }
        }
        actions
    }
    /// source_peer_id is supplied only AFTER the caller verifies live overlay
    /// identity + source IP and signal port. Never pass an untrusted JSON ID.
    /// At most one action is emitted per packet, at most 64 per expire call.
    pub fn receive(
        &mut self,
        source_peer_id: &str,
        bytes: &[u8],
        now_ms: u64,
        monotonic_ms: u64,
        nonce: [u8; 32],
    ) -> Result<Vec<MemberSyncAction>, MemberSyncError> {
        let packet = MemberPacket::decode(bytes)?;
        let (room, sender, issued) = match &packet.message {
            MemberMessage::State(e) | MemberMessage::Response { state: e, .. } => {
                (e.room_id, &e.identity, e.issued_at_ms)
            }
            MemberMessage::Challenge(c) => (c.room_id, &c.sender, c.issued_at_ms),
        };
        if room != self.room_id
            || sender.peer_id != source_peer_id
            || sender.peer_id == self.identity.peer_id
            || now_ms.abs_diff(issued) > CLOCK_SKEW
        {
            return Err(MemberSyncError::Authentication);
        }
        let mut auth = self.authenticator(&packet.message);
        auth.update(&packet.unsigned_bytes()?);
        auth.verify_slice(&packet.mac)
            .map_err(|_| MemberSyncError::Authentication)?;
        match packet.message {
            MemberMessage::State(e) => {
                let local = self.identity.clone();
                let room_id = self.room_id;
                let remote = self.remote(source_peer_id)?;
                Self::expire_remote(remote, monotonic_ms);
                if remote.disabled || remote.retired.contains(&e.identity.session_id) {
                    return Err(MemberSyncError::Replay);
                }
                if let Some(c) = &mut remote.confirmed {
                    if c.envelope.identity.session_id == e.identity.session_id {
                        if c.envelope.identity != e.identity {
                            return Err(MemberSyncError::Authentication);
                        }
                        return Self::apply_current(c, e, monotonic_ms);
                    }
                }
                // One outstanding nonce is never replaced by arriving packets.
                if remote.pending.is_some() || monotonic_ms < remote.retry_at {
                    return Ok(Vec::new());
                }
                remote.pending = Some(Pending {
                    identity: e.identity.clone(),
                    sequence: e.sequence,
                    revision: e.state_revision,
                    state: e.state.clone(),
                    nonce,
                    deadline: monotonic_ms.saturating_add(CHALLENGE_TTL),
                });
                let challenge = MemberChallenge {
                    room_id,
                    sender: local,
                    target: e.identity,
                    nonce,
                    issued_at_ms: now_ms,
                };
                Ok(vec![MemberSyncAction::Send {
                    peer_id: source_peer_id.to_owned(),
                    packet: self.sign(MemberMessage::Challenge(challenge))?,
                }])
            }
            MemberMessage::Challenge(c) => {
                if c.target != self.identity {
                    return Err(MemberSyncError::Authentication);
                }
                let remote = self.remote(source_peer_id)?;
                Self::expire_remote(remote, monotonic_ms);
                if remote.disabled
                    || remote.retired.contains(&c.sender.session_id)
                    || remote.answered.iter().any(|(n, _)| *n == c.nonce)
                {
                    return Err(MemberSyncError::Replay);
                }
                if remote.answered.len() >= 8 {
                    return Err(MemberSyncError::Limited);
                }
                remote
                    .answered
                    .push((c.nonce, monotonic_ms.saturating_add(60_001)));
                let state = self.envelope(now_ms)?;
                Ok(vec![MemberSyncAction::Send {
                    peer_id: source_peer_id.to_owned(),
                    packet: self.sign(MemberMessage::Response {
                        receiver_session_id: c.sender.session_id,
                        nonce: c.nonce,
                        state,
                    })?,
                }])
            }
            MemberMessage::Response {
                receiver_session_id,
                nonce,
                state: e,
            } => {
                if receiver_session_id != self.identity.session_id {
                    return Err(MemberSyncError::Authentication);
                }
                let remote = self.remote(source_peer_id)?;
                Self::expire_remote(remote, monotonic_ms);
                if remote.disabled || remote.retired.contains(&e.identity.session_id) {
                    return Err(MemberSyncError::Replay);
                }
                let pending = remote.pending.as_ref().ok_or(MemberSyncError::Replay)?;
                if pending.identity != e.identity
                    || pending.nonce != nonce
                    || e.sequence <= pending.sequence
                    || e.state_revision < pending.revision
                    || (e.state_revision == pending.revision && e.state != pending.state)
                {
                    return Err(MemberSyncError::Authentication);
                }
                if remote.confirmed.is_some() && remote.retired.len() >= 8 {
                    remote.disabled = true;
                    remote.pending = None;
                    if let Some(confirmed) = &mut remote.confirmed {
                        confirmed.stale = true;
                    }
                    return Ok(vec![MemberSyncAction::Disabled {
                        peer_id: source_peer_id.to_owned(),
                    }]);
                }
                remote.pending = None;
                remote.failures = 0;
                remote.retry_at = 0;
                if let Some(old) = remote.confirmed.take() {
                    remote.retired.push(old.envelope.identity.session_id);
                }
                let action = MemberSyncAction::Apply {
                    identity: e.identity.clone(),
                    state_revision: e.state_revision,
                    state: e.state.clone(),
                    new_session: true,
                };
                remote.confirmed = Some(Confirmed {
                    envelope: e,
                    last_seen: monotonic_ms,
                    stale: false,
                });
                Ok(vec![action])
            }
        }
    }
    fn apply_current(
        c: &mut Confirmed,
        e: MemberStateEnvelope,
        now: u64,
    ) -> Result<Vec<MemberSyncAction>, MemberSyncError> {
        if e.sequence <= c.envelope.sequence
            || e.state_revision < c.envelope.state_revision
            || (e.state_revision == c.envelope.state_revision && e.state != c.envelope.state)
        {
            return Err(MemberSyncError::Replay);
        }
        let publish =
            c.stale || e.state != c.envelope.state || e.state_revision != c.envelope.state_revision;
        c.last_seen = now;
        c.stale = false;
        c.envelope = e;
        if publish {
            Ok(vec![MemberSyncAction::Apply {
                identity: c.envelope.identity.clone(),
                state_revision: c.envelope.state_revision,
                state: c.envelope.state.clone(),
                new_session: false,
            }])
        } else {
            Ok(Vec::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn identity(peer: &str, n: u8) -> MemberIdentity {
        MemberIdentity {
            peer_id: peer.into(),
            session_id: [n; 16],
            fingerprint: [n; 32],
        }
    }
    fn state() -> LocalMemberState {
        LocalMemberState {
            display_name: "member".into(),
            is_muted: false,
            is_deafened: false,
            active_stream: None,
        }
    }
    fn ticket() -> RoomTicket {
        let mut t = RoomTicket::generate(lanvox_proto::NetworkMode::EasyTier, "test");
        t.room_id = [1; 16];
        t.master_secret = [2; 32];
        t
    }
    fn machine(peer: &str, n: u8) -> MemberSync {
        MemberSync::new(&ticket(), identity(peer, n), state()).unwrap()
    }
    fn sent(actions: Vec<MemberSyncAction>) -> Vec<u8> {
        match actions.into_iter().next().unwrap() {
            MemberSyncAction::Send { packet, .. } => packet,
            _ => panic!("expected challenge or response"),
        }
    }
    fn confirm(a: &mut MemberSync, b: &mut MemberSync, now: u64) -> Vec<MemberSyncAction> {
        let first = b.full_state(1000).unwrap();
        let challenge = sent(
            a.receive(&b.identity.peer_id, &first, 1000, now, [now as u8; 32])
                .unwrap(),
        );
        let response = sent(
            b.receive(&a.identity.peer_id, &challenge, 1000, now, [0; 32])
                .unwrap(),
        );
        a.receive(&b.identity.peer_id, &response, 1000, now, [0; 32])
            .unwrap()
    }
    #[test]
    fn canonical_authentication_source_room_version_and_every_byte_tamper() {
        let mut a = machine("a", 1);
        let mut b = machine("b", 2);
        let bytes = b.full_state(1000).unwrap();
        // Independent Python hashlib/HMAC RFC5869 calculation, fixed room=01,
        // secret=02, identity=b/session=02/fingerprint=02, seq=rev=1.
        let expected = "6243f2372bc32403403818cf079bc92f518d5230babdf30b1fd1ad3d4f0a9766";
        let actual: String = bytes[bytes.len() - 32..]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(actual, expected);
        assert!(a.receive("wrong", &bytes, 1000, 0, [1; 32]).is_err());
        assert!(a.receive("a", &bytes, 1000, 0, [1; 32]).is_err());
        assert!(a.receive("b", &bytes, 31_001, 0, [1; 32]).is_err());
        for i in 0..bytes.len() {
            let mut changed = bytes.clone();
            changed[i] ^= 1;
            assert!(
                machine("a", 1)
                    .receive("b", &changed, 1000, 0, [1; 32])
                    .is_err(),
                "accepted tamper at {i}"
            );
        }
        let mut wrong = machine("a", 1);
        wrong.room_id = [7; 16];
        assert!(wrong.receive("b", &bytes, 1000, 0, [1; 32]).is_err());
        let mut other = machine("a", 1);
        other.secret = [7; 32];
        assert!(other.receive("b", &bytes, 1000, 0, [1; 32]).is_err());
        assert!(lanvox_proto::is_v2_packet(&bytes));
        let mut version = bytes.clone();
        version[4] = 3;
        assert!(lanvox_proto::is_v2_packet(&version));
        assert!(MemberPacket::decode(&version).is_err());
    }
    #[test]
    fn challenge_response_is_fresh_bound_consumed_and_cannot_regress_candidate() {
        let mut a = machine("a", 1);
        let mut b = machine("b", 2);
        b.update_local_at_revision(state(), 3).unwrap();
        let first = b.full_state(1000).unwrap();
        let challenge = sent(a.receive("b", &first, 1000, 0, [9; 32]).unwrap());
        // A second announcement does not replace the existing challenge nonce.
        assert!(a
            .receive("b", &b.full_state(1000).unwrap(), 1000, 1, [8; 32])
            .unwrap()
            .is_empty());
        let response = sent(b.receive("a", &challenge, 1000, 2, [0; 32]).unwrap());
        assert!(b.receive("a", &challenge, 1000, 2, [0; 32]).is_err());
        let mut decoded = MemberPacket::decode(&response).unwrap();
        let mut regressed = decoded.message.clone();
        if let MemberMessage::Response { state, .. } = &mut regressed {
            state.state_revision = 2;
        }
        assert!(a
            .receive("b", &b.sign(regressed).unwrap(), 1000, 3, [0; 32])
            .is_err());
        if let MemberMessage::Response { state, .. } = &mut decoded.message {
            state.state.display_name = "conflict".into();
        }
        let conflict = b.sign(decoded.message).unwrap();
        assert!(a.receive("b", &conflict, 1000, 3, [0; 32]).is_err());
        assert!(matches!(
            a.receive("b", &response, 1000, 3, [0; 32])
                .unwrap()
                .as_slice(),
            [MemberSyncAction::Apply {
                new_session: true,
                ..
            }]
        ));
        assert!(a.receive("b", &response, 1000, 4, [0; 32]).is_err());
    }
    #[test]
    fn challenge_and_response_every_byte_authenticated_and_answer_cache_bounded() {
        let mut a = machine("a", 1);
        let mut b = machine("b", 2);
        let initial = b.full_state(1000).unwrap();
        let challenge = sent(a.receive("b", &initial, 1000, 0, [9; 32]).unwrap());
        let response = sent(b.receive("a", &challenge, 1000, 0, [0; 32]).unwrap());
        for (bytes, source, receiver) in [(&challenge, "a", "b"), (&response, "b", "a")] {
            for i in 0..bytes.len() {
                let mut changed = bytes.clone();
                changed[i] ^= 1;
                assert!(machine(receiver, if receiver == "a" { 1 } else { 2 })
                    .receive(source, &changed, 1000, 0, [0; 32])
                    .is_err());
            }
        }
        let mut b = machine("b", 2);
        for n in 0..8 {
            let c = MemberChallenge {
                room_id: a.room_id,
                sender: a.identity.clone(),
                target: b.identity.clone(),
                nonce: [n; 32],
                issued_at_ms: 1000,
            };
            assert_eq!(
                b.receive(
                    "a",
                    &a.sign(MemberMessage::Challenge(c)).unwrap(),
                    1000,
                    0,
                    [0; 32]
                )
                .unwrap()
                .len(),
                1
            );
        }
        let c = MemberChallenge {
            room_id: a.room_id,
            sender: a.identity.clone(),
            target: b.identity.clone(),
            nonce: [20; 32],
            issued_at_ms: 1000,
        };
        assert!(matches!(
            b.receive(
                "a",
                &a.sign(MemberMessage::Challenge(c)).unwrap(),
                1000,
                0,
                [0; 32]
            ),
            Err(MemberSyncError::Limited)
        ));
        assert_eq!(b.peers["a"].answered.len(), 8);
        // At the inclusive +/-30s wall-clock boundaries, a future-dated
        // challenge remains valid exactly60s later. Keep its consumed nonce.
        let mut b = machine("b", 2);
        let future = MemberChallenge {
            room_id: a.room_id,
            sender: a.identity.clone(),
            target: b.identity.clone(),
            nonce: [42; 32],
            issued_at_ms: 31_000,
        };
        let bytes = a.sign(MemberMessage::Challenge(future)).unwrap();
        assert_eq!(b.receive("a", &bytes, 1000, 0, [0; 32]).unwrap().len(), 1);
        assert!(matches!(
            b.receive("a", &bytes, 61_000, 60_000, [0; 32]),
            Err(MemberSyncError::Replay)
        ));
    }
    #[test]
    fn sequence_revision_conflicts_stale_and_source_migration_keep_highwater() {
        let mut a = machine("a", 1);
        let mut b = machine("b", 2);
        confirm(&mut a, &mut b, 0);
        let fresh = b.full_state(1000).unwrap();
        assert!(a.receive("b", &fresh, 1000, 1, [0; 32]).unwrap().is_empty());
        assert!(a.receive("b", &fresh, 1000, 2, [0; 32]).is_err());
        let mut e = b.envelope(1000).unwrap();
        e.state.display_name = "conflict".into();
        let conflict = b.sign(MemberMessage::State(e)).unwrap();
        assert!(a.receive("b", &conflict, 1000, 3, [0; 32]).is_err());
        let mut e = b.envelope(1000).unwrap();
        e.identity.fingerprint = [9; 32];
        let changed = b.sign(MemberMessage::State(e)).unwrap();
        assert!(a.receive("b", &changed, 1000, 3, [0; 32]).is_err());
        assert!(matches!(
            a.expire(5001).as_slice(),
            [MemberSyncAction::Stale { .. }]
        ));
        assert!(a.expire(6000).is_empty());
        a.invalidate_pending("b");
        assert!(a.receive("b", &fresh, 1000, 6000, [0; 32]).is_err());
        assert!(matches!(
            a.receive("b", &b.full_state(1000).unwrap(), 1000, 6001, [0; 32])
                .unwrap()
                .as_slice(),
            [MemberSyncAction::Apply {
                new_session: false,
                ..
            }]
        ));
    }
    #[test]
    fn ttl_backoff_old_nonce_and_address_change() {
        let mut a = machine("a", 1);
        let mut b = machine("b", 2);
        let first = b.full_state(1000).unwrap();
        let challenge = sent(a.receive("b", &first, 1000, 0, [1; 32]).unwrap());
        let response = sent(b.receive("a", &challenge, 1000, 0, [0; 32]).unwrap());
        assert!(a.receive("b", &response, 1000, 5000, [0; 32]).is_err());
        assert!(a
            .receive("b", &b.full_state(1000).unwrap(), 1000, 5749, [2; 32])
            .unwrap()
            .is_empty());
        let challenge2 = sent(
            a.receive("b", &b.full_state(1000).unwrap(), 1000, 5750, [2; 32])
                .unwrap(),
        );
        assert!(a.receive("b", &response, 1000, 5751, [0; 32]).is_err());
        let response2 = sent(b.receive("a", &challenge2, 1000, 5750, [0; 32]).unwrap());
        a.invalidate_pending("b");
        assert!(a.receive("b", &response2, 1000, 5751, [0; 32]).is_err());
    }
    #[test]
    fn confirmed_quic_and_udp_share_ordering_revision_and_freshness() {
        let mut a = machine("a", 1);
        let mut b = machine("b", 2);
        confirm(&mut a, &mut b, 0);
        assert_eq!(a.confirmed_fingerprint("b"), Some([2; 32]));
        let older = b.full_state(1000).unwrap();
        let mut updated = state();
        updated.is_muted = true;
        b.update_local(updated.clone()).unwrap();
        let newer = b.full_state(1000).unwrap();
        assert!(matches!(
            a.receive_confirmed("b", [2; 32], &newer, 1000, 1)
                .unwrap()
                .as_slice(),
            [MemberSyncAction::Apply { state, new_session: false, .. }] if *state == updated
        ));
        // Both routes reject the older state and the identical new envelope.
        for packet in [&older, &newer] {
            assert!(matches!(
                a.receive("b", packet, 1000, 2, [0; 32]),
                Err(MemberSyncError::Replay)
            ));
            assert!(matches!(
                a.receive_confirmed("b", [2; 32], packet, 1000, 2),
                Err(MemberSyncError::Replay)
            ));
        }
        let udp_first = b.full_state(1000).unwrap();
        assert!(a
            .receive("b", &udp_first, 1000, 3, [0; 32])
            .unwrap()
            .is_empty());
        assert!(matches!(
            a.receive_confirmed("b", [2; 32], &udp_first, 1000, 4000),
            Err(MemberSyncError::Replay)
        ));
        // Replaying a packet on the other path did not extend the 5s TTL.
        assert!(matches!(
            a.expire(5003).as_slice(),
            [MemberSyncAction::Stale { .. }]
        ));
        assert_eq!(a.confirmed_fingerprint("b"), Some([2; 32]));
        assert!(matches!(
            a.receive_confirmed("b", [2; 32], &b.full_state(1000).unwrap(), 1000, 5004)
                .unwrap()
                .as_slice(),
            [MemberSyncAction::Apply {
                new_session: false,
                ..
            }]
        ));
        let mut conflict = b.envelope(1000).unwrap();
        conflict.state.is_muted = false;
        let bytes = b.sign(MemberMessage::State(conflict)).unwrap();
        assert!(matches!(
            a.receive_confirmed("b", [2; 32], &bytes, 1000, 5005),
            Err(MemberSyncError::Replay)
        ));
    }
    #[test]
    fn confirmed_quic_cannot_create_or_confirm_candidates_or_answer_challenges() {
        let mut a = machine("a", 1);
        let mut b = machine("b", 2);
        let first = b.full_state(1000).unwrap();
        assert!(a.receive_confirmed("b", [2; 32], &first, 1000, 0).is_err());
        assert!(a.peers.is_empty());
        assert_eq!(a.confirmed_fingerprint("b"), None);
        let challenge = sent(a.receive("b", &first, 1000, 0, [9; 32]).unwrap());
        let response = sent(b.receive("a", &challenge, 1000, 0, [0; 32]).unwrap());
        let latest = b.full_state(1000).unwrap();
        assert!(a.receive_confirmed("b", [2; 32], &latest, 1000, 1).is_err());
        assert!(a
            .receive_confirmed("b", [2; 32], &response, 1000, 1)
            .is_err());
        // An authenticated challenge is still not answered over this path.
        assert!(b
            .receive_confirmed("a", [1; 32], &challenge, 1000, 1)
            .is_err());
        assert_eq!(a.peers.len(), 1);
        assert!(a.peers["b"].confirmed.is_none());
        assert_eq!(a.peers["b"].pending.as_ref().unwrap().nonce, [9; 32]);
        assert!(matches!(
            a.receive("b", &response, 1000, 2, [0; 32])
                .unwrap()
                .as_slice(),
            [MemberSyncAction::Apply {
                new_session: true,
                ..
            }]
        ));
        assert!(a
            .receive_confirmed("b", [2; 32], &latest, 1000, 3)
            .unwrap()
            .is_empty());
        // An unknown peer cannot consume the bounded UDP candidate budget.
        for n in 3..100 {
            let peer_id = format!("p{n}");
            let mut peer = machine(&peer_id, n);
            assert!(a
                .receive_confirmed(&peer_id, [n; 32], &peer.full_state(1000).unwrap(), 1000, 4)
                .is_err());
        }
        assert_eq!(a.peers.len(), 1);
    }
    #[test]
    fn confirmed_quic_requires_current_pin_session_source_and_authentication() {
        let mut a = machine("a", 1);
        let mut b = machine("b", 2);
        confirm(&mut a, &mut b, 0);
        let bytes = b.full_state(1000).unwrap();
        for (peer, pin, wall) in [
            ("b", [3; 32], 1000),
            ("wrong", [2; 32], 1000),
            ("b", [2; 32], 31_001),
        ] {
            assert!(a.receive_confirmed(peer, pin, &bytes, wall, 1).is_err());
        }
        for i in 0..bytes.len() {
            let mut changed = bytes.clone();
            changed[i] ^= 1;
            assert!(
                a.receive_confirmed("b", [2; 32], &changed, 1000, 1)
                    .is_err(),
                "accepted QUIC tamper at {i}"
            );
        }
        let mut changed_pin = b.envelope(1000).unwrap();
        changed_pin.identity.fingerprint = [3; 32];
        let changed_pin = b.sign(MemberMessage::State(changed_pin)).unwrap();
        assert!(a
            .receive_confirmed("b", [3; 32], &changed_pin, 1000, 1)
            .is_err());
        let mut next = machine("b", 3);
        let new_session = next.full_state(1000).unwrap();
        assert!(a
            .receive_confirmed("b", [3; 32], &new_session, 1000, 1)
            .is_err());
        assert!(a.peers["b"].pending.is_none());
        // Wrong-route packets did not consume the authentic sequence.
        assert!(a
            .receive_confirmed("b", [2; 32], &bytes, 1000, 2)
            .unwrap()
            .is_empty());
        // A UDP-confirmed replacement invalidates the old connection's pin.
        confirm(&mut a, &mut next, 3);
        assert_eq!(a.confirmed_fingerprint("b"), Some([3; 32]));
        assert!(a
            .receive_confirmed("b", [2; 32], &b.full_state(1000).unwrap(), 1000, 4)
            .is_err());
        a.peers.get_mut("b").unwrap().disabled = true;
        assert_eq!(a.confirmed_fingerprint("b"), Some([3; 32]));
        assert!(matches!(
            a.receive_confirmed("b", [3; 32], &next.full_state(1000).unwrap(), 1000, 5),
            Err(MemberSyncError::Replay)
        ));
        a.remove_peer("b");
        assert_eq!(a.confirmed_fingerprint("b"), None);
    }
    #[test]
    fn bounded_peer_capacity_retired_sessions_and_disabled_once() {
        let mut a = machine("a", 1);
        for n in 0..64 {
            let mut peer = machine(&format!("p{n}"), 2);
            let bytes = peer.full_state(1000).unwrap();
            assert_eq!(
                a.receive(&format!("p{n}"), &bytes, 1000, 0, [n; 32])
                    .unwrap()
                    .len(),
                1
            );
        }
        let mut extra = machine("extra", 2);
        assert!(matches!(
            a.receive("extra", &extra.full_state(1000).unwrap(), 1000, 0, [1; 32]),
            Err(MemberSyncError::Limited)
        ));
        assert_eq!(a.peers.len(), 64);
        assert_eq!(a.peers.values().filter(|r| r.pending.is_some()).count(), 64);
        let mut a = machine("a", 1);
        let mut old = machine("b", 2);
        confirm(&mut a, &mut old, 0);
        let replay = old.full_state(1000).unwrap();
        for n in 3..=10 {
            let mut b = machine("b", n);
            assert!(matches!(
                confirm(&mut a, &mut b, n as u64).as_slice(),
                [MemberSyncAction::Apply {
                    new_session: true,
                    ..
                }]
            ));
        }
        assert_eq!(a.peers["b"].retired.len(), 8);
        assert!(a.receive("b", &replay, 1000, 20, [0; 32]).is_err());
        let mut b = machine("b", 11);
        assert!(matches!(
            confirm(&mut a, &mut b, 30).as_slice(),
            [MemberSyncAction::Disabled { .. }]
        ));
        assert!(a
            .receive("b", &b.full_state(1000).unwrap(), 1000, 31, [0; 32])
            .is_err());
        a.remove_peer("b");
        assert!(!a.peers.contains_key("b"));
    }
    #[test]
    fn local_version_exhaustion_and_watch_coalescing() {
        let mut a = machine("a", 1);
        let mut s = state();
        s.is_muted = true;
        assert!(a.update_local_at_revision(s.clone(), 9).unwrap());
        assert_eq!(a.local_revision(), 9);
        assert!(!a.update_local_at_revision(s.clone(), 9).unwrap());
        assert!(a.update_local_at_revision(state(), 9).is_err());
        a.sequence = u64::MAX;
        assert!(matches!(
            a.full_state(1000),
            Err(MemberSyncError::Exhausted)
        ));
        a.revision = u64::MAX;
        assert!(matches!(
            a.update_local(state()),
            Err(MemberSyncError::Exhausted)
        ));
    }
}
