use super::*;
use rustix::net::{sendmsg, SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
use std::io::{IoSlice, Read};
use std::mem::MaybeUninit;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;

fn scratch() -> DataBuffer {
    DataBuffer::new().unwrap()
}

#[test]
fn factory_has_four_distinct_connected_nonblocking_cloexec_seqpacket_endpoints() {
    let (parent, helper) = factory().unwrap();
    let endpoints = [&parent.control, &parent.data, &helper.control, &helper.data];
    let mut ids = std::collections::HashSet::new();
    for channel in endpoints {
        validate(channel).unwrap();
        assert!(ids.insert(channel.0.as_raw_fd()));
    }
    assert!(parent.receive_control().unwrap().is_none());
    assert!(helper.receive_control().unwrap().is_none());
    assert!(parent.receive_data(&mut scratch()).unwrap().is_none());
}

#[test]
fn control_is_bidirectional_and_data_never_appears_on_control_channel() {
    let (parent, helper) = factory().unwrap();
    let first = [13; 64];
    let second = [29; 64];
    parent.send_control(&first).unwrap();
    helper.send_control(&second).unwrap();
    helper.send_data(&[71; 64], &[19; 8]).unwrap();
    assert_eq!(helper.receive_control().unwrap(), Some(first));
    assert_eq!(parent.receive_control().unwrap(), Some(second));
    assert!(parent.receive_control().unwrap().is_none());
    let mut buffer = scratch();
    let record = parent.receive_data(&mut buffer).unwrap().unwrap();
    assert_eq!(record.len(), 72);
    assert_eq!(&record[..64], &[71; 64]);
    assert_eq!(&record[64..], &[19; 8]);
}

#[test]
fn variable_data_preserves_exact_packet_boundaries_and_reuses_bounded_scratch() {
    let (parent, helper) = factory().unwrap();
    let mut buffer = scratch();
    let allocation = buffer.bytes.as_ptr();
    for size in [1, 63, 64, 65, 4097, MAX_RECORD_BYTES] {
        let bytes: Vec<_> = (0..size).map(|n| (n % 251) as u8).collect();
        send(&helper.data, &bytes, &[]).unwrap();
        assert_eq!(parent.receive_data(&mut buffer).unwrap().unwrap(), bytes);
        assert!(parent.receive_data(&mut buffer).unwrap().is_none());
        assert_eq!(buffer.bytes.as_ptr(), allocation);
    }
}

#[test]
fn control_short_oversize_and_data_truncation_are_terminal() {
    for size in [1, 63, 65, 1024] {
        let (parent, helper) = factory().unwrap();
        send(&helper.control, &vec![7; size], &[]).unwrap();
        assert_eq!(
            parent.receive_control().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    let (parent, helper) = factory().unwrap();
    send(&helper.data, &vec![3; MAX_RECORD_BYTES + 1], &[]).unwrap();
    assert_eq!(
        parent.receive_data(&mut scratch()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn empty_packet_and_real_peer_eof_are_both_terminal() {
    let (parent, helper) = factory().unwrap();
    send(&helper.data, &[], &[]).unwrap();
    assert_eq!(
        parent.receive_data(&mut scratch()).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    drop(helper);
    assert_eq!(
        parent.receive_control().unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    assert_eq!(
        parent.receive_data(&mut scratch()).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
}

fn rights_are_closed(count: usize, credentials: bool, control_channel: bool) {
    let (parent, helper) = factory().unwrap();
    let receiver = if control_channel {
        &parent.control
    } else {
        &parent.data
    };
    let sender = if control_channel {
        &helper.control
    } else {
        &helper.data
    };
    if credentials {
        rustix::net::sockopt::set_socket_passcred(&receiver.0, true).unwrap();
    }
    let (resource, mut peer) = UnixStream::pair().unwrap();
    peer.set_nonblocking(true).unwrap();
    let descriptors: Vec<_> = (0..count).map(|_| resource.as_fd()).collect();
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(253))];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    assert!(ancillary.push(SendAncillaryMessage::ScmRights(&descriptors)));
    assert_eq!(
        sendmsg(
            &sender.0,
            &[IoSlice::new(&[41; 64])],
            &mut ancillary,
            SendFlags::DONTWAIT | SendFlags::NOSIGNAL
        )
        .unwrap(),
        64
    );
    drop(resource);
    assert_eq!(
        peer.read(&mut [0; 1]).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    let error = if control_channel {
        parent.receive_control().unwrap_err()
    } else {
        parent.receive_data(&mut scratch()).unwrap_err()
    };
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    // Receiver still alive: actual EOF proves delivered refs were not retained;
    // Linux drops truncated rights. Endpoint Drop cannot disguise a leak.
    assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0);
}

#[test]
fn delivered_and_ctruncated_rights_are_drained_before_any_record_acceptance() {
    for control in [true, false] {
        for count in [1, 8, 253] {
            rights_are_closed(count, false, control);
        }
    }
}

#[test]
fn credentials_alone_and_credentials_plus_rights_are_rejected() {
    rights_are_closed(8, true, false);
    let (parent, helper) = factory().unwrap();
    rustix::net::sockopt::set_socket_passcred(&parent.data.0, true).unwrap();
    send(&helper.data, &[7; 64], &[]).unwrap();
    assert_eq!(
        parent.receive_data(&mut scratch()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn noframe_empty_observation_is_not_a_future_barrier_and_rejects_queued_old_data() {
    let (parent, helper) = factory().unwrap();
    let mut buffer = scratch();
    assert!(parent.data_empty_now(&mut buffer).unwrap());
    helper.send_data(&[37; 64], &[11; 4]).unwrap();
    assert_eq!(
        parent.data_empty_now(&mut buffer).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    // The empty-check consumed that packet. Caller must latch terminal rather
    // than treating subsequent EAGAIN as a rescue or reusing a retired request.
    assert!(parent.receive_data(&mut buffer).unwrap().is_none());
    drop(helper);
    assert_eq!(
        parent.data_empty_now(&mut buffer).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
}

#[test]
fn eagain_preserves_original_borrow_and_packet_can_be_sent_after_caller_drains() {
    let (parent, helper) = factory().unwrap();
    let mut buffer = scratch();
    let header = [97; 64];
    let payload = [101; 32768];
    let mut queued = 0;
    // Bounded pressure generation only; production send performs no retry loop.
    for _ in 0..128 {
        match helper.send_data(&header, &payload) {
            Ok(()) => queued += 1,
            Err(error) => {
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                break;
            }
        }
    }
    assert!(
        queued > 0 && queued < 128,
        "actual bounded socket backpressure required"
    );
    for _ in 0..queued {
        assert_eq!(
            parent.receive_data(&mut buffer).unwrap().unwrap().len(),
            32832
        );
    }
    helper.send_data(&header, &payload).unwrap();
    let record = parent.receive_data(&mut buffer).unwrap().unwrap();
    assert_eq!(&record[..64], &header);
    assert_eq!(&record[64..], &payload);
}

#[test]
fn data_sender_rejects_invalid_borrow_lengths_without_emitting_a_record() {
    let (parent, helper) = factory().unwrap();
    for payload in [&[][..], &vec![1; MAX_RECORD_BYTES][..]] {
        assert_eq!(
            helper.send_data(&[0; 64], payload).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(parent.receive_data(&mut scratch()).unwrap().is_none());
    }
    let payload = vec![251; MAX_RECORD_BYTES - HEADER_BYTES];
    helper.send_data(&[23; 64], &payload).unwrap();
    assert_eq!(
        parent.receive_data(&mut scratch()).unwrap().unwrap().len(),
        MAX_RECORD_BYTES
    );
}

#[test]
fn into_stdio_consumes_exact_factory_child_endpoints_without_duplicate_owners() {
    let (parent, helper) = factory().unwrap();
    let (control, data) = helper.into_stdio();
    drop(control);
    drop(data);
    assert_eq!(
        parent.receive_control().unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    assert_eq!(
        parent.receive_data(&mut scratch()).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
}
