use super::*;
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;
use std::thread;

static RUN: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Probe {
    waiting: bool,
    fail_bind: bool,
    checks: Mutex<Vec<([u8; 32], String)>>,
    bound: Mutex<Vec<[u8; 32]>>,
    connections: AtomicUsize,
    persisted: AtomicUsize,
    published: AtomicUsize,
    polls: AtomicUsize,
    queued: Option<(u64, Vec<u8>)>,
    previous: Mutex<Vec<(u64, Vec<u8>)>>,
    deliveries: AtomicUsize,
    drop_ack_once: AtomicBool,
    stopped: AtomicBool,
    acknowledgements: Mutex<Vec<u64>>,
}

impl Endpoint for Probe {
    fn check_code(&self, peer: [u8; 32], code: &str) -> io::Result<bool> {
        let mut checks = self.checks.lock().unwrap();
        checks.push((peer, code.to_owned()));
        if self.waiting && checks.len() == 2 {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(!self.waiting)
    }

    fn bind(&self, peer: [u8; 32]) -> io::Result<()> {
        if self.fail_bind {
            return Err(ErrorKind::PermissionDenied.into());
        }
        self.bound.lock().unwrap().push(peer);
        Ok(())
    }

    fn connected(&self) -> io::Result<()> {
        self.connections.fetch_add(1, SeqCst);
        Ok(())
    }

    fn activate(&self) -> io::Result<()> { Ok(()) }
    fn persist(&self) -> io::Result<()> {
        self.persisted.fetch_add(1, SeqCst);
        Ok(())
    }
    fn publish(&self) -> io::Result<()> {
        self.published.fetch_add(1, SeqCst);
        Ok(())
    }
    fn progress(&self, _: bool, _: bool) -> io::Result<()> { Ok(()) }

    fn next(&self) -> io::Result<Option<PendingSend>> {
        let count = self.polls.fetch_add(1, SeqCst);
        if count > 4 || !self.acknowledgements.lock().unwrap().is_empty() {
            // Terminate this synthetic stream once our queued item is acknowledged.
            return Err(ErrorKind::ConnectionAborted.into());
        }
        Ok(self.queued.as_ref().map(|(seq, body)| Envelope {
            seq: *seq,
            body: body.clone(),
        }.into()))
    }

    fn accept(&self, msg: Envelope) -> io::Result<ImportOutcome> {
        self.deliveries.fetch_add(1, SeqCst);
        let mut previous = self.previous.lock().unwrap();
        if !previous.iter().any(|(seq, _)| *seq == msg.seq) {
            previous.push((msg.seq, msg.body));
        }
        if self.drop_ack_once.swap(false, SeqCst) {
            // Simulate losing the socket after a successful commit. A storage
            // error now has its own authenticated reply and is not ACK loss.
            self.stopped.store(true, SeqCst);
        }
        Ok(ImportOutcome::Committed)
    }

    fn ack(&self, seq: u64) -> io::Result<()> {
        self.acknowledgements.lock().unwrap().push(seq);
        Ok(())
    }
}

impl Probe {
    fn assert_no_business(&self) {
        assert_eq!(self.persisted.load(SeqCst), 0);
        assert_eq!(self.published.load(SeqCst), 0);
        assert_eq!(self.connections.load(SeqCst), 0);
        assert_eq!(self.polls.load(SeqCst), 0);
        assert_eq!(self.deliveries.load(SeqCst), 0);
        assert!(self.acknowledgements.lock().unwrap().is_empty());
    }
}

fn sockets() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    (client, server)
}

fn exchange(
    a: &Probe,
    b: &Probe,
    pin_a: Option<[u8; 32]>,
    pin_b: Option<[u8; 32]>,
) -> (ErrorKind, ErrorKind) {
    let (client, server) = sockets();
    a.stopped.store(false, SeqCst);
    b.stopped.store(false, SeqCst);
    thread::scope(|s| {
        let first = s.spawn(|| run(client, true, &[1; 32], pin_a.as_ref(), &a.stopped, a));
        let second = run(server, false, &[2; 32], pin_b.as_ref(), &b.stopped, b);
        (first.join().unwrap().unwrap_err().kind(), second.unwrap_err().kind())
    })
}

