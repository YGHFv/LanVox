use super::*;

fn config() -> AudioPipelineConfig {
    AudioPipelineConfig {
        noise_suppression: NoiseSuppressionMode::Off,
        agc_enabled: false,
        dtx_enabled: false,
        ..Default::default()
    }
}

fn tone() -> AudioFrame {
    AudioFrame {
        samples: std::array::from_fn(|n| {
            (n as f32 * std::f32::consts::TAU * 440.0 / 48_000.0).sin() * 0.3
        }),
    }
}

fn packet(sequence: u16) -> EncodedAudioFrame {
    EncodedAudioFrame {
        sequence,
        timestamp: u32::from(sequence) * FRAME_SAMPLES as u32,
        codec: CodecKind::ImaAdpcm,
        payload: CodecKind::ImaAdpcm
            .create()
            .unwrap()
            .encode(&tone())
            .unwrap(),
    }
}

#[test]
fn encoded_variants_share_one_clock_one_queue_and_permanent_permission() {
    let desired = AudioControls::new(&config());
    let gate = AudioOperationGate::new();
    let mut processor =
        AudioProcessor::new(&config(), desired.for_operation(gate.clone())).unwrap();
    let channels = processor.channels();
    assert_eq!(channels.opus_available(), cfg!(feature = "opus-voice"));
    let start = Instant::now();
    channels.push_capture(tone());
    processor.process_tick(start);
    assert!(channels.try_encoded_variants().is_none());
    assert!(gate.enable());
    processor.sequence = u16::MAX;
    processor.timestamp = u32::MAX - (FRAME_SAMPLES as u32 - 1);
    channels.push_capture(tone());
    processor.process_tick(start + Duration::from_millis(20));
    let variants = channels.try_encoded_variants().unwrap();
    assert_eq!(variants.legacy.codec, CodecKind::ImaAdpcm);
    assert_eq!(variants.legacy.sequence, u16::MAX);
    if let Some(opus) = variants.opus {
        assert_eq!(opus.codec, CodecKind::Opus);
        assert_eq!(opus.sequence, variants.legacy.sequence);
        assert_eq!(opus.timestamp, variants.legacy.timestamp);
        opus.codec.validate_payload(&opus.payload).unwrap();
    } else {
        assert!(!channels.opus_available());
    }
    assert!(
        channels.try_encoded().is_none(),
        "legacy adapter consumes the same queue"
    );
    channels.push_capture(tone());
    processor.process_tick(start + Duration::from_millis(40));
    let legacy = channels.try_encoded().unwrap();
    assert_eq!((legacy.sequence, legacy.timestamp), (0, 0));
    assert!(channels.try_encoded_variants().is_none());
    assert_eq!(desired.telemetry().encoded_frames, 2);
    for n in 0..10 {
        channels.push_capture(tone());
        processor.process_tick(start + Duration::from_millis(60 + n * 20));
    }
    assert_eq!(channels.encoded.len(), QUEUE_FRAMES);
    assert_eq!(desired.telemetry().dropped_outgoing, 4);
    gate.revoke();
    desired.set_audio_state(false, false, NoiseSuppressionMode::Off);
    assert!(channels.try_encoded_variants().is_none());
    assert!(channels.encoded.is_empty());
    assert!(!gate.enable());
}

#[test]
fn retired_source_cannot_play_queued_mix_or_replace_remove_new_source() {
    let mut host = LoopbackAudioHarness::new(config()).unwrap();
    let old_finished = Arc::new(AtomicBool::new(false));
    let old = AudioReceiveSource::new(old_finished.clone());
    let next = AudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
    let start = Instant::now();
    assert!(host
        .channels
        .push_remote_from("peer", packet(0), start, &old));
    host.tick(start);
    host.tick(start + Duration::from_millis(40));
    assert!(host.processor.peers["peer"].last_played.is_some());
    assert!(!host.channels.playback.is_empty());
    old_finished.store(true, Ordering::Release);
    assert!(
        host.channels.try_playback().is_none(),
        "already decoded mixed blocks retain the source fence"
    );
    assert!(!host
        .channels
        .push_remote_from("peer", packet(1), start, &old));
    assert!(host.channels.push_remote_from(
        "peer",
        packet(100),
        start + Duration::from_millis(60),
        &next
    ));
    // Model a producer that passed its initial source check before retirement,
    // then queued only after the replacement. Worker must check again.
    assert!(host
        .channels
        .incoming
        .push(Incoming::Frame(RemoteFrame {
            peer_id: "peer".into(),
            frame: packet(2),
            arrival: start,
            source: Some(old.clone()),
        }))
        .is_ok());
    host.channels.remove_peer_from("peer", &old);
    host.channels.remove_peer("peer");
    assert!(host.channels.push_remote("peer", packet(3), start));
    host.tick(start + Duration::from_millis(60));
    let peer = &host.processor.peers["peer"];
    assert!(peer.source.as_ref().unwrap().same(&next));
    assert_eq!(
        peer.jitter.stats().received,
        1,
        "old and unscoped packets cannot enter the new jitter buffer"
    );
    assert!(
        peer.codecs.is_empty(),
        "new connection starts with no inherited decoder"
    );
    host.tick(start + Duration::from_millis(100));
    assert_eq!(
        host.processor.peers["peer"].last_played,
        Some(CodecKind::ImaAdpcm)
    );
    host.channels.remove_peer_from("peer", &next);
    assert!(host.channels.try_playback().is_none());
    host.tick(start + Duration::from_millis(120));
    assert!(host.processor.peers.is_empty());
    assert!(!host.controls.telemetry().peers.contains_key("peer"));
}

