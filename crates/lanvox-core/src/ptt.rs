//! Native hold authority; no wire or IPC can construct its private identities.
use crate::{EngineState, LanVoxEngine};
use lanvox_audio::{AudioControls, AudioTransmitController, AudioTransmitGate, AudioTransmitStamp};
use serde::Serialize;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLockWriteGuard};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Uninitialized,
    Continuous,
    Global,
}

pub(crate) struct PttAuthority {
    identity: Arc<()>,
    pub(crate) gate: AudioTransmitGate,
    controller: AudioTransmitController,
    mode: Mode,
    revision: u64,
    incarnation: u64,
    attempt: u64,
    rebinding: bool,
    voice: Option<AudioControls>,
    pub(crate) manual_muted: bool,
    closed: bool,
    hold: Option<AudioTransmitStamp>,
}

#[derive(Clone)]
pub struct GlobalPttBinding {
    authority: Arc<()>,
    revision: u64,
    incarnation: u64,
    room: [u8; 16],
}
impl PartialEq for GlobalPttBinding {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.authority, &other.authority)
            && self.revision == other.revision
            && self.incarnation == other.incarnation
            && self.room == other.room
    }
}
impl Eq for GlobalPttBinding {}
impl GlobalPttBinding {
    pub fn revision(&self) -> u64 {
        self.revision
    }
}
impl std::fmt::Debug for GlobalPttBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GlobalPttBinding(<native>)")
    }
}
#[derive(Clone)]
pub struct GlobalPttHold {
    binding: GlobalPttBinding,
    stamp: AudioTransmitStamp,
}
impl std::fmt::Debug for GlobalPttHold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GlobalPttHold(<native>)")
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct PttStatus {
    pub revision: u64,
    pub manual_muted: bool,
    pub effective_muted: bool,
    pub held: bool,
    pub voice_ready: bool,
}

impl PttAuthority {
    pub(crate) fn new() -> Self {
        let (gate, mut controller) = AudioTransmitGate::new_closed(Instant::now());
        controller.begin_continuous();
        Self {
            identity: Arc::new(()),
            gate,
            controller,
            mode: Mode::Continuous,
            revision: 0,
            incarnation: 0,
            attempt: 0,
            rebinding: false,
            voice: None,
            manual_muted: false,
            closed: false,
            hold: None,
        }
    }
    fn configure(&mut self, enabled: bool, global: bool) -> u64 {
        self.controller.close();
        self.hold = None;
        self.revision = match self.revision.checked_add(1) {
            Some(revision) if !self.closed => revision,
            _ => {
                self.closed = true;
                self.controller.retire();
                return self.revision;
            }
        };
        self.mode = if enabled && global {
            Mode::Global
        } else {
            Mode::Continuous
        };
        if self.mode == Mode::Continuous && !self.rebinding {
            self.controller.begin_continuous();
        }
        self.revision
    }
    pub(crate) fn clear_voice(&mut self) {
        self.invalidate_attempt();
        self.rebinding = false;
        if let Some(voice) = self.voice.take() {
            voice.retire_transmit();
        }
        self.controller.close();
        self.hold = None;
        if self.mode == Mode::Continuous && !self.closed && !self.rebinding {
            self.controller.begin_continuous();
        }
    }
    fn invalidate_attempt(&mut self) {
        if let Some(next) = self.attempt.checked_add(1) {
            self.attempt = next;
        } else {
            self.closed = true;
            self.controller.retire();
        }
    }
    pub(crate) fn begin_voice_start(&mut self) -> u64 {
        self.clear_voice();
        self.attempt
    }
    #[cfg(test)]
    pub(crate) fn current_attempt_for_test(&self) -> u64 {
        self.attempt
    }
    pub(crate) fn attempt_is_current(&self, attempt: u64) -> bool {
        self.attempt == attempt && !self.closed
    }
    pub(crate) fn install_voice(&mut self, attempt: u64, controls: AudioControls) -> bool {
        if !self.attempt_is_current(attempt) {
            controls.retire_transmit();
            return false;
        }
        let Some(next) = self.incarnation.checked_add(1) else {
            controls.retire_transmit();
            self.closed = true;
            self.controller.retire();
            return false;
        };
        self.incarnation = next;
        self.voice = Some(controls);
        true
    }
    pub(crate) fn invalidate_device(&mut self) {
        self.controller.close();
        self.hold = None;
        if let Some(next) = self.incarnation.checked_add(1) {
            self.incarnation = next;
        } else {
            self.closed = true;
            self.controller.retire();
        }
        if self.mode == Mode::Continuous && !self.closed && !self.rebinding {
            self.controller.begin_continuous();
        }
    }
    pub(crate) fn begin_device_rebind(&mut self) -> u64 {
        self.invalidate_attempt();
        self.invalidate_device();
        self.rebinding = true;
        self.controller.close();
        self.attempt
    }
    pub(crate) fn finish_device_rebind(&mut self, attempt: u64) {
        if self.attempt == attempt {
            self.rebinding = false;
            if self.mode == Mode::Continuous && !self.closed {
                self.controller.begin_continuous();
            }
        }
    }
    fn ready(&self) -> bool {
        !self.closed
            && !self.rebinding
            && self.voice.as_ref().is_some_and(|controls| {
                controls.media_permitted()
                    && controls
                        .transmit_lifetime()
                        .is_some_and(|alive| alive.load(Ordering::Acquire))
            })
    }
    pub(crate) fn effective_muted(&self, deafened: bool) -> bool {
        self.manual_muted
            || deafened
            || self.closed
            || self.rebinding
            || self.mode == Mode::Uninitialized
            || self.gate.capture_stamp_at(Instant::now()).is_none()
            || (self.mode == Mode::Global && !self.ready())
    }
    /// Existing monotonic actual voice/device incarnation; no media grant.
    /// Also distinguishes a HUD's unobserved None -> Some -> None transition.
    pub(crate) fn hud_voice_incarnation(&self) -> u64 {
        self.incarnation
    }
    /// Read-only authority projection. Existing gate reads can atomically latch
    /// expired holds closed; never configure, renew, refresh or reopen capture.
    pub(crate) fn status(&self, deafened: bool) -> PttStatus {
        let voice_ready = self.ready();
        PttStatus {
            revision: self.revision,
            manual_muted: self.manual_muted,
            effective_muted: self.effective_muted(deafened),
            voice_ready,
            held: self.mode == Mode::Global
                && voice_ready
                && !self.manual_muted
                && !deafened
                && self
                    .hold
                    .as_ref()
                    .is_some_and(|stamp| self.gate.permits_at(stamp, Instant::now())),
        }
    }
    fn binding(&self, room: Option<[u8; 16]>) -> Option<GlobalPttBinding> {
        if self.mode != Mode::Global || !self.ready() {
            return None;
        }
        Some(GlobalPttBinding {
            authority: self.identity.clone(),
            revision: self.revision,
            incarnation: self.incarnation,
            room: room?,
        })
    }
}