#[test]
fn one_sided_confirmation_never_touches_the_queue() {
    let a = Probe::default();
    let b = Probe { waiting: true, ..Probe::default() };
    let (_, error) = exchange(&a, &b, None, None);
    for endpoint in [&a, &b] {
        endpoint.assert_no_business();
        assert!(endpoint.bound.lock().unwrap().is_empty());
    }
    assert_eq!(error, ErrorKind::PermissionDenied);
    assert_eq!(b.checks.lock().unwrap().len(), 2);
}

#[test]
fn neither_confirmed_and_one_sided_bind_failure_both_block_data() {
    let a = Probe { waiting: true, ..Probe::default() };
    let b = Probe { waiting: true, ..Probe::default() };
    exchange(&a, &b, None, None);
    for device in [&a, &b] {
        device.assert_no_business();
        assert!(device.bound.lock().unwrap().is_empty());
    }

    let a = Probe::default();
    let b = Probe { fail_bind: true, ..Probe::default() };
    let (_, error) = exchange(&a, &b, None, None);
    assert_eq!(error, ErrorKind::PermissionDenied);
    a.assert_no_business();
    b.assert_no_business();
    assert_eq!(a.bound.lock().unwrap().len(), 1);
    assert!(b.bound.lock().unwrap().is_empty());
}

#[test]
fn pairing_exchanges_both_queues_and_preserves_opaque_bytes() {
    let a = Probe { queued: Some((i64::MAX as u64, vec![0, 255, 4])), ..Probe::default() };
    let b = Probe { queued: Some((1, vec![7, 0])), ..Probe::default() };
    exchange(&a, &b, None, None);
    for (sender, receiver) in [(&a, &b), (&b, &a)] {
        assert_eq!(sender.connections.load(SeqCst), 1);
        let checks = sender.checks.lock().unwrap();
        assert_eq!(checks.len(), 1);
        assert_eq!(*sender.bound.lock().unwrap(), [checks[0].0]);
        assert_eq!(checks[0].1, receiver.checks.lock().unwrap()[0].1);
        let sent = sender.queued.as_ref().unwrap();
        assert_eq!(*sender.acknowledgements.lock().unwrap(), [sent.0]);
        assert_eq!(receiver.previous.lock().unwrap().as_slice(), std::slice::from_ref(sent));
    }
}

#[test]
fn lost_ack_is_retried_only_on_pinned_reconnection_and_committed_once() {
    let a = Probe { queued: Some((17, vec![8, 9])), ..Probe::default() };
    let b = Probe { drop_ack_once: AtomicBool::new(true), ..Probe::default() };
    exchange(&a, &b, None, None);
    assert!(a.acknowledgements.lock().unwrap().is_empty());
    assert_eq!(b.deliveries.load(SeqCst), 1);
    let pin_a = a.bound.lock().unwrap()[0];
    let pin_b = b.bound.lock().unwrap()[0];

    let (error, _) = exchange(&a, &b, Some([42; 32]), Some(pin_b));
    assert_eq!(error, ErrorKind::PermissionDenied);
    assert_eq!(a.polls.load(SeqCst), 1);
    assert_eq!(b.deliveries.load(SeqCst), 1);
    exchange(&a, &b, Some(pin_a), Some(pin_b));
    assert_eq!(*a.acknowledgements.lock().unwrap(), [17]);
    assert_eq!(b.deliveries.load(SeqCst), 2);
    assert_eq!(*b.previous.lock().unwrap(), [(17, vec![8, 9])]);
    for device in [&a, &b] {
        assert_eq!(device.connections.load(SeqCst), 2);
        assert_eq!(device.checks.lock().unwrap().len(), 1);
        assert_eq!(device.bound.lock().unwrap().len(), 1);
    }
}

