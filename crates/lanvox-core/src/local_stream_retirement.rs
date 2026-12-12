//! Local core membership retirement only; not capture/media joins or remote ack.
use super::{EngineState, LanVoxEngine, LocalStreamLease};
use std::sync::{Arc, Mutex, RwLock, Weak};

type LeaseResource = Mutex<
    Option<(
        lanvox_audio::GameAudioSourceGate,
        lanvox_transport::MediaSendFence,
    )>,
>;

/// Produced only by the original engine after synchronous exact-lease removal
/// or a healthy locked proof of its absence. Holds identity, not send authority.
/// This fact does not join an encoder/forwarder or acknowledge remote delivery.
pub struct LocalStreamRetirement {
    owner: Weak<RwLock<EngineState>>,
    resource: Weak<LeaseResource>,
    room_generation: [u8; 16],
    stream_generation: u64,
}

impl std::fmt::Debug for LocalStreamRetirement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LocalStreamRetirement(<local>)")
    }
}

impl LocalStreamRetirement {
    /// Correlate only to this original engine and lease, including an original
    /// lease clone. Matching numeric room/stream generations is insufficient.
    pub fn confirms(&self, engine: &LanVoxEngine, lease: &LocalStreamLease) -> bool {
        Weak::ptr_eq(&self.owner, &Arc::downgrade(&engine.state))
            && Weak::ptr_eq(&self.owner, &lease.owner)
            && Weak::ptr_eq(&self.resource, &Arc::downgrade(&lease.game_audio))
            && self.room_generation == lease.room_generation
            && self.stream_generation == lease.stream_generation
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalStreamRetirementError {
    /// No side effects were performed on either engine or the foreign lease.
    ForeignLease,
    /// Revocation may have happened, but exact membership retirement is unproven.
    Unconfirmed,
}

impl EngineState {
    // Actual slot and local member publication are checked together under the
    // original healthy write lock. No history/secondary ownership ledger exists.
    fn stream_membership_absent(&self, lease: &LocalStreamLease) -> bool {
        if self.local_stream_generation < lease.stream_generation {
            return false;
        }
        if self.local_stream_lease.as_ref().is_some_and(|current| {
            Arc::ptr_eq(&current.game_audio, &lease.game_audio)
                || current.stream_generation == lease.stream_generation
                || !Weak::ptr_eq(&current.owner, &lease.owner)
        }) {
            return false;
        }
        match (
            self.room_generation,
            self.local_member_tx.as_ref(),
            self.endpoint.as_ref(),
            self.ticket.as_ref(),
        ) {
            (None, None, None, None) => {
                self.local_stream_lease.is_none()
                    && self.local_member_session.is_none()
                    && self.room_state.members.is_empty()
            }
            (Some(room), Some(sender), Some(endpoint), Some(_)) => {
                let published = sender.borrow();
                let (owned, _) = &*published;
                let Some(member) = self.room_state.members.get(&endpoint.peer_id) else {
                    return false;
                };
                if self.local_member_session.is_none()
                    || member.active_stream
                        != owned
                            .active_stream
                            .as_ref()
                            .map(|active| active.metadata.clone())
                {
                    return false;
                }
                if self.local_stream_lease.as_ref().is_some_and(|current| {
                    current.room_generation != room
                        || current.stream_generation > self.local_stream_generation
                }) {
                    return false;
                }
                match &owned.active_stream {
                    None => true,
                    Some(active) => {
                        active.stream_generation != lease.stream_generation
                            && self.local_stream_lease.as_ref().is_some_and(|current| {
                                current.stream_generation == active.stream_generation
                            })
                    }
                }
            }
            _ => false,
        }
    }
}

impl LanVoxEngine {
    // The sole stop mutation, shared with the existing bool API. Its original
    // current predicate, publication update and bool result are unchanged.
    pub(super) fn stop_local_stream_in_state(
        &self,
        state: &mut EngineState,
        lease: &LocalStreamLease,
    ) -> bool {
        if !state.stream_lease_is_current(lease) {
            return false;
        }
        state.local_stream_lease = None;
        match state.set_local_stream(None) {
            Some(changed) => {
                if changed {
                    state.publish(&self.snapshots_tx);
                }
                true
            }
            None => false,
        }
    }

    /// Revoke this engine's exact lease, then prove its local core membership
    /// retired. No manager/ingress/publication lock may be held by the caller.
    /// A stale original lease can prove absence without touching its successor.
    /// Poison, a residual original slot/publication or an incomplete update
    /// remains Unconfirmed, even if its fence is closed or room has changed.
    pub fn stop_local_stream_with_retirement(
        &self,
        lease: &LocalStreamLease,
    ) -> Result<LocalStreamRetirement, LocalStreamRetirementError> {
        if !Weak::ptr_eq(&lease.owner, &Arc::downgrade(&self.state)) {
            return Err(LocalStreamRetirementError::ForeignLease);
        }
        lease.retire();
        let Some(mut state) = self.stream_authority_state() else {
            return Err(LocalStreamRetirementError::Unconfirmed);
        };
        let original_slot = state.local_stream_lease.as_ref().is_some_and(|current| {
            Weak::ptr_eq(&current.owner, &lease.owner)
                && Arc::ptr_eq(&current.game_audio, &lease.game_audio)
        });
        if original_slot && !self.stop_local_stream_in_state(&mut state, lease) {
            return Err(LocalStreamRetirementError::Unconfirmed);
        }
        if !state.stream_membership_absent(lease) {
            return Err(LocalStreamRetirementError::Unconfirmed);
        }
        Ok(LocalStreamRetirement {
            owner: lease.owner.clone(),
            resource: Arc::downgrade(&lease.game_audio),
            room_generation: lease.room_generation,
            stream_generation: lease.stream_generation,
        })
    }
}
