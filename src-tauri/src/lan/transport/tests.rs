use super::*;
use std::net::TcpListener;
use std::thread;

static RUN: AtomicBool = AtomicBool::new(false);

fn sockets() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let left = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (right, _) = listener.accept().unwrap();
    (left, right)
}

fn connect(
    left_pin: Option<&[u8; 32]>,
    right_pin: Option<&[u8; 32]>,
) -> (io::Result<Channel>, io::Result<Channel>) {
    let (left, right) = sockets();
    thread::scope(|s| {
        let client = s.spawn(|| Channel::handshake(left, true, &[1; 32], left_pin, &RUN));
        let server = Channel::handshake(right, false, &[2; 32], right_pin, &RUN);
        (client.join().unwrap(), server)
    })
}

#[test]
fn wrong_pin_stops_both_peers() {
    let (left, right) = connect(Some(&[42; 32]), Some(&[43; 32]));
    assert_eq!(left.err().map(|e| e.kind()), Some(ErrorKind::PermissionDenied));
    assert!(right.is_err());
}

fn paired() -> (Channel, Channel) {
    let (left, right) = connect(None, None);
    (left.unwrap(), right.unwrap())
}

#[test]
fn both_roles_agree_on_fresh_code_and_reconnect_only_to_pinned_identities() {
    let (left, right) = paired();
    assert_ne!(left.peer_key(), right.peer_key());
    let code = left.verification_code();
    assert_eq!(code, right.verification_code());
    assert_eq!(code.split('-').count(), 8);
    assert!(code.split('-').all(|group| group.len() == 4
        && group.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())));
    let (again, _) = paired();
    assert_ne!(again.verification_code(), code);

    let (client, server) = connect(Some(&left.peer_key()), Some(&right.peer_key()));
    let (mut client, mut server) = (client.unwrap(), server.unwrap());
    assert_eq!(client.peer_key(), left.peer_key());
    assert_eq!(server.peer_key(), right.peer_key());
    server.send(b"response", &RUN).unwrap();
    assert_eq!(client.recv(&RUN).unwrap(), b"response");

    let (client, server) = connect(Some(&left.peer_key()), Some(&[42; 32]));
    assert_eq!(server.err().map(|e| e.kind()), Some(ErrorKind::PermissionDenied));
    assert!(client.is_err());
}

#[test]
fn pair_and_reconnect_are_incompatible_even_with_a_valid_pin() {
    let (left, right) = paired();
    for pins in [(Some(left.peer_key()), None), (None, Some(right.peer_key()))] {
        let (a, b) = connect(pins.0.as_ref(), pins.1.as_ref());
        assert_eq!(a.err().map(|e| e.kind()), Some(ErrorKind::InvalidData));
        assert!(b.is_err());
    }
}

#[test]
fn low_order_ephemeral_keys_are_rejected_before_reply() {
    let mut one = [0; 32];
    one[0] = 1;
    for public in [[0; 32], one] {
        let (mut left, right) = sockets();
        left.write_all(&public).unwrap();
        let result = Channel::handshake(right, false, &generate_private_key().unwrap(), None, &RUN);
        assert_eq!(result.err().map(|e| e.kind()), Some(ErrorKind::InvalidData));
        assert!(!matches!(left.read(&mut [0; 1]), Ok(1)));
    }
}

#[test]
fn preserves_empty_and_multiframe_message_boundaries() {
    let (mut left, mut right) = paired();
    thread::scope(|s| {
        let sizes = [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK];
        let sender = s.spawn(move || {
            for size in sizes {
                left.send(&vec![size as u8; size], &RUN).unwrap();
            }
        });
        for size in sizes {
            let data = right.recv(&RUN).unwrap();
            assert_eq!(data.len(), size);
            assert!(data.iter().all(|&byte| byte == size as u8));
        }
        sender.join().unwrap();
    });
}

#[test]
fn generated_keys_support_a_full_size_transfer() {
    let (left, right) = sockets();
    let a = generate_private_key().unwrap();
    let b = generate_private_key().unwrap();
    assert!(a != b);
    thread::scope(|s| {
        let sender = s.spawn(|| {
            let mut channel = Channel::handshake(left, true, &a, None, &RUN).unwrap();
            channel.send(&vec![0x5a; MAX_MESSAGE_BYTES], &RUN).unwrap();
        });
        let mut channel = Channel::handshake(right, false, &b, None, &RUN).unwrap();
        let data = channel.recv(&RUN).unwrap();
        sender.join().unwrap();
        assert_eq!(data.len(), MAX_MESSAGE_BYTES);
        assert!(data.iter().all(|&byte| byte == 0x5a));
    });
}

#[test]
fn enforces_size_limit_in_both_directions() {
    let (mut left, mut right) = paired();
    let oversize = (MAX_MESSAGE_BYTES + 1) as u32;
    let mut header = [0; 4 + TAG];
    left.session.as_mut().unwrap().write_message(&oversize.to_be_bytes(), &mut header).unwrap();
    Deadline::new(&RUN, HANDSHAKE_TIMEOUT).write(&left.socket, &header).unwrap();
    assert_eq!(right.recv(&RUN).unwrap_err().kind(), ErrorKind::InvalidData);
    let unsent = left.send(&vec![0; oversize as usize], &RUN).unwrap_err();
    assert_eq!(unsent.kind(), ErrorKind::InvalidInput);
}

