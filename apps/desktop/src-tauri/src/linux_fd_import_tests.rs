use super::*;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

fn identity() -> ImportIdentity {
    ImportIdentity::new(NonZeroU64::new(7).unwrap(), NonZeroU64::new(11).unwrap())
}

fn capability() -> (OwnedFd, UnixStream) {
    let (transfer, peer) = UnixStream::pair().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    (transfer.into(), peer)
}

fn eof(mut peer: UnixStream) {
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
}

// Only tests see private channel fields; production exports no raw socket view.
fn inject(sender: ImportSender, record: &[u8], descriptors: &[OwnedFd]) {
    let borrowed: Vec<_> = descriptors.iter().map(AsFd::as_fd).collect();
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(32))];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    if !borrowed.is_empty() {
        assert!(ancillary.push(SendAncillaryMessage::ScmRights(&borrowed)));
    }
    assert_eq!(
        sendmsg(
            &sender.channel,
            &[IoSlice::new(record)],
            &mut ancillary,
            SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
        )
        .unwrap(),
        record.len()
    );
}

#[test]
fn actual_import_owns_usable_cloexec_socket() {
    let (sender, receiver) = import_pair().unwrap();
    let (transfer, mut peer) = capability();
    sender.send(identity(), transfer).unwrap();
    let imported = receiver.receive(identity()).unwrap();
    let (received_identity, owned) = imported.into_parts();
    assert_eq!(received_identity, identity());
    assert!(fcntl_getfd(&owned).unwrap().contains(FdFlags::CLOEXEC));
    let mut received = UnixStream::from(owned);
    received
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    received.write_all(b"CAP").unwrap();
    let mut token = [0; 3];
    peer.read_exact(&mut token).unwrap();
    assert_eq!(&token, b"CAP");
    peer.write_all(b"ACK").unwrap();
    received.read_exact(&mut token).unwrap();
    assert_eq!(&token, b"ACK");
    drop(received);
    eof(peer);
}

#[test]
fn rejected_identity_closes_received_capability() {
    for expected in [
        ImportIdentity::new(NonZeroU64::new(8).unwrap(), identity().epoch),
        ImportIdentity::new(identity().operation, NonZeroU64::new(12).unwrap()),
    ] {
        let (sender, receiver) = import_pair().unwrap();
        let (transfer, peer) = capability();
        sender.send(identity(), transfer).unwrap();
        assert!(matches!(
            receiver.receive(expected),
            Err(ImportError::InvalidRecord)
        ));
        eof(peer);
    }
}

#[test]
fn malformed_record_closes_received_capability() {
    for index in [0, 4, 6, 24, 31] {
        let (sender, receiver) = import_pair().unwrap();
        let (transfer, peer) = capability();
        let mut record = identity().record();
        record[index] ^= 1;
        inject(sender, &record, &[transfer]);
        assert!(matches!(
            receiver.receive(identity()),
            Err(ImportError::InvalidRecord)
        ));
        eof(peer);
    }
    let (sender, receiver) = import_pair().unwrap();
    let (transfer, peer) = capability();
    inject(sender, &identity().record()[..31], &[transfer]);
    assert!(matches!(
        receiver.receive(identity()),
        Err(ImportError::InvalidRecord)
    ));
    eof(peer);
}

#[test]
fn exact_descriptor_count_and_truncated_rights_release_all_peers() {
    for count in [0, 2, 32] {
        let (sender, receiver) = import_pair().unwrap();
        let (descriptors, peers): (Vec<_>, Vec<_>) = (0..count).map(|_| capability()).unzip();
        inject(sender, &identity().record(), &descriptors);
        drop(descriptors);
        let result = receiver.receive(identity());
        if count == 32 {
            assert!(matches!(result, Err(ImportError::Truncated)));
        } else {
            assert!(matches!(result, Err(ImportError::InvalidDescriptors)));
        }
        for peer in peers {
            eof(peer);
        }
    }
}