impl LanVoxEngine {
    fn ptt_authority_state(&self) -> RwLockWriteGuard<'_, EngineState> {
        match self.state.write() {
            Ok(state) => state,
            Err(poison) => {
                // Native callbacks must neither unwind through a Win32 ABI nor
                // recover a potentially half-applied permission transaction.
                let mut state = poison.into_inner();
                state.ptt.closed = true;
                state.ptt.controller.retire();
                state.ptt.clear_voice();
                state
            }
        }
    }
    /// Tauri calls this before exposing commands or allowing device startup.
    pub fn initialize_ptt_closed(&self) {
        let mut state = self.ptt_authority_state();
        state.ptt.controller.close();
        state.ptt.hold = None;
        state.ptt.mode = Mode::Uninitialized;
        state.refresh_ptt_projection(&self.snapshots_tx);
    }
    pub fn configure_ptt(&self, enabled: bool, global: bool) -> u64 {
        let mut state = self.ptt_authority_state();
        let revision = state.ptt.configure(enabled, global);
        state.audio.push_to_talk = enabled;
        state.refresh_ptt_projection(&self.snapshots_tx);
        revision
    }
    pub fn cancel_ptt_configuration(&self, revision: u64) -> bool {
        let mut state = self.ptt_authority_state();
        if state.ptt.revision != revision {
            return false;
        }
        state.ptt.controller.close();
        state.ptt.hold = None;
        state.ptt.mode = Mode::Uninitialized;
        state.refresh_ptt_projection(&self.snapshots_tx);
        true
    }
    pub fn interrupt_global_ptt(&self) {
        let mut state = self.ptt_authority_state();
        if state.ptt.mode == Mode::Global {
            state.ptt.controller.close();
            state.ptt.hold = None;
            state.refresh_ptt_projection(&self.snapshots_tx);
        }
    }
    pub fn close_ptt(&self) {
        let mut state = self.ptt_authority_state();
        state.ptt.closed = true;
        state.ptt.controller.retire();
        state.ptt.clear_voice();
        state.refresh_ptt_projection(&self.snapshots_tx);
    }
    pub fn ptt_status(&self) -> PttStatus {
        let mut state = self.ptt_authority_state();
        state.refresh_ptt_projection(&self.snapshots_tx);
        state.ptt.status(state.audio.deafened)
    }
    pub fn global_ptt_binding(&self) -> Option<GlobalPttBinding> {
        let state = self.ptt_authority_state();
        state.ptt.binding(state.room_generation)
    }
    pub fn try_begin_global_hold(&self, binding: &GlobalPttBinding) -> Option<GlobalPttHold> {
        let mut state = self.ptt_authority_state();
        if state.ptt.binding(state.room_generation).as_ref() != Some(binding)
            || state.ptt.manual_muted
            || state.audio.deafened
        {
            return None;
        }
        let stamp = state.ptt.controller.begin_hold_at(Instant::now())?;
        state.ptt.hold = Some(stamp.clone());
        state.refresh_ptt_projection(&self.snapshots_tx);
        Some(GlobalPttHold {
            binding: binding.clone(),
            stamp,
        })
    }
    pub fn renew_global_hold(&self, binding: &GlobalPttBinding, hold: &GlobalPttHold) -> bool {
        let mut state = self.ptt_authority_state();
        if binding != &hold.binding
            || state.ptt.binding(state.room_generation).as_ref() != Some(binding)
            || state.ptt.manual_muted
            || state.audio.deafened
        {
            return false;
        }
        let renewed = state
            .ptt
            .controller
            .renew_hold_at(&hold.stamp, Instant::now());
        if !renewed {
            state.refresh_ptt_projection(&self.snapshots_tx);
        }
        renewed
    }
    pub fn end_global_hold(&self, hold: &GlobalPttHold) {
        let mut state = self.ptt_authority_state();
        if state.ptt.binding(state.room_generation).as_ref() == Some(&hold.binding)
            && state.ptt.controller.end_hold(&hold.stamp)
        {
            state.ptt.hold = None;
            state.refresh_ptt_projection(&self.snapshots_tx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bound_engine() -> LanVoxEngine {
        let engine = LanVoxEngine::default();
        engine.configure_ptt(true, true);
        {
            let mut state = engine.state.write().unwrap();
            state.room_generation = Some([1; 16]);
            let attempt = state.ptt.begin_voice_start();
            assert!(state
                .ptt
                .install_voice(attempt, engine.audio_controls.for_voice_instance()));
        }
        engine
    }

    #[test]
    fn native_deadline_expiry_latches_status_and_requires_a_new_hold() {
        let engine = bound_engine();
        let binding = engine.global_ptt_binding().unwrap();
        let hold = engine.try_begin_global_hold(&binding).unwrap();
        {
            let state = engine.state.read().unwrap();
            assert!(state
                .ptt
                .gate
                .capture_stamp_at(Instant::now() + std::time::Duration::from_millis(101))
                .is_none());
        }
        assert!(!engine.ptt_status().held);
        assert!(engine.ptt_status().effective_muted);
        assert!(!engine.renew_global_hold(&binding, &hold));
        let fresh = engine.try_begin_global_hold(&binding).unwrap();
        engine.end_global_hold(&hold);
        assert!(engine.renew_global_hold(&binding, &fresh));
    }

    #[test]
    fn device_rebind_blocks_until_its_exact_completion_and_rotates_binding() {
        let engine = bound_engine();
        let first = engine.global_ptt_binding().unwrap();
        let old = engine.try_begin_global_hold(&first).unwrap();
        let attempt = {
            let mut state = engine.state.write().unwrap();
            state.ptt.begin_device_rebind()
        };
        assert!(engine.global_ptt_binding().is_none());
        assert!(!engine.renew_global_hold(&first, &old));
        {
            let mut state = engine.state.write().unwrap();
            state.ptt.finish_device_rebind(attempt.wrapping_add(1));
        }
        assert!(engine.global_ptt_binding().is_none());
        {
            let mut state = engine.state.write().unwrap();
            state.ptt.finish_device_rebind(attempt);
        }
        let next = engine.global_ptt_binding().unwrap();
        assert_ne!(first, next);
        assert!(engine.try_begin_global_hold(&first).is_none());
        let fresh = engine.try_begin_global_hold(&next).unwrap();
        engine.end_global_hold(&old);
        assert!(engine.renew_global_hold(&next, &fresh));
    }

    #[test]
    fn native_callback_poison_recovery_permanently_closes_half_applied_authority() {
        let engine = bound_engine();
        let binding = engine.global_ptt_binding().unwrap();
        let hold = engine.try_begin_global_hold(&binding).unwrap();
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _transaction = engine.state.write().unwrap();
            panic!("injected authority transaction panic");
        }));
        assert!(poisoned.is_err());
        engine.interrupt_global_ptt();
        assert!(engine.ptt_status().effective_muted);
        assert!(!engine.ptt_status().held);
        assert!(engine.global_ptt_binding().is_none());
        assert!(!engine.renew_global_hold(&binding, &hold));
        engine.configure_ptt(false, false);
        assert!(engine.ptt_status().effective_muted);
        engine.close_ptt();
    }
}
