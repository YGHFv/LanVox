//! End-to-end stereo PCM and permission regression tests using the production queue.
use super::*;
#[cfg(feature = "opus-game-audio")]
use crate::game_audio::*;

#[test]
fn actual_voice_observer_is_exact_reentrant_and_precedes_device_error_projection() {
    let base = AudioControls::new(&AudioPipelineConfig::default());
    assert!(!base.install_voice_retirement_observer(Arc::new(|| {})));
    let voice = base.for_voice_instance();
    let callback_voice = voice.clone();
    let calls = Arc::new(AtomicU64::new(0));
    let count = calls.clone();
    assert!(voice.install_voice_retirement_observer(Arc::new(move || {
        callback_voice.retire_transmit();
        assert!(callback_voice.telemetry().last_device_error.is_none());
        count.fetch_add(1, Ordering::Relaxed);
    })));
    voice.set_audio_state(true, true, NoiseSuppressionMode::Off);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    voice.record_device_error("device disappeared".into());
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    voice.retire_transmit();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let replacement = base.for_voice_instance();
    assert!(replacement.install_voice_retirement_observer(Arc::new(|| {})));
}

#[cfg(feature = "opus-game-audio")]
#[test]
fn real_game_codec_jitter_final_mix_keeps_stereo_and_retires_queued_source() {
    let config = AudioPipelineConfig {
        noise_suppression: NoiseSuppressionMode::Off,
        agc_enabled: false,
        dtx_enabled: false,
        ..Default::default()
    };
    let mut host = LoopbackAudioHarness::new(config).unwrap();
    assert!(host.channels.game_audio_available());
    host.controls.select_game_audio_peer(Some("game".into()));
    let (controller, source) = GameAudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
    let gate = GameAudioSourceGate::new();
    let stamp = gate.stamp().unwrap();
    let mut encoder = GameAudioOpusCodec::new(128).unwrap();
    let start = Instant::now();
    let mut heard = false;
    for n in 0..9 {
        let pcm = StereoAudioFrame {
            samples: std::array::from_fn(|i| {
                [
                    0.3 * (std::f32::consts::TAU * 400.0 * i as f32 / 48000.0).sin(),
                    0.0,
                ]
            }),
        };
        let packet = encoder.encode(&stamp.frame(pcm, n * 960).unwrap()).unwrap();
        assert!(host.channels.push_game_remote_from(
            "game",
            packet.frame().clone(),
            start + Duration::from_millis(n as u64 * 20),
            &source
        ));
        host.tick(start + Duration::from_millis(n as u64 * 20));
        let render = host.channels.try_render().unwrap();
        let left: f32 = render.samples.iter().map(|p| p[0] * p[0]).sum();
        let right: f32 = render.samples.iter().map(|p| p[1] * p[1]).sum();
        if left > 1.0 {
            assert!(left > right * 50.0);
            heard = true;
        }
    }
    assert!(heard);
    host.tick(start + Duration::from_millis(180));
    controller.revoke();
    assert!(host.channels.try_render().is_none());
    let (_, next) = GameAudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
    host.channels.remove_game_remote_from("game", &source);
    assert!(next.is_current());
}

#[test]
fn short_deafen_pulse_invalidates_final_queue_even_after_unmute() {
    let mut host = LoopbackAudioHarness::new(AudioPipelineConfig::default()).unwrap();
    host.tick(Instant::now());
    host.controls
        .set_audio_state(false, true, NoiseSuppressionMode::Off);
    host.controls
        .set_audio_state(false, false, NoiseSuppressionMode::Off);
    assert!(host.channels.try_render().is_none());
    host.tick(Instant::now());
    assert!(host.channels.try_render().is_some());
}