// Drive the other side with authenticated but deliberately invalid records.
fn with_peer(
    endpoint: &Probe,
    initiator: bool,
    stopped: &AtomicBool,
    peer: impl FnOnce(Channel),
) -> ErrorKind {
    let (local, remote) = sockets();
    thread::scope(|s| {
        let worker = s.spawn(|| run(local, initiator, &[1; 32], None, stopped, endpoint));
        let channel = Channel::handshake(remote, !initiator, &[2; 32], None, &RUN).unwrap();
        peer(channel);
        worker.join().unwrap().unwrap_err().kind()
    })
}

fn approve(channel: &mut Channel) {
    for state in [CONFIRMED, BOUND, READY, COMMITTED, OPEN] {
        assert_eq!(channel.recv(&RUN).unwrap(), [state]);
        channel.send(&[state], &RUN).unwrap();
    }
}

#[test]
fn integration_lan_final_open_timeout_does_not_publish_or_persist_active() {
    let (local, remote) = sockets();
    let probe = Probe::default();
    thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let mut channel = Channel::handshake(local, true, &[1; 32], None, &RUN).unwrap();
            complete(&mut channel, &RUN, &probe, Instant::now() + Duration::from_millis(500))
        });
        let mut peer = Channel::handshake(remote, false, &[2; 32], None, &RUN).unwrap();
        for phase in [BOUND, READY, COMMITTED] {
            assert_eq!(peer.recv(&RUN).unwrap(), [phase]);
            peer.send(&[phase], &RUN).unwrap();
        }
        assert_eq!(peer.recv(&RUN).unwrap(), [OPEN]);
        probe.assert_no_business();
        assert_eq!(worker.join().unwrap().unwrap_err().kind(), ErrorKind::TimedOut);
        probe.assert_no_business();
        assert!(peer.recv(&RUN).is_err());
    });
}

#[test]
fn missing_commit_or_open_never_releases_data_and_pinned_retry_completes() {
    for lost in [COMMITTED, OPEN] {
        let a = Probe { queued: Some((9, vec![1])), ..Probe::default() };
        let b = Probe::default();
        let mut pin_b = None;
        with_peer(&a, true, &RUN, |mut peer| {
            pin_b = Some(peer.peer_key());
            for phase in [CONFIRMED, BOUND, READY, COMMITTED, OPEN] {
                assert_eq!(peer.recv(&RUN).unwrap(), [phase]);
                if phase == lost {
                    break;
                }
                peer.send(&[phase], &RUN).unwrap();
            }
        });
        a.assert_no_business();
        let pin_a = a.bound.lock().unwrap()[0];
        exchange(&a, &b, Some(pin_a), pin_b);
        assert_eq!(*a.acknowledgements.lock().unwrap(), [9]);
        assert_eq!(*b.previous.lock().unwrap(), [(9, vec![1])]);
        assert_eq!(a.bound.lock().unwrap().len(), 1);
        assert!(b.bound.lock().unwrap().is_empty());
    }
}

#[test]
fn rejection_must_match_head_and_cannot_serve_as_success() {
    for (kind, seq) in [(REJECTED, 10), (EMPTY_LIBRARY_OVERFLOW, 10), (EMPTY_LIBRARY_OVERFLOW, 9)] {
        // This test head is not a collection. Even a matching sequence must
        // not let it acquire a collection-specific failure report.
        let a = Probe { queued: Some((9, vec![1])), ..Probe::default() };
        let error = with_peer(&a, true, &RUN, |mut peer| {
            approve(&mut peer);
            assert_eq!(peer.recv(&RUN).unwrap()[0], DATA);
            peer.send(&header(kind, seq).unwrap(), &RUN).unwrap();
        });
        assert_eq!(error, ErrorKind::InvalidData);
        assert!(a.acknowledgements.lock().unwrap().is_empty());
    }
}