// Intercept actual wire bytes from the receiver's socket before decryption.
fn capture(left: &mut Channel, right: &Channel) -> Vec<u8> {
    let data = b"synthetic test payload";
    left.send(data, &RUN).unwrap();
    let mut wire = vec![0; 4 + TAG + data.len() + TAG];
    Deadline::new(&RUN, HANDSHAKE_TIMEOUT).read(&right.socket, &mut wire).unwrap();
    assert!(!wire.windows(data.len()).any(|bytes| bytes == data));
    wire
}

#[test]
fn fragmented_ciphertext_works_once_and_replay_closes_channel() {
    let (mut left, mut right) = paired();
    let wire = capture(&mut left, &right);
    let deadline = Deadline::new(&RUN, HANDSHAKE_TIMEOUT);
    for part in wire.chunks(3) {
        deadline.write(&left.socket, part).unwrap();
    }
    assert_eq!(right.recv(&RUN).unwrap(), b"synthetic test payload");
    deadline.write(&left.socket, &wire).unwrap();
    assert_eq!(right.recv(&RUN).unwrap_err().kind(), ErrorKind::InvalidData);
    assert_eq!(right.recv(&RUN).unwrap_err().kind(), ErrorKind::NotConnected);
    assert_eq!(right.send(b"x", &RUN).unwrap_err().kind(), ErrorKind::NotConnected);

    let (new_left, mut new_right) = paired();
    deadline.write(&new_left.socket, &wire).unwrap();
    assert_eq!(new_right.recv(&RUN).unwrap_err().kind(), ErrorKind::InvalidData);
}

#[test]
fn forged_header_payload_and_tag_fail_without_delivering_data() {
    for offset in [0, 4 + TAG, 4 + TAG + b"synthetic test payload".len()] {
        let (mut left, mut right) = paired();
        let mut wire = capture(&mut left, &right);
        wire[offset] ^= 1;
        Deadline::new(&RUN, HANDSHAKE_TIMEOUT).write(&left.socket, &wire).unwrap();
        assert_eq!(right.recv(&RUN).unwrap_err().kind(), ErrorKind::InvalidData);
    }
}

#[test]
fn truncated_record_cannot_yield_a_partial_message() {
    let (mut left, mut right) = paired();
    let wire = capture(&mut left, &right);
    Deadline::new(&RUN, HANDSHAKE_TIMEOUT).write(&left.socket, &wire[..wire.len() - 1]).unwrap();
    left.socket.shutdown(Shutdown::Write).unwrap();
    assert_eq!(right.recv(&RUN).unwrap_err().kind(), ErrorKind::UnexpectedEof);
}

#[test]
fn cancellation_interrupts_waiting_for_handshake_and_message() {
    let (mut left, right) = sockets();
    let stopped = AtomicBool::new(false);
    thread::scope(|s| {
        let pending = s.spawn(|| Channel::handshake(right, true, &[1; 32], None, &stopped));
        left.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).unwrap();
        left.read_exact(&mut [0; 32]).unwrap();
        let now = Instant::now();
        stopped.store(true, Ordering::Release);
        assert_eq!(pending.join().unwrap().err().map(|e| e.kind()), Some(ErrorKind::Interrupted));
        assert!(now.elapsed() < Duration::from_millis(250));
    });

    let (_left, mut right) = paired();
    assert_eq!(right.recv(&stopped).unwrap_err().kind(), ErrorKind::Interrupted);
    assert_eq!(right.recv(&RUN).unwrap_err().kind(), ErrorKind::NotConnected);
}

#[test]
fn cancellation_during_large_send_closes_partial_message() {
    let (mut left, mut right) = paired();
    let stopped = AtomicBool::new(false);
    thread::scope(|s| {
        let pending = s.spawn(|| left.send(&vec![0; MAX_MESSAGE_BYTES], &stopped));
        let mut header = [0; 4 + TAG];
        Deadline::new(&RUN, HANDSHAKE_TIMEOUT).read(&right.socket, &mut header).unwrap();
        let now = Instant::now();
        stopped.store(true, Ordering::Release);
        assert_eq!(pending.join().unwrap().unwrap_err().kind(), ErrorKind::Interrupted);
        assert!(now.elapsed() < Duration::from_millis(250));
    });
    assert_eq!(left.send(b"retry", &RUN).unwrap_err().kind(), ErrorKind::NotConnected);
    assert!(right.recv(&RUN).is_err());
}

#[test]
fn one_deadline_bounds_partial_reads_and_further_work() {
    let (mut left, right) = sockets();
    right.set_nonblocking(true).unwrap();
    left.write_all(&[1]).unwrap();
    let deadline = Deadline::new(&RUN, Duration::from_millis(80));
    let mut bytes = [0; 2];
    assert_eq!(deadline.read(&right, &mut bytes).unwrap_err().kind(), ErrorKind::TimedOut);
    assert_eq!(bytes, [1, 0]);
    assert_eq!(deadline.write(&right, &[0]).unwrap_err().kind(), ErrorKind::TimedOut);
}