#[test]
fn live_source_is_not_replaced_and_unscoped_upgrade_clears_queued_audio() {
    let mut host = LoopbackAudioHarness::new(config()).unwrap();
    let start = Instant::now();
    assert!(host.channels.push_remote("peer", packet(0), start));
    host.tick(start);
    host.tick(start + Duration::from_millis(40));
    assert!(!host.channels.playback.is_empty());
    let owner = AudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
    let outsider = AudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
    assert!(host.channels.push_remote_from(
        "peer",
        packet(100),
        start + Duration::from_millis(60),
        &owner
    ));
    host.tick(start + Duration::from_millis(60));
    assert_eq!(
        host.channels.playback.len(),
        1,
        "scoped admission discards earlier unscoped mixed blocks"
    );
    assert!(host.channels.push_remote_from(
        "peer",
        packet(101),
        start + Duration::from_millis(80),
        &outsider
    ));
    host.channels.remove_peer_from("peer", &outsider);
    host.tick(start + Duration::from_millis(80));
    assert!(host.processor.peers["peer"]
        .source
        .as_ref()
        .unwrap()
        .same(&owner));
    assert_eq!(host.processor.peers["peer"].jitter.stats().received, 1);
}

#[cfg(feature = "opus-voice")]
#[test]
fn mixed_codec_playout_reuses_independent_decoders_and_plc_uses_last_played() {
    let mut host = LoopbackAudioHarness::new(config()).unwrap();
    let start = Instant::now();
    let mut opus = crate::OpusCodec::new(48).unwrap();
    for seq in 0..16_u16 {
        let mut frame = packet(seq);
        if seq % 2 == 1 {
            frame.codec = CodecKind::Opus;
            frame.payload = opus.encode(&tone()).unwrap();
        }
        let now = start + Duration::from_millis(u64::from(seq) * 20);
        assert!(host.channels.push_remote("peer", frame, now));
        host.tick(now);
    }
    let peer = &host.processor.peers["peer"];
    assert_eq!(peer.codecs.len(), 2);
    let opus_identity = (&**peer.codecs.get(&2).unwrap()) as *const dyn VoiceCodec as *const ();
    // Drain the final two reordered blocks before testing concealment.
    for n in 16..18 {
        host.tick(start + Duration::from_millis(n * 20));
    }
    assert_eq!(
        host.processor.peers["peer"].last_played,
        Some(CodecKind::Opus)
    );
    let before = host.processor.peers["peer"].jitter.stats().concealed;
    host.tick(start + Duration::from_millis(360));
    let peer = &host.processor.peers["peer"];
    assert!(peer.jitter.stats().concealed > before);
    assert_eq!(peer.last_played, Some(CodecKind::Opus));
    assert_eq!(
        (&**peer.codecs.get(&2).unwrap()) as *const dyn VoiceCodec as *const (),
        opus_identity
    );
    assert_eq!(host.controls.telemetry().peers["peer"].decode_errors, 0);
}

#[cfg(feature = "opus-voice")]
#[test]
fn real_worker_produces_opus_and_revocation_drains_both_encodings() {
    let config = config();
    let desired = AudioControls::new(&config);
    let gate = AudioOperationGate::new();
    let mut runtime = AudioRuntime::start(&config, desired.for_operation(gate.clone())).unwrap();
    let channels = runtime.channels();
    assert!(channels.opus_available());
    channels.push_capture(tone());
    assert!(channels.try_encoded_variants().is_none());
    assert!(gate.enable());
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        channels.push_capture(tone());
        if let Some(variants) = channels.try_encoded_variants() {
            let opus = variants
                .opus
                .expect("native initialized worker encodes Opus");
            assert_eq!(opus.sequence, variants.legacy.sequence);
            assert_eq!(opus.timestamp, variants.legacy.timestamp);
            opus.codec.validate_payload(&opus.payload).unwrap();
            break;
        }
        assert!(
            Instant::now() < deadline,
            "actual worker produces both variants"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    gate.revoke();
    desired.set_audio_state(false, false, NoiseSuppressionMode::Off);
    assert!(channels.try_encoded_variants().is_none());
    assert!(channels.try_encoded().is_none());
    runtime.stop();
    assert!(!desired.telemetry().running);
}

#[cfg(feature = "opus-voice")]
#[test]
fn invalid_opus_configuration_fails_actual_runtime_initialization() {
    for bitrate in [0, 15, 97, u32::MAX] {
        let config = AudioPipelineConfig {
            voice_bitrate_kbps: bitrate,
            ..config()
        };
        assert!(matches!(
            AudioRuntime::start(&config, AudioControls::new(&config)),
            Err(AudioError::InvalidFrame("Opus bitrate must be 16..96 kbps"))
        ));
    }
}
