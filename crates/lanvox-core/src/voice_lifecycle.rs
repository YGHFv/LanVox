//! Process-local voice authority. No identifier supplied by IPC creates a lease.
use std::sync::atomic::{AtomicU64, Ordering};

use lanvox_audio::AudioOperationGate;
use serde::Serialize;
use tokio::sync::watch;

use crate::{CoreError, LanVoxEngine, VoiceSessionConfig, VoiceSessionError};

static NEXT_OPERATION: AtomicU64 = AtomicU64::new(0);

fn next_operation(counter: &AtomicU64) -> Option<u64> {
    counter
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
            (value < i64::MAX as u64).then_some(value.saturating_add(1))
        })
        .ok()
        .map(|previous| previous + 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoomGeneration(pub(crate) [u8; 16]);

#[derive(Clone)]
pub struct RoomVoiceLease {
    pub(crate) generation: RoomGeneration,
    operation: u64,
    pub(crate) gate: AudioOperationGate,
}

impl PartialEq for RoomVoiceLease {
    fn eq(&self, other: &Self) -> bool {
        self.generation == other.generation && self.operation == other.operation
    }
}
impl Eq for RoomVoiceLease {}

impl std::fmt::Debug for RoomVoiceLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoomVoiceLease")
            .field("generation", &self.generation_hex())
            .field("operation", &self.operation)
            .finish_non_exhaustive()
    }
}

impl RoomVoiceLease {
    pub fn generation_hex(&self) -> String {
        self.generation
            .0
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    pub fn operation(&self) -> u64 {
        self.operation
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomVoicePhase {
    PreparingNative,
    WaitingForPeer,
    StartingMedia,
    MediaRunning,
    Interrupted,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceInterruptionReason {
    FocusLoss,
    FocusTransient,
    FocusDuck,
    ServiceDestroyed,
    NotificationStop,
    ActivityDestroyed,
    PermissionRevoked,
    NativeError,
    DeviceError,
    Canceled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoomVoiceStatus {
    pub generation: String,
    pub operation: String,
    pub phase: RoomVoicePhase,
    pub reason: Option<VoiceInterruptionReason>,
}

pub(crate) struct VoiceAuthority {
    pub current: Option<RoomVoiceLease>,
    status: watch::Sender<Option<RoomVoiceStatus>>,
}

impl Default for VoiceAuthority {
    fn default() -> Self {
        let (status, _) = watch::channel(None);
        Self {
            current: None,
            status,
        }
    }
}

impl VoiceAuthority {
    pub fn matches(&self, lease: &RoomVoiceLease) -> bool {
        self.current.as_ref() == Some(lease)
    }

    pub fn is_current(&self, lease: &RoomVoiceLease) -> bool {
        self.matches(lease) && !lease.gate.is_revoked()
    }

    pub fn phase(
        &mut self,
        lease: &RoomVoiceLease,
        phase: RoomVoicePhase,
        reason: Option<VoiceInterruptionReason>,
    ) {
        if self.matches(lease) {
            self.status.send_if_modified(|status| {
                let next = Some(RoomVoiceStatus {
                    generation: lease.generation_hex(),
                    operation: lease.operation().to_string(),
                    phase,
                    reason,
                });
                if *status == next {
                    false
                } else {
                    *status = next;
                    true
                }
            });
        }
    }

    pub fn clear(&mut self) {
        if let Some(lease) = self.current.take() {
            lease.gate.revoke();
        }
        self.status.send_replace(None);
    }
}

#[derive(Clone)]
pub(crate) struct RoomVoiceRequest {
    pub config: VoiceSessionConfig,
    pub lease: Option<RoomVoiceLease>,
}

struct ReservationGuard<'a> {
    engine: &'a LanVoxEngine,
    lease: RoomVoiceLease,
    armed: bool,
}
impl Drop for ReservationGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.engine
                .revoke_room_voice(&self.lease, VoiceInterruptionReason::Canceled);
        }
    }
}

impl LanVoxEngine {
    pub fn room_generation(&self) -> Option<RoomGeneration> {
        self.state
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .room_generation
            .map(RoomGeneration)
    }

    pub fn room_voice_is_current(&self, lease: &RoomVoiceLease) -> bool {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        state.room_generation == Some(lease.generation.0) && state.voice_authority.is_current(lease)
    }

    pub fn room_voice_status(&self) -> Option<RoomVoiceStatus> {
        self.state
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .voice_authority
            .status
            .borrow()
            .clone()
    }

    pub fn subscribe_room_voice_status(&self) -> watch::Receiver<Option<RoomVoiceStatus>> {
        self.state
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .voice_authority
            .status
            .subscribe()
    }