#[test]
fn data_or_out_of_order_control_during_pairing_is_never_approval() {
    for packet in [vec![BOUND], vec![DATA], vec![CONFIRMED, 0], vec![]] {
        let a = Probe::default();
        let error = with_peer(&a, true, &RUN, |mut peer| {
            assert_eq!(peer.recv(&RUN).unwrap(), [CONFIRMED]);
            peer.send(&packet, &RUN).unwrap();
        });
        assert_eq!(error, ErrorKind::InvalidData);
        assert!(a.bound.lock().unwrap().is_empty());
        a.assert_no_business();
    }
}

#[test]
fn incorrect_ack_retains_queue_head() {
    let a = Probe { queued: Some((15, vec![1])), ..Probe::default() };
    let error = with_peer(&a, true, &RUN, |mut peer| {
        approve(&mut peer);
        assert_eq!(peer.recv(&RUN).unwrap(), [DATA, 0, 0, 0, 0, 0, 0, 0, 15, 1]);
        peer.send(&header(ACK, 16).unwrap(), &RUN).unwrap();
    });
    assert_eq!(error, ErrorKind::InvalidData);
    assert!(a.acknowledgements.lock().unwrap().is_empty());
}

#[test]
fn malformed_data_and_invalid_sequences_never_reach_accept() {
    for packet in [
        vec![DATA, 7],
        vec![IDLE, 0],
        vec![ACK],
        vec![DATA, 0, 0, 0, 0, 0, 0, 0, 0],
        vec![DATA, 128, 0, 0, 0, 0, 0, 0, 0],
    ] {
        let a = Probe::default();
        let error = with_peer(&a, false, &RUN, |mut peer| {
            approve(&mut peer);
            peer.send(&packet, &RUN).unwrap();
            assert!(peer.recv(&RUN).is_err());
        });
        assert_eq!(error, ErrorKind::InvalidData);
        assert_eq!(a.deliveries.load(SeqCst), 0);
    }
}

#[test]
fn human_deadline_bounds_an_unresponsive_peer() {
    let (local, remote) = sockets();
    let a = Probe::default();
    thread::scope(|s| {
        let worker = s.spawn(|| {
            let mut channel = Channel::handshake(local, true, &[1; 32], None, &RUN).unwrap();
            let until = Instant::now() + Duration::from_millis(150);
            pair(&mut channel, &RUN, &a, until)
        });
        let mut peer = Channel::handshake(remote, false, &[2; 32], None, &RUN).unwrap();
        assert_eq!(peer.recv(&RUN).unwrap(), [CONFIRMED]);
        let now = Instant::now();
        assert_eq!(worker.join().unwrap().unwrap_err().kind(), ErrorKind::TimedOut);
        assert!(now.elapsed() < Duration::from_secs(2));
    });
    a.assert_no_business();
    assert!(a.bound.lock().unwrap().is_empty());
}

#[test]
fn cancellation_while_waiting_for_confirmation_or_idle_stops_promptly() {
    for paired in [false, true] {
        let a = Probe::default();
        let stopped = AtomicBool::new(false);
        let mut start = None;
        let error = with_peer(&a, true, &stopped, |mut peer| {
            if paired {
                approve(&mut peer);
                assert_eq!(peer.recv(&RUN).unwrap(), [IDLE]);
                peer.send(&[IDLE], &RUN).unwrap();
            } else {
                assert_eq!(peer.recv(&RUN).unwrap(), [CONFIRMED]);
                peer.send(&[WAITING], &RUN).unwrap();
            }
            start = Some(Instant::now());
            stopped.store(true, SeqCst);
            assert!(peer.recv(&RUN).is_err());
        });
        assert_eq!(error, ErrorKind::Interrupted);
        assert!(start.unwrap().elapsed() < Duration::from_millis(250));
        if !paired {
            a.assert_no_business();
            assert!(a.bound.lock().unwrap().is_empty());
        }
    }
}
