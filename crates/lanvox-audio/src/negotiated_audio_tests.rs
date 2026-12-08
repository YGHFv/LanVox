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

#[cfg(feature = "opus-voice")]
fn opus_packet(encoder: &mut crate::OpusCodec, sequence: u16, timestamp: u32) -> EncodedAudioFrame {
    EncodedAudioFrame {
        sequence,
        timestamp,
        codec: CodecKind::Opus,
        payload: encoder.encode(&tone()).unwrap(),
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
            fec_eligible: false,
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

#[cfg(feature = "opus-voice")]
#[test]
fn negotiated_opus_fec_recovers_one_missing_wrapped_frame_and_keeps_following_packet() {
    let mut host = LoopbackAudioHarness::new(config()).unwrap();
    let source = AudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
    let mut encoder = crate::OpusCodec::new_with_fec(48, true).unwrap();
    let first = opus_packet(&mut encoder, u16::MAX, u32::MAX - 959);
    let _lost = opus_packet(&mut encoder, 0, 0);
    let following = opus_packet(&mut encoder, 1, 960);
    assert!(CodecKind::Opus.validate_payload(&following.payload).is_ok());
    assert!(crate::codec::opus_packet_has_lbrr(&following.payload).unwrap());

    // Exercise the redundant audio itself, independently of the telemetry:
    // a decode_fec success without LBRR would only be libopus PLC.
    let mut decoder = crate::OpusCodec::new(48).unwrap();
    decoder.decode(&first.payload).unwrap();
    let recovered_audio = decoder.decode_fec(&following.payload).unwrap();
    assert!(crate::dsp::rms(&recovered_audio.samples) > 0.01);
    assert!(decoder.decode(&following.payload).is_ok());

    let start = Instant::now();
    assert!(host
        .channels
        .push_remote_from("peer", first, start, &source));
    host.tick(start);
    // Sequence 0 is deliberately absent. This authenticated per-packet API
    // represents a peer whose negotiated Hello advertised Opus FEC.
    assert!(host.channels.push_remote_fec_from(
        "peer",
        following,
        start + Duration::from_millis(40),
        &source,
    ));
    host.tick(start + Duration::from_millis(40));
    let before_recovery = host.controls.telemetry().peers["peer"].clone();
    assert_eq!(before_recovery.fec_recovered, 0);
    assert_eq!(before_recovery.jitter.concealed, 0);

    host.tick(start + Duration::from_millis(60));
    let recovered = host.controls.telemetry().peers["peer"].clone();
    assert_eq!(recovered.fec_recovered, 1);
    assert_eq!(recovered.jitter.lost, 1);
    assert_eq!(recovered.jitter.concealed, 0, "FEC is not PLC");
    assert_eq!(recovered.decode_errors, 0);

    host.tick(start + Duration::from_millis(80));
    let following_played = &host.processor.peers["peer"];
    assert_eq!(following_played.last_played, Some(CodecKind::Opus));
    assert_eq!(following_played.jitter.stats().received, 2);
    assert_eq!(following_played.fec_recovered, 1);
}

#[cfg(feature = "opus-voice")]
#[test]
fn actual_opus_fec_recovers_only_last_frame_of_a_burst() {
    let mut host = LoopbackAudioHarness::new(config()).unwrap();
    let source = AudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
    let mut encoder = crate::OpusCodec::new_with_fec(48, true).unwrap();
    let first = opus_packet(&mut encoder, 200, 192_000);
    let _lost_first = opus_packet(&mut encoder, 201, 192_960);
    let _lost_second = opus_packet(&mut encoder, 202, 193_920);
    let following = opus_packet(&mut encoder, 203, 194_880);
    assert!(crate::codec::opus_packet_has_lbrr(&following.payload).unwrap());
    let start = Instant::now();

    assert!(host
        .channels
        .push_remote_from("peer", first, start, &source));
    host.tick(start);
    assert!(host.channels.push_remote_fec_from(
        "peer",
        following,
        start + Duration::from_millis(60),
        &source,
    ));
    host.tick(start + Duration::from_millis(40));
    host.tick(start + Duration::from_millis(60));
    let first_loss = host.controls.telemetry().peers["peer"].clone();
    assert_eq!(first_loss.fec_recovered, 0);
    assert_eq!(first_loss.jitter.concealed, 1);

    host.tick(start + Duration::from_millis(80));
    let second_loss = host.controls.telemetry().peers["peer"].clone();
    assert_eq!(second_loss.fec_recovered, 1);
    assert_eq!(second_loss.jitter.lost, 2);
    assert_eq!(second_loss.jitter.concealed, 1);
    host.tick(start + Duration::from_millis(100));
    assert_eq!(host.processor.peers["peer"].jitter.stats().received, 2);
}

#[cfg(feature = "opus-voice")]
#[test]
fn actual_opus_fec_reordered_lookahead_rejects_duplicate_and_no_lookahead_uses_plc() {
    let start = Instant::now();
    let mut reordered = LoopbackAudioHarness::new(config()).unwrap();
    let source = AudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
    let mut encoder = crate::OpusCodec::new_with_fec(48, true).unwrap();
    let first = opus_packet(&mut encoder, 100, 96_000);
    let _lost = opus_packet(&mut encoder, 101, 96_960);
    let following = opus_packet(&mut encoder, 102, 97_920);
    assert!(crate::codec::opus_packet_has_lbrr(&following.payload).unwrap());
    let duplicate = following.clone();

    assert!(reordered.channels.push_remote_fec_from(
        "peer",
        following,
        start + Duration::from_millis(20),
        &source,
    ));
    assert!(reordered
        .channels
        .push_remote_from("peer", first, start, &source));
    assert!(reordered.channels.push_remote_fec_from(
        "peer",
        duplicate,
        start + Duration::from_millis(21),
        &source,
    ));
    reordered.tick(start + Duration::from_millis(40));
    reordered.tick(start + Duration::from_millis(60));
    assert_eq!(
        reordered.controls.telemetry().peers["peer"].fec_recovered,
        0
    );
    reordered.tick(start + Duration::from_millis(80));
    let recovered = reordered.controls.telemetry().peers["peer"].clone();
    assert_eq!(recovered.fec_recovered, 1);
    assert_eq!(recovered.jitter.duplicates, 1);
    assert_eq!(recovered.jitter.out_of_order, 1);
    reordered.tick(start + Duration::from_millis(100));
    assert_eq!(reordered.processor.peers["peer"].jitter.stats().received, 2);

    let mut no_lookahead = LoopbackAudioHarness::new(config()).unwrap();
    let source = AudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
    let mut encoder = crate::OpusCodec::new_with_fec(48, true).unwrap();
    let only_packet = opus_packet(&mut encoder, 300, 288_000);
    assert!(no_lookahead
        .channels
        .push_remote_fec_from("peer", only_packet, start, &source));
    no_lookahead.tick(start);
    no_lookahead.tick(start + Duration::from_millis(40));
    no_lookahead.tick(start + Duration::from_millis(60));
    let no_lookahead_telemetry = no_lookahead.controls.telemetry();
    let peer = &no_lookahead_telemetry.peers["peer"];
    assert_eq!(peer.fec_recovered, 0);
    assert_eq!(peer.jitter.concealed, 1);
}

#[cfg(feature = "opus-voice")]
#[test]
fn valid_opus_without_lbrr_uses_plc_without_counting_fec_or_consuming_lookahead() {
    let mut host = LoopbackAudioHarness::new(config()).unwrap();
    let source = AudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
    let mut encoder = crate::OpusCodec::new_with_fec(48, false).unwrap();
    let first = opus_packet(&mut encoder, 10, 9_600);
    let _lost = opus_packet(&mut encoder, 11, 10_560);
    let following = opus_packet(&mut encoder, 12, 11_520);
    assert!(!crate::codec::opus_packet_has_lbrr(&following.payload).unwrap());

    let mut decoder = crate::OpusCodec::new(48).unwrap();
    let mut plc_decoder = crate::OpusCodec::new(48).unwrap();
    decoder.decode(&first.payload).unwrap();
    plc_decoder.decode(&first.payload).unwrap();
    assert!(matches!(
        decoder.decode_fec(&following.payload),
        Err(AudioError::NoRedundancy)
    ));
    assert_eq!(
        decoder.plc(),
        plc_decoder.plc(),
        "rejecting absent LBRR must not advance or mutate decoder state"
    );
    assert_eq!(
        decoder.decode(&following.payload).unwrap(),
        plc_decoder.decode(&following.payload).unwrap()
    );

    let start = Instant::now();
    assert!(host
        .channels
        .push_remote_from("peer", first, start, &source));
    host.tick(start);
    // Even an authenticated FEC declaration does not imply that every actual
    // Opus packet carries redundancy; this valid following packet has none.
    assert!(host.channels.push_remote_fec_from(
        "peer",
        following,
        start + Duration::from_millis(40),
        &source,
    ));
    host.tick(start + Duration::from_millis(40));
    host.tick(start + Duration::from_millis(60));
    let peer = host.controls.telemetry().peers["peer"].clone();
    assert_eq!(peer.fec_recovered, 0);
    assert_eq!(peer.jitter.lost, 1);
    assert_eq!(peer.jitter.concealed, 1);
    assert_eq!(peer.decode_errors, 0, "absent LBRR is normal PLC fallback");
    host.tick(start + Duration::from_millis(80));
    assert_eq!(host.controls.telemetry().peers["peer"].decode_errors, 0);
    let peer = &host.processor.peers["peer"];
    assert_eq!(peer.fec_recovered, 0);
    assert_eq!(peer.jitter.stats().received, 2);
    assert_eq!(peer.last_played, Some(CodecKind::Opus));
}

#[cfg(feature = "opus-voice")]
#[test]
fn opus_lbrr_probe_rejects_invalid_packets_before_native_access() {
    for payload in [
        vec![],
        vec![0; crate::MAX_OPUS_PAYLOAD_BYTES + 1],
        vec![0xff],
    ] {
        assert!(crate::codec::opus_packet_has_lbrr(&payload).is_err());
    }
}

#[cfg(feature = "opus-voice")]
#[test]
fn remote_fec_requires_authenticated_capability_and_source_fence() {
    let mut host = LoopbackAudioHarness::new(config()).unwrap();
    let old_finished = Arc::new(AtomicBool::new(false));
    let old = AudioReceiveSource::new(old_finished.clone());
    let current = AudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
    let mut encoder = crate::OpusCodec::new_with_fec(48, true).unwrap();
    let mut old_first = opus_packet(&mut encoder, 10, 9_600);
    let old_following = opus_packet(&mut encoder, 12, 11_520);
    let current_first = opus_packet(&mut encoder, 100, 96_000);
    let current_following = opus_packet(&mut encoder, 102, 97_920);
    let start = Instant::now();

    assert!(host
        .channels
        .push_remote_fec_from("peer", old_first.clone(), start, &old,));
    assert!(host.channels.push_remote_fec_from(
        "peer",
        old_following,
        start + Duration::from_millis(20),
        &old,
    ));
    // FEC eligibility cannot be attached to a legacy/non-Opus payload.
    old_first.codec = CodecKind::ImaAdpcm;
    assert!(!host.channels.push_remote_fec_from(
        "peer",
        old_first,
        start + Duration::from_millis(20),
        &old,
    ));
    host.tick(start);

    host.channels.remove_peer_from("peer", &old);
    assert!(host.channels.push_remote_from(
        "peer",
        current_first,
        start + Duration::from_millis(40),
        &current
    ));
    // This packet is in the same replacement connection but was admitted by
    // the ordinary path, so it cannot serve as FEC lookahead.
    assert!(host.channels.push_remote_from(
        "peer",
        current_following,
        start + Duration::from_millis(40),
        &current,
    ));
    host.tick(start + Duration::from_millis(40));
    host.tick(start + Duration::from_millis(60));
    host.tick(start + Duration::from_millis(80));
    host.tick(start + Duration::from_millis(100));
    let telemetry = &host.controls.telemetry().peers["peer"];
    assert_eq!(telemetry.fec_recovered, 0);
    assert_eq!(
        telemetry.jitter.concealed, 1,
        "unnegotiated recovery uses PLC"
    );
    host.tick(start + Duration::from_millis(120));
    let peer = &host.processor.peers["peer"];
    assert!(peer.source.as_ref().unwrap().same(&current));
    assert_eq!(peer.jitter.stats().received, 2);
    assert_eq!(peer.fec_recovered, 0);
}
