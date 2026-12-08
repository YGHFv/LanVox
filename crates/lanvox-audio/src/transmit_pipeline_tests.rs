use super::*;

fn send_config() -> AudioPipelineConfig {
    AudioPipelineConfig {
        noise_suppression: NoiseSuppressionMode::Off,
        agc_enabled: false,
        dtx_enabled: false,
        ..Default::default()
    }
}
fn send_tone() -> AudioFrame {
    AudioFrame {
        samples: std::array::from_fn(|n| {
            (n as f32 * std::f32::consts::TAU * 400.0 / 48_000.0).sin() * 0.3
        }),
    }
}

#[test]
fn hold_stamps_survive_capture_encoded_and_already_taken_sender_boundaries() {
    let now = Instant::now();
    let (gate, mut writer) = AudioTransmitGate::new_closed(now);
    let controls = AudioControls::new(&send_config()).with_transmit_gate(gate);
    let mut processor = AudioProcessor::new(&send_config(), controls).unwrap();
    let channels = processor.channels();
    channels.push_capture(send_tone());
    processor.process_tick(now);
    assert_eq!(channels.controls().telemetry().encoded_frames, 0);
    let old = writer.begin_hold_at(Instant::now()).unwrap();
    channels.push_capture(send_tone());
    processor.process_tick(now);
    let taken = channels.try_encoded_authorized().unwrap();
    let decoded = CodecKind::ImaAdpcm
        .create()
        .unwrap()
        .decode(&taken.variants.legacy.payload)
        .unwrap();
    assert!(decoded.samples.iter().any(|sample| sample.abs() > 0.01));
    channels.push_capture(send_tone()); // old capture waiting in worker queue
    assert!(writer.end_hold(&old));
    let _new = writer.begin_hold_at(Instant::now()).unwrap();
    assert!(
        !channels.permits_encoded(&taken),
        "sender-held old frame cannot acquire a fresh hold"
    );
    processor.process_tick(now);
    assert!(
        channels.try_encoded_authorized().is_none(),
        "old captured PCM cannot be relabelled"
    );
    channels.push_capture(send_tone());
    processor.process_tick(now);
    let new = channels.try_encoded_authorized().unwrap();
    assert!(channels.permits_encoded(&new));
    assert!(new.variants.legacy.sequence > taken.variants.legacy.sequence);
    writer.close();
    assert!(!channels.permits_encoded(&new));
}

#[test]
fn global_send_gate_keeps_receive_playout_and_operation_revocation_independent() {
    let now = Instant::now();
    let (gate, mut writer) = AudioTransmitGate::new_closed(now);
    let operation = AudioOperationGate::new();
    assert!(operation.enable());
    let controls = AudioControls::new(&send_config())
        .with_transmit_gate(gate)
        .for_operation(operation.clone());
    let mut receiver = AudioProcessor::new(&send_config(), controls.clone()).unwrap();
    let channels = receiver.channels();
    let packet = EncodedAudioFrame {
        sequence: 0,
        timestamp: 0,
        codec: CodecKind::ImaAdpcm,
        payload: CodecKind::ImaAdpcm
            .create()
            .unwrap()
            .encode(&send_tone())
            .unwrap(),
    };
    assert!(channels.push_remote("remote", packet, now));
    receiver.process_tick(now + Duration::from_millis(80));
    assert!(channels
        .try_playback()
        .unwrap()
        .samples
        .iter()
        .any(|s| s.abs() > 0.01));
    assert!(channels.try_encoded().is_none());
    writer.begin_hold_at(Instant::now());
    channels.push_capture(send_tone());
    receiver.process_tick(now + Duration::from_millis(100));
    assert!(channels.try_encoded().is_some());
    operation.revoke();
    controls.set_audio_state(false, false, NoiseSuppressionMode::Off);
    writer.begin_hold_at(Instant::now());
    channels.push_capture(send_tone());
    receiver.process_tick(now + Duration::from_millis(120));
    assert!(channels.try_encoded().is_none());
    assert!(channels.try_playback().is_none());
}

#[test]
fn manual_mute_and_voice_retirement_invalidate_queued_pcm_even_after_unmute() {
    let config = send_config();
    let desired = AudioControls::new(&config);
    let controls = desired.for_voice_instance();
    let mut processor = AudioProcessor::new(&config, controls.clone()).unwrap();
    let channels = processor.channels();
    let now = Instant::now();
    channels.push_capture(send_tone());
    processor.process_tick(now);
    let old = channels.try_encoded_authorized().unwrap();
    channels.push_capture(send_tone());
    desired.set_audio_state(true, false, NoiseSuppressionMode::Off);
    desired.set_audio_state(false, false, NoiseSuppressionMode::Off);
    processor.process_tick(now);
    assert!(channels.try_encoded_authorized().is_none());
    assert!(!channels.permits_encoded(&old));
    channels.push_capture(send_tone());
    processor.process_tick(now);
    assert!(channels.try_encoded().is_some());
    controls.retire_transmit();
    desired.set_audio_state(false, false, NoiseSuppressionMode::Off);
    channels.push_capture(send_tone());
    processor.process_tick(now);
    assert!(channels.try_encoded().is_none());
    let next = desired.for_voice_instance();
    assert!(
        !next.permits_capture(&old.stamp),
        "a replacement runtime cannot accept the old runtime's envelope"
    );
    assert!(next.capture_stamp().is_some());
    assert!(controls.capture_stamp().is_none());
}

#[cfg(feature = "opus-voice")]
#[test]
fn new_hold_rebuilds_real_opus_prediction_fec_and_dsp_history() {
    let now = Instant::now();
    let (gate, mut writer) = AudioTransmitGate::new_closed(now);
    let config = send_config();
    let controls = AudioControls::new(&config).with_transmit_gate(gate);
    let mut processor = AudioProcessor::new(&config, controls).unwrap();
    let channels = processor.channels();
    let first = writer.begin_continuous().unwrap();
    let mut had_lbrr = false;
    for n in 0..60 {
        channels.push_capture(send_tone());
        processor.process_tick(now + Duration::from_millis(n * 20));
        let frame = channels.try_encoded_authorized().unwrap();
        had_lbrr |=
            crate::codec::opus_packet_has_lbrr(&frame.variants.opus.unwrap().payload).unwrap();
    }
    assert!(had_lbrr, "real previous hold acquired Opus LBRR history");
    writer.end_hold(&first);
    writer.begin_continuous().unwrap();
    // Encode the new hold's first frame. A separately fresh processor must
    // produce exactly the same payload, proving no old prediction/DSP/FEC PCM.
    channels.push_capture(send_tone());
    processor.process_tick(now + Duration::from_secs(2));
    let new = channels.try_encoded_authorized().unwrap();
    let mut fresh = AudioProcessor::new(&config, AudioControls::new(&config)).unwrap();
    fresh.channels.push_capture(send_tone());
    fresh.process_tick(now);
    let baseline = fresh.channels.try_encoded_authorized().unwrap();
    assert_eq!(
        new.variants.opus.as_ref().unwrap().payload,
        baseline.variants.opus.as_ref().unwrap().payload
    );
    assert!(!crate::codec::opus_packet_has_lbrr(&new.variants.opus.unwrap().payload).unwrap());
    assert_eq!(
        new.variants.legacy.sequence, 60,
        "authorization does not rewind wire clocks"
    );
}
