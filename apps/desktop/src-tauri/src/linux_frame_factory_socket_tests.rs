//! Original FrameBinding/raw/socket tests, not native or Session receipts.
//! Include as private frame_factory::socket_tests; never runs a helper or portal.
use super::*;
use lanvox_video::{CapturePoll, FrameCapturer};
use std::num::NonZeroU64;

fn nz(value: u64) -> NonZeroU64 {
    NonZeroU64::new(value).unwrap()
}

struct Fixture {
    authority: CaptureAuthority,
    binding: FrameBinding,
    peer: OwnedFd,
    capturer: LinuxRawFrameCapturer,
    gate: CaptureGate,
}

fn fixture() -> Fixture {
    let (authority, source_binding) = CaptureAuthority::pair();
    let (capturer, ingress, gate) = prepare_linux_raw_capture_with_authority(
        LinuxRawCaptureOptions {
            max_native: CaptureSize {
                width: 32,
                height: 24,
            },
            max_fps: 30,
        },
        source_binding,
    )
    .unwrap();
    gate.install_observer(Arc::new(|_| {})).unwrap();
    ingress
        .format_ready(
            1,
            CaptureSize {
                width: 32,
                height: 24,
            },
            LinuxRawFormat::Bgrx,
        )
        .unwrap();
    let (parent_control, peer) = socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )
    .unwrap();
    Fixture {
        authority,
        binding: FrameBinding {
            ingress,
            identity: Arc::new(FrameIdentity { _private: () }),
            parent_control,
            generation: 1,
            source_node: 17,
            input_node: Some(18),
            phase: FramePhase::Ready,
            next_request: 0,
            submitted: 0,
            last_ordinal: 0,
            last_reserved: None,
            pending: None,
        },
        peer,
        capturer,
        gate,
    }
}

fn reserve(binding: &FrameBinding) -> FrameReservation {
    let mut candidate = binding.prepare_reservation().unwrap().unwrap();
    assert!(candidate.reserve_original_buffer());
    candidate
}

fn install(f: &mut Fixture) {
    let mut candidate = reserve(&f.binding);
    assert_eq!(
        f.binding.install_credit(&mut candidate).unwrap(),
        FrameProgress::CreditQueued(1)
    );
    assert!(candidate.ticket.is_none());
    assert_eq!(
        wire::try_control(&f.peer, nz(7), nz(11)).unwrap(),
        Some(Control::Credit {
            request: nz(1),
            generation: nz(1)
        })
    );
    drop(candidate);
    assert!(f.binding.ingress.reserve_buffer(1).is_none());
}

fn pixels() -> [u8; wire::PIXEL_BYTES] {
    let mut pixels = [0; wire::PIXEL_BYTES];
    for y in 0..24usize {
        for x in 0..32usize {
            let offset = (y * 32 + x) * 4;
            pixels[offset..offset + 4].copy_from_slice(&[
                (x as u8).wrapping_add(1),
                y as u8 ^ 1,
                (x + y + 3) as u8,
                255,
            ]);
        }
    }
    pixels
}

fn matching_packet() -> [u8; wire::FRAME_BYTES] {
    wire::encode_frame(nz(7), nz(11), nz(1), nz(1), 18, &pixels()).unwrap()
}

#[test]
fn actual_socket_backpressure_retains_original_ticket_after_failed_send() {
    let mut f = fixture();
    // Saturate the actual owned nonblocking sender without closing its peer.
    // A closed peer would fail the pre-send EOF check rather than the send.
    let filler = wire::encode_control(nz(7), nz(11), Control::ContextReady).unwrap();
    let mut saturated = false;
    for _ in 0..4096 {
        match crate::linux_fixed_control::send_record(&f.binding.parent_control, &filler) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                saturated = true;
                break;
            }
            Err(error) => panic!("unexpected saturation result: {error}"),
        }
    }
    assert!(saturated, "actual sender must reach bounded EAGAIN");
    let mut candidate = reserve(&f.binding);
    match f.binding.install_credit(&mut candidate) {
        Err(FrameError::Transport(error)) => assert_eq!(error.kind(), io::ErrorKind::WouldBlock),
        other => panic!("actual single send must hit EAGAIN: {other:?}"),
    }
    assert!(
        candidate.ticket.is_none(),
        "original ticket moved before send"
    );
    assert!(f.binding.pending.is_some());
    drop(candidate);
    assert!(f.binding.ingress.reserve_buffer(1).is_none());
    let ingress = f.binding.ingress.clone();
    drop(f.binding); // bare binding unit test only; NOT an actual custody wait
    assert!(f.authority.is_current());
    let released = ingress
        .reserve_buffer(1)
        .expect("same original slot released by ticket Drop");
    drop(released);
    assert!(matches!(
        f.capturer.poll_capture().unwrap(),
        CapturePoll::Pending
    ));
}