    /// Retire the previous operation before returning new native preparation
    /// authority. Session -> state is the sole lock order; no state guard awaits.
    pub async fn reserve_room_voice(
        &self,
        expected: RoomGeneration,
    ) -> Result<RoomVoiceLease, CoreError> {
        let mut session = self.session.lock().await;
        let room = session
            .as_mut()
            .filter(|room| room.generation == expected.0)
            .ok_or(CoreError::NotInRoom)?;
        // Exhaustion cannot wrap into an older Kotlin operation. Even this
        // terminal error retires the previous media owner before returning.
        let operation = match next_operation(&NEXT_OPERATION) {
            Some(operation) => operation,
            None => {
                {
                    let mut state = self
                        .state
                        .write()
                        .unwrap_or_else(|poison| poison.into_inner());
                    if let Some(old) = state.voice_authority.current.clone() {
                        old.gate.revoke();
                        state.voice_authority.phase(
                            &old,
                            RoomVoicePhase::Failed,
                            Some(VoiceInterruptionReason::NativeError),
                        );
                    }
                }
                if let Some(config) = &room.voice_config {
                    config.send_replace(None);
                }
                room.voice_owner = None;
                if let Some(mut voice) = room.voice.take() {
                    voice.stop().await;
                }
                return Err(VoiceSessionError::Trust("voice operation counter exhausted").into());
            }
        };
        let lease = {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            if state.room_generation != Some(expected.0) {
                return Err(CoreError::NotInRoom);
            }
            state.retire_game_voice();
            if let Some(old) = state.voice_authority.current.take() {
                old.gate.revoke();
            }
            let lease = RoomVoiceLease {
                generation: expected,
                operation,
                gate: AudioOperationGate::new(),
            };
            state.voice_authority.current = Some(lease.clone());
            state
                .voice_authority
                .phase(&lease, RoomVoicePhase::PreparingNative, None);
            lease
        };
        let mut cancellation = ReservationGuard {
            engine: self,
            lease: lease.clone(),
            armed: true,
        };
        room.voice_operation = Some(lease.clone());
        if let Some(config) = &room.voice_config {
            config.send_replace(None);
        }
        room.voice_owner = None;
        if let Some(mut voice) = room.voice.take() {
            voice.stop().await;
        }
        cancellation.armed = false;
        Ok(lease)
    }

    /// Safe in a native callback: short synchronous authority lock only.
    pub fn revoke_room_voice(
        &self,
        lease: &RoomVoiceLease,
        reason: VoiceInterruptionReason,
    ) -> bool {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        let revoked = lease.gate.revoke();
        if state.voice_authority.matches(lease) {
            state.retire_game_voice();
        }
        if state.room_generation == Some(lease.generation.0)
            && state.voice_authority.matches(lease)
            && revoked
        {
            state
                .voice_authority
                .phase(lease, RoomVoicePhase::Interrupted, Some(reason));
            true
        } else {
            false
        }
    }

    pub async fn start_room_voice_for_lease(
        self: &std::sync::Arc<Self>,
        lease: &RoomVoiceLease,
        config: VoiceSessionConfig,
    ) -> Result<(), CoreError> {
        if config.local_port != 19443 {
            return Err(VoiceSessionError::Trust("room voice requires media port 19443").into());
        }
        if !self.room_voice_is_current(lease) {
            return Err(VoiceSessionError::Stopped.into());
        }
        self.start_room_presence().await?;
        let session = self.session.lock().await;
        let room = session
            .as_ref()
            .filter(|room| room.generation == lease.generation.0)
            .ok_or(CoreError::NotInRoom)?;
        let mut state = self
            .state
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if !state.voice_authority.is_current(lease) {
            return Err(VoiceSessionError::Stopped.into());
        }
        self.audio_controls.clear_device_error();
        room.voice_config
            .as_ref()
            .ok_or(CoreError::NotInRoom)?
            .send_replace(Some(RoomVoiceRequest {
                config,
                lease: Some(lease.clone()),
            }));
        state
            .voice_authority
            .phase(lease, RoomVoicePhase::WaitingForPeer, None);
        Ok(())
    }

    /// Exact operation cleanup. A late stop never clears another operation's
    /// config, native/audio runtime or status, and never stops room presence.
    pub async fn stop_room_voice_for_lease(&self, lease: &RoomVoiceLease) {
        {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            if state.voice_authority.matches(lease) {
                state.retire_game_voice();
            }
            let was_revoked = lease.gate.is_revoked();
            lease.gate.revoke();
            if !was_revoked {
                state
                    .voice_authority
                    .phase(lease, RoomVoicePhase::Stopped, None);
            }
        }
        let mut session = self.session.lock().await;
        let Some(room) = session
            .as_mut()
            .filter(|room| room.generation == lease.generation.0)
        else {
            return;
        };
        if let Some(config) = &room.voice_config {
            config.send_if_modified(|request| {
                if request.as_ref().and_then(|request| request.lease.as_ref()) == Some(lease) {
                    *request = None;
                    true
                } else {
                    false
                }
            });
        }
        if room.voice_owner.as_ref() == Some(lease) {
            room.voice_owner = None;
            if let Some(mut voice) = room.voice.take() {
                voice.stop().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_counter_never_wraps_or_exceeds_kotlin_signed_range() {
        let counter = AtomicU64::new(i64::MAX as u64 - 1);
        assert_eq!(next_operation(&counter), Some(i64::MAX as u64));
        assert_eq!(next_operation(&counter), None);
        assert_eq!(next_operation(&counter), None);
        assert_eq!(counter.load(Ordering::Acquire), i64::MAX as u64);
        let invalid = AtomicU64::new(u64::MAX);
        assert_eq!(next_operation(&invalid), None);
        assert_eq!(invalid.load(Ordering::Acquire), u64::MAX);
    }
}