#[test]
fn exposed_credentials_rejected_after_draining_received_capability() {
    let (sender, receiver) = import_pair().unwrap();
    // A test-only mutation of the private endpoint. Production has no socket
    // option entrypoint. Linux adds actual SCM_CREDENTIALS to this record.
    rustix::net::sockopt::set_socket_passcred(&receiver.channel, true).unwrap();
    assert!(rustix::net::sockopt::socket_passcred(&receiver.channel).unwrap());
    let (transfer, peer) = capability();
    sender.send(identity(), transfer).unwrap();
    assert!(matches!(
        receiver.receive(identity()),
        Err(ImportError::UnexpectedAncillary)
    ));
    // Neither CTRUNC nor an early metadata rejection counts as this branch.
    // The sender has released its original; the received right must be closed.
    eof(peer);
}

#[test]
fn peer_eof_without_record_is_distinct_from_zero_rights_record() {
    let (sender, receiver) = import_pair().unwrap();
    drop(sender);
    assert!(matches!(
        receiver.receive(identity()),
        Err(ImportError::InvalidRecord)
    ));

    let (sender, receiver) = import_pair().unwrap();
    inject(sender, &identity().record(), &[]);
    assert!(matches!(
        receiver.receive(identity()),
        Err(ImportError::InvalidDescriptors)
    ));
}

#[test]
fn payload_truncation_still_closes_delivered_fd() {
    let (sender, receiver) = import_pair().unwrap();
    let (transfer, peer) = capability();
    let mut record = [0; 64];
    record[..RECORD_LEN].copy_from_slice(&identity().record());
    inject(sender, &record, &[transfer]);
    assert!(matches!(
        receiver.receive(identity()),
        Err(ImportError::Truncated)
    ));
    eof(peer);
}

#[test]
fn dropping_unread_receiver_releases_kernel_queued_capability() {
    let (sender, receiver) = import_pair().unwrap();
    let (transfer, peer) = capability();
    sender.send(identity(), transfer).unwrap();
    drop(receiver);
    eof(peer);
}

#[test]
fn failed_single_attempt_consumes_both_local_capabilities() {
    let (sender, receiver) = import_pair().unwrap();
    drop(receiver);
    let (transfer, peer) = capability();
    assert!(matches!(
        sender.send(identity(), transfer),
        Err(ImportError::System(_))
    ));
    eof(peer);

    let (sender, receiver) = import_pair().unwrap();
    assert!(matches!(
        receiver.receive(identity()),
        Err(ImportError::System(Errno::AGAIN))
    ));
    let (transfer, peer) = capability();
    assert!(matches!(
        sender.send(identity(), transfer),
        Err(ImportError::System(_))
    ));
    eof(peer);
}

#[test]
fn full_seqpacket_queue_is_terminal_send_failure_without_retry() {
    let (sender, receiver) = import_pair().unwrap();
    let bytes = identity().record();
    let mut no_space = [];
    let mut ancillary = SendAncillaryBuffer::new(&mut no_space);
    let mut full = false;
    // Finite fixture bound; no consumer runs between filling and actual send.
    for _ in 0..4096 {
        match sendmsg(
            &sender.channel,
            &[IoSlice::new(&bytes)],
            &mut ancillary,
            SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
        ) {
            Ok(count) => assert_eq!(count, RECORD_LEN),
            Err(Errno::AGAIN) => {
                full = true;
                break;
            }
            Err(error) => panic!("unexpected fixture send failure: {error}"),
        }
    }
    assert!(full, "fixture did not reach actual EAGAIN within its bound");
    let (transfer, peer) = capability();
    assert!(matches!(
        sender.send(identity(), transfer),
        Err(ImportError::System(Errno::AGAIN))
    ));
    // Receiver remains open: EOF must come from local resource release, not
    // destruction of a falsely assumed queued rights record.
    eof(peer);
    drop(receiver);
}