#[test]
fn complete_matching_packet_uses_original_ticket_and_capturer() {
    let mut f = fixture();
    install(&mut f);
    crate::linux_fixed_control::send_record(&f.peer, &matching_packet()).unwrap();
    assert_eq!(
        f.binding.submit_owned_frame().unwrap(),
        FrameProgress::FrameAccepted {
            request: 1,
            ordinal: 1
        }
    );
    assert!(f.binding.pending.is_none());
    let CapturePoll::Ready(sample) = f.capturer.poll_capture().unwrap() else {
        panic!("original capturer must expose actual submitted sample")
    };
    assert!(f.gate.is_current(sample.stamp.as_ref().unwrap()));
    assert_eq!((sample.frame.width, sample.frame.height), (32, 24));
    assert_eq!(sample.frame.rgba.len(), wire::PIXEL_BYTES);
    for (source, actual) in pixels()
        .chunks_exact(4)
        .zip(sample.frame.rgba.chunks_exact(4))
    {
        assert_eq!(actual, &[source[2], source[1], source[0], 255]);
    }
    assert!(matches!(
        f.capturer.poll_capture().unwrap(),
        CapturePoll::Pending
    ));
}

#[test]
fn rejected_wire_records_keep_original_pending_and_publish_no_capture() {
    // Exact phase-directed receive consumes malformed messages once. These are
    // adapter/socket tests, not independent evidence about the native writer.
    for bad in 0..8 {
        let mut f = fixture();
        install(&mut f);
        let mut packet = matching_packet();
        match bad {
            0 => packet[15] = 8,                       // different operation
            1 => packet[23] = 12,                      // different epoch
            2 => packet[39] = 2,                       // different request
            3 => packet[47] = 2,                       // different generation
            4 => packet[51] = 19,                      // different input node
            5 => packet[wire::CONTROL_BYTES + 4] ^= 1, // valid alpha, wrong complete pattern
            6 => packet[wire::CONTROL_BYTES + 3] = 0,  // noncanonical alpha
            7 => {}
            _ => unreachable!(),
        }
        if bad == 7 {
            let short = [1u8; wire::CONTROL_BYTES];
            crate::linux_fixed_control::send_record(&f.peer, &short).unwrap();
        } else {
            crate::linux_fixed_control::send_record(&f.peer, &packet).unwrap();
        }
        assert!(f.binding.submit_owned_frame().is_err(), "bad case {bad}");
        assert!(
            f.binding.pending.is_some(),
            "bad case {bad} consumed ticket"
        );
        assert!(f.binding.ingress.reserve_buffer(1).is_none());
        assert!(matches!(
            f.capturer.poll_capture().unwrap(),
            CapturePoll::Pending
        ));
        assert!(wire::try_frame(&f.binding.parent_control)
            .unwrap()
            .is_none());
    }
}

#[test]
fn original_authority_revocation_rejects_even_complete_matching_response() {
    let mut f = fixture();
    install(&mut f);
    crate::linux_fixed_control::send_record(&f.peer, &matching_packet()).unwrap();
    f.authority.invalidate();
    assert!(f.gate.terminal_reason().is_some());
    assert!(matches!(
        f.binding.submit_owned_frame(),
        Err(FrameError::SubmissionRejected)
    ));
    // Complete matching response legitimately consumes the original ticket in
    // original submit_rows. This differs from pre-match transport ambiguity.
    assert!(f.binding.pending.is_none());
    assert_eq!(f.binding.submitted, 0);
    assert!(f.capturer.poll_capture().is_err());
}
