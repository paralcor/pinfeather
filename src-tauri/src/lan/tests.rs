use super::*;
use std::net::TcpListener;
use std::sync::atomic::AtomicUsize;

type Block = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

#[derive(Default)]
struct Mail {
    block: Mutex<Option<Block>>,
    binding: Mutex<Option<Block>>,
    preparing: Mutex<Option<Block>>,
    owner: Mutex<Option<String>>,
    reject: AtomicBool,
    active: Mutex<Option<String>>,
    prepared: Mutex<Option<String>>,
    queued: Mutex<Option<u64>>,
    received: Mutex<Vec<u64>>,
    revoked: Mutex<Vec<String>>,
    activations: AtomicUsize,
    publishes: AtomicUsize,
    fail_publish: AtomicBool,
    fail_activate: AtomicBool,
    fail_revoke: AtomicBool,
    fail_paired: AtomicBool,
    fail_next: Mutex<Option<ErrorKind>>,
    next_calls: AtomicUsize,
}

impl Mail {
    fn check_active(&self, pair: &str) -> io::Result<()> {
        // A concurrent suspend may already have closed admission. Keep a
        // wrong live pair a hard failure, but never poison the shutdown lock.
        // Local maps storage admission failures to Other, so send_one must
        // recheck cancellation before it can send a DEFERRED response.
        let active = self.active.lock().unwrap().clone().ok_or(ErrorKind::Other)?;
        assert_eq!(active, pair);
        Ok(())
    }
}

impl Mailbox for Mail {
    fn paired(&self) -> io::Result<Option<String>> {
        if self.fail_paired.load(Ordering::Acquire) {
            return Err(ErrorKind::TimedOut.into());
        }
        Ok(self.owner.lock().unwrap().clone())
    }

    fn bind(&self, pair: &str) -> io::Result<()> {
        if let Some((entered, wait)) = self.binding.lock().unwrap().take() {
            entered.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(8)).unwrap();
        }
        let mut owner = self.owner.lock().unwrap();
        if owner.as_deref().is_some_and(|previous| previous != pair) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        *owner = Some(pair.to_owned());
        Ok(())
    }

    fn suspend(&self) {
        self.active.lock().unwrap().take();
        self.prepared.lock().unwrap().take();
    }

    fn activate(&self, pair: &str, active: bool) -> io::Result<()> {
        if let Some((entered, wait)) = self.preparing.lock().unwrap().take() {
            entered.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(8)).unwrap();
        }
        self.activations.fetch_add(1, Ordering::Relaxed);
        if self.fail_activate.load(Ordering::Acquire) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        *self.prepared.lock().unwrap() = active.then(|| pair.to_owned());
        Ok(())
    }

    fn publish(&self, pair: &str) -> io::Result<()> {
        self.publishes.fetch_add(1, Ordering::Relaxed);
        if self.fail_publish.load(Ordering::Acquire)
            || self.prepared.lock().unwrap().as_deref() != Some(pair)
        {
            return Err(ErrorKind::PermissionDenied.into());
        }
        *self.active.lock().unwrap() = Some(pair.to_owned());
        Ok(())
    }

    fn revoke(&self, pair: &str) -> io::Result<()> {
        if self.fail_revoke.load(Ordering::Acquire) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        self.revoked.lock().unwrap().push(pair.to_owned());
        self.owner.lock().unwrap().take();
        self.queued.lock().unwrap().take();
        Ok(())
    }

    fn next(&self, pair: &str) -> io::Result<Option<PendingSend>> {
        // Allow pause/shutdown to win after Session::mail's admission check.
        if let Some((entered, wait)) = self.block.lock().unwrap().take() {
            entered.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        self.check_active(pair)?;
        self.next_calls.fetch_add(1, Ordering::Relaxed);
        if let Some(kind) = *self.fail_next.lock().unwrap() {
            return Err(kind.into());
        }
        Ok(self.queued.lock().unwrap().map(|seq| Envelope { seq, body: vec![7, 0, 21] }.into()))
    }

    fn accept(&self, pair: &str, msg: Envelope) -> io::Result<ImportOutcome> {
        if self.reject.load(Ordering::Acquire) {
            return Err(ErrorKind::StorageFull.into());
        }
        self.check_active(pair)?;
        assert_eq!(msg.body, [7, 0, 21]);
        self.received.lock().unwrap().push(msg.seq);
        Ok(ImportOutcome::Committed)
    }

    fn ack(&self, pair: &str, seq: u64) -> io::Result<()> {
        self.check_active(pair)?;
        assert_eq!(self.queued.lock().unwrap().take(), Some(seq));
        Ok(())
    }
}

#[test]
fn in_flight_mail_after_suspend_is_rejected_without_mutation() {
    let mail = Mail::default();
    mail.activate("pair", true).unwrap();
    mail.publish("pair").unwrap();
    *mail.queued.lock().unwrap() = Some(17);

    // Session::mail checked the session, then shutdown won the race.
    mail.suspend();
    let msg = Envelope { seq: 17, body: vec![7, 0, 21] };
    for result in [
        mail.next("pair").map(|_| ()),
        mail.accept("pair", msg).map(|_| ()),
        mail.ack("pair", 17),
    ] {
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Other);
    }
    mail.suspend();
    assert!(mail.received.lock().unwrap().is_empty());
    assert_eq!(*mail.queued.lock().unwrap(), Some(17));
}

fn directory() -> PathBuf {
    let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap());
    assert!(root.is_absolute());
    let dir = root.join(format!("lan-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn empty_startup_is_inert_and_rejects_unsafe_addresses_and_extra_fields() {
    let dir = directory();
    let mail = Arc::new(Mail::default());
    let service = Service::open(dir.clone(), mail.clone());
    assert_eq!(service.status().phase, "unpaired");
    for address in ["0.0.0.0", "127.0.0.1", "10.0.0.1:0", "::1", "hostname", "8.8.8.8"] {
        assert!(service.apply(Action::Connect { address: address.into() }).is_err());
    }
    assert!(serde_json::from_str::<Action>(r#"{"type":"pause","extra":true}"#).is_err());
    assert!(serde_json::from_str::<Action>(r#"{"type":"listen","address":"10.1.0.1","ip":""}"#).is_err());
    assert_eq!(network::parse("192.168.1.7", false).unwrap().port(), 45873);
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0);
    assert_eq!(mail.activations.load(Ordering::Relaxed), 0);
    assert!(service.worker.lock().unwrap().is_none());
    assert!(service.active_pair().is_none());
    assert_eq!(MAX_BODY_BYTES, 32 * 1024 * 1024 - 9);
}

fn address() -> String {
    TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().to_string()
}

fn until(mut check: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(12);
    while !check() {
        assert!(Instant::now() < end, "condition did not become true");
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait(service: &Service, phase: &str) {
    let end = Instant::now() + Duration::from_secs(12);
    loop {
        let view = service.status();
        if view.phase == phase {
            return;
        }
        assert!(Instant::now() < end, "wanted {phase}, observed {} {:?}", view.phase, view.error);
        thread::sleep(Duration::from_millis(10));
    }
}

fn prepare(a: &Service, b: &Service) -> String {
    let address = address();
    a.apply(Action::Listen { address: address.clone() }).unwrap();
    wait(a, "listening");
    b.apply(Action::Connect { address }).unwrap();
    wait(a, "verifying");
    wait(b, "verifying");
    let code = a.status().code.unwrap();
    assert!(b.status().code.as_ref() == Some(&code));
    assert!(a.status().remaining_seconds.unwrap() <= 120);
    assert!(a.apply(Action::Confirm { code: "stale".into() }).is_err());
    assert!(!a.status().local_confirmed);
    a.apply(Action::Confirm { code: code.clone() }).unwrap();
    until(|| b.status().peer_confirmed);
    assert!(a.active_pair().is_none() && b.active_pair().is_none());
    code
}

fn close(service: &Service) {
    service.shutdown(Instant::now() + Duration::from_secs(2)).unwrap();
    service.shutdown(Instant::now()).unwrap();
    assert_eq!(service.status().phase, "stopped");
    assert!(service.active_pair().is_none());
    assert!(service.worker.lock().unwrap().is_none());
    assert!(service.apply(Action::Listen { address: address() }).is_err());
}

// An authenticated peer that pauses before replying to one confirmation.
// Explicit wire values also protect the pairing transcript from reordering.
fn before_confirmation(service: &Service, phase: u8) -> transport::Channel {
    let address = address();
    service.apply(Action::Listen { address: address.clone() }).unwrap();
    wait(service, "listening");
    let socket = std::net::TcpStream::connect(address).unwrap();
    let run = AtomicBool::new(false);
    let mut peer = transport::Channel::handshake(socket, true, &[7; 32], None, &run).unwrap();
    assert_eq!(peer.recv(&run).unwrap(), [1]); // WAITING
    service.apply(Action::Confirm { code: peer.verification_code() }).unwrap();
    peer.send(&[2], &run).unwrap();
    for record in [2, 3, 7, 8, 10] { // CONFIRMED, BOUND, READY, COMMITTED, OPEN
        assert_eq!(peer.recv(&run).unwrap(), [record]);
        if record == phase {
            return peer;
        }
        peer.send(&[record], &run).unwrap();
    }
    unreachable!()
}

fn interrupted_first_pair(phase: u8, invalid_reply: bool) {
    let dir = directory();
    let mail = Arc::new(Mail::default());
    let service = Service::open_loopback(dir.clone(), mail.clone());
    let mut peer = before_confirmation(&service, phase);
    // Captures consult the published mailbox, independently of status.active.
    if mail.active.lock().unwrap().is_some() {
        *mail.queued.lock().unwrap() = Some(17);
    }
    assert!(mail.queued.lock().unwrap().is_none(), "queued before peer record {phase}");
    assert_eq!(mail.publishes.load(Ordering::Acquire), 0);
    assert!(service.active_pair().is_none());
    assert!(service.apply(Action::Resume {}).is_err());
    let snapshot = Vault::load(dir.clone(), true).0.device;
    assert!(match phase {
        2 => snapshot.is_none(),
        3 => snapshot.is_some_and(|profile| profile.mode == Mode::Pending),
        _ => snapshot.is_some_and(|profile| profile.mode == Mode::Ready),
    }, "unexpected durable mode before peer record {phase}");
    if invalid_reply {
        peer.send(&[8], &AtomicBool::new(false)).unwrap();
    }
    drop(peer);
    until(|| service.status().error.is_some());
    close(&service);
    let restarted = Service::open_loopback(dir, mail.clone());
    assert!(restarted.active_pair().is_none() && mail.active.lock().unwrap().is_none());
    assert!(restarted.apply(Action::Resume {}).is_err());
    if phase == 2 {
        assert_eq!(restarted.status().phase, "unpaired");
    } else {
        assert_eq!(restarted.status().phase, "binding");
        assert_eq!(restarted.status().actions, ["pause", "relocate", "revoke"]);
    }
    assert!(mail.queued.lock().unwrap().is_none());
    assert_eq!(mail.publishes.load(Ordering::Acquire), 0);
    close(&restarted);
}

#[test]
fn integration_lan_unfinished_decision_bound_and_ready_never_activate() {
    for phase in [2, 3, 7] {
        interrupted_first_pair(phase, false);
    }
}

#[test]
fn integration_lan_unanswered_commit_is_not_a_durable_active_pair() {
    interrupted_first_pair(8, false);
}

#[test]
fn integration_lan_unanswered_or_invalid_open_cannot_admit_a_capture() {
    for invalid in [false, true] {
        interrupted_first_pair(10, invalid);
    }
}

#[test]
fn integration_lan_confirmed_open_survives_restart_with_peer_offline() {
    let dir = directory();
    let mail = Arc::new(Mail::default());
    let service = Service::open_loopback(dir.clone(), mail.clone());
    let mut peer = before_confirmation(&service, 10);
    assert!(mail.active.lock().unwrap().is_none());
    peer.send(&[10], &AtomicBool::new(false)).unwrap();
    wait(&service, "connected");
    let pair = service.active_pair().unwrap();
    assert_eq!(mail.active.lock().unwrap().as_ref(), Some(&pair));
    assert!(Vault::load(dir.clone(), true).0.device.unwrap().mode == Mode::Active);
    drop(peer);
    close(&service);
    let restarted = Service::open_loopback(dir, mail.clone());
    wait(&restarted, "listening");
    assert_eq!(restarted.active_pair().as_ref(), Some(&pair));
    assert_eq!(mail.active.lock().unwrap().as_ref(), Some(&pair));
    close(&restarted);
}

#[test]
fn pair_resume_relocate_restart_transfer_and_revoke() {
    let (dir_a, dir_b) = (directory(), directory());
    let (mail_a, mail_b) = (Arc::new(Mail::default()), Arc::new(Mail::default()));
    let a = Service::open_loopback(dir_a.clone(), mail_a.clone());
    let b = Service::open_loopback(dir_b.clone(), mail_b.clone());
    let code = prepare(&a, &b);
    assert!(!dir_a.join(vault::NAME).exists());
    b.apply(Action::Confirm { code }).unwrap();
    wait(&a, "connected");
    wait(&b, "connected");
    let pair_a = a.active_pair().unwrap();
    let pair_b = b.active_pair().unwrap();
    assert!(pair_a != pair_b && pair_a.len() == 32);
    let bytes = std::fs::read(dir_a.join(vault::NAME)).unwrap();
    assert!(!bytes.windows(32).any(|w| w == pair_a.as_bytes()));
    assert!(!bytes.windows(7).any(|w| w == b"private"));
    assert!(a.status().code.is_none());
    let move_to = address();
    a.apply(Action::Pause {}).unwrap();
    assert!(a.active_pair().is_none() && mail_a.active.lock().unwrap().is_none());
    assert!(a.worker.lock().unwrap().is_none());
    assert_eq!(b.active_pair().as_ref(), Some(&pair_b));
    a.apply(Action::Relocate { address: move_to.clone() }).unwrap();
    assert_eq!(a.status().phase, "paused");
    b.apply(Action::Relocate { address: move_to.clone() }).unwrap();
    wait(&b, "reconnecting");
    assert_eq!(b.active_pair().as_ref(), Some(&pair_b));
    let calls = mail_b.activations.load(Ordering::Acquire);
    close(&a);
    close(&b);
    assert_eq!(calls, mail_b.activations.load(Ordering::Acquire));

    let a = Service::open_loopback(dir_a.clone(), mail_a.clone());
    assert_eq!(a.status().phase, "paused");
    assert!(a.active_pair().is_none());
    assert!(a.worker.lock().unwrap().is_none());
    assert_eq!(a.status().address.as_ref(), Some(&move_to));
    a.apply(Action::Resume {}).unwrap();
    wait(&a, "listening");
    let b = Service::open_loopback(dir_b, mail_b.clone());
    wait(&a, "connected");
    wait(&b, "connected");
    assert_eq!(a.active_pair().as_ref(), Some(&pair_a));
    assert_eq!(b.active_pair().as_ref(), Some(&pair_b));
    *mail_a.queued.lock().unwrap() = Some(9);
    *mail_b.queued.lock().unwrap() = Some(5);
    until(|| mail_a.queued.lock().unwrap().is_none() && mail_b.queued.lock().unwrap().is_none());
    assert_eq!(*mail_a.received.lock().unwrap(), [5]);
    assert_eq!(*mail_b.received.lock().unwrap(), [9]);
    a.apply(Action::Pause {}).unwrap();
    wait(&b, "reconnecting");
    *mail_b.queued.lock().unwrap() = Some(6);
    a.apply(Action::Resume {}).unwrap();
    wait(&a, "connected");
    wait(&b, "connected");
    until(|| mail_b.queued.lock().unwrap().is_none());
    assert_eq!(*mail_a.received.lock().unwrap(), [5, 6]);
    a.apply(Action::Revoke {}).unwrap();
    assert_eq!(a.status().phase, "unpaired");
    assert!(a.active_pair().is_none());
    assert_eq!(*mail_a.revoked.lock().unwrap(), [pair_a]);
    close(&a);
    close(&b);
    let clean = Service::open_loopback(dir_a, mail_a);
    assert_eq!(clean.status().phase, "unpaired");
    close(&clean);
}

#[test]
fn cancel_ignores_stale_code_and_releases_listener() {
    let (dir_a, dir_b) = (directory(), directory());
    let a = Service::open_loopback(dir_a.clone(), Arc::new(Mail::default()));
    let b = Service::open_loopback(dir_b.clone(), Arc::new(Mail::default()));
    let code = prepare(&a, &b);
    let addr = a.status().address.unwrap();
    a.apply(Action::Cancel {}).unwrap();
    wait(&b, "error");
    assert!(b.apply(Action::Confirm { code }).is_err());
    assert_eq!(a.status().phase, "unpaired");
    assert!(!dir_a.join(vault::NAME).exists());
    assert!(!dir_b.join(vault::NAME).exists());
    close(&a);
    close(&b);
    assert!(TcpListener::bind(addr).is_ok());
}

#[test]
fn corrupted_config_requires_explicit_recovery() {
    let dir = directory();
    let path = dir.join(vault::NAME);
    std::fs::write(&path, b"corrupt").unwrap();
    let mail = Arc::new(Mail::default());
    let service = Service::open_loopback(dir.clone(), mail.clone());
    assert_eq!(service.status().error, Some("config"));
    assert_eq!(service.status().actions, ["revoke"]);
    assert!(service.active_pair().is_none());
    assert!(service.apply(Action::Connect { address: address() }).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"corrupt");
    assert!(mail.revoked.lock().unwrap().is_empty());
    service.apply(Action::Revoke {}).unwrap();
    assert_eq!(*mail.revoked.lock().unwrap(), [""]);
    close(&service);
    assert_eq!(Service::open_loopback(dir, mail).status().phase, "unpaired");
}

fn saved_device(dir: PathBuf, mode: Mode) -> String {
    let (mut vault, valid) = Vault::load(dir, true);
    assert!(valid);
    let pair = uuid::Uuid::new_v4().simple().to_string();
    let profile = Profile {
        role: Role::Listen, address: address().parse().unwrap(), pair: pair.clone(),
        private: [1; 32], peer: [2; 32], mode,
    };
    vault.save(Some(profile)).unwrap();
    pair
}

#[test]
fn integration_lan_revoke_before_owner_query_survives_storage_timeout_and_restart() {
    let dir = directory();
    let pair = saved_device(dir.clone(), Mode::Active);
    let mail = Arc::new(Mail::default());
    mail.bind(&pair).unwrap();
    *mail.queued.lock().unwrap() = Some(11);
    let service = Service::open_loopback(dir.clone(), mail.clone());
    wait(&service, "listening");
    mail.fail_paired.store(true, Ordering::Release);
    assert!(matches!(service.apply(Action::Revoke {}), Err(e) if e.kind() == ErrorKind::TimedOut));
    assert_eq!(service.status().error, Some("storage"));
    assert!(mail.active.lock().unwrap().is_none());
    close(&service);
    mail.fail_paired.store(false, Ordering::Release);
    let restarted = Service::open_loopback(dir.clone(), mail.clone());
    assert!(restarted.active_pair().is_none() && mail.active.lock().unwrap().is_none());
    assert!(Vault::load(dir, true).0.device.unwrap().mode == Mode::Revoking);
    assert!(restarted.worker.lock().unwrap().is_none());
    assert_eq!(restarted.status().actions, ["revoke"]);
    assert!(restarted.apply(Action::Resume {}).is_err());
    assert_eq!(*mail.queued.lock().unwrap(), Some(11));
    assert!(mail.revoked.lock().unwrap().is_empty());
    restarted.apply(Action::Revoke {}).unwrap();
    assert_eq!(*mail.revoked.lock().unwrap(), [pair]);
    assert!(mail.queued.lock().unwrap().is_none());
    close(&restarted);
}

#[test]
fn integration_lan_revoke_never_clears_another_profiles_queue() {
    let dir = directory();
    let pair = saved_device(dir.clone(), Mode::Active);
    let mail = Arc::new(Mail::default());
    mail.bind(&pair).unwrap();
    let service = Service::open_loopback(dir.clone(), mail.clone());
    wait(&service, "listening");
    let other = uuid::Uuid::new_v4().simple().to_string();
    *mail.owner.lock().unwrap() = Some(other.clone());
    *mail.queued.lock().unwrap() = Some(10);
    assert!(service.apply(Action::Revoke {}).is_err());
    close(&service);
    let restarted = Service::open_loopback(dir.clone(), mail.clone());
    assert!(restarted.apply(Action::Revoke {}).is_err());
    let staged = Vault::load(dir, true).0.device.unwrap();
    assert!(staged.mode == Mode::Revoking);
    assert_eq!(staged.pair, pair);
    assert_eq!(mail.paired().unwrap(), Some(other));
    assert_eq!(*mail.queued.lock().unwrap(), Some(10));
    assert!(mail.revoked.lock().unwrap().is_empty());
    close(&restarted);
}

#[test]
fn integration_lan_stale_revoke_preserves_replaced_profile_and_its_queue() {
    let dir = directory();
    let original = saved_device(dir.clone(), Mode::Active);
    let mail = Arc::new(Mail::default());
    mail.bind(&original).unwrap();
    let service = Service::open_loopback(dir.clone(), mail.clone());
    wait(&service, "listening");
    let ticket = service.status().ticket;
    let replacement = saved_device(dir.clone(), Mode::Paused);
    *mail.owner.lock().unwrap() = Some(replacement.clone());
    *mail.queued.lock().unwrap() = Some(10);
    let path = dir.join(vault::NAME);
    let bytes = std::fs::read(&path).unwrap();
    assert!(service.apply_checked(&ticket, Action::Revoke {}).is_err());
    assert_eq!(service.status().error, Some("config"));
    assert!(service.active_pair().is_none() && mail.active.lock().unwrap().is_none());
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    assert_eq!(mail.paired().unwrap(), Some(replacement));
    assert_eq!(*mail.queued.lock().unwrap(), Some(10));
    assert!(mail.revoked.lock().unwrap().is_empty());
    close(&service);
}

#[test]
fn pending_activation_and_failed_revocation_cannot_resume_work() {
    let dir = directory();
    let pair = saved_device(dir.clone(), Mode::Pending);
    let mail = Arc::new(Mail::default());
    let service = Service::open_loopback(dir.clone(), mail.clone());
    assert_eq!(service.status().error, Some("binding"));
    assert_eq!(service.status().actions, ["revoke"]);
    assert_eq!(mail.activations.load(Ordering::Acquire), 0);
    assert!(service.worker.lock().unwrap().is_none());
    mail.fail_revoke.store(true, Ordering::Release);
    assert!(service.apply(Action::Revoke {}).is_err());
    assert!(service.active_pair().is_none());
    assert_eq!(service.status().error, Some("storage"));
    close(&service);
    mail.fail_revoke.store(false, Ordering::Release);
    let reopened = Service::open_loopback(dir, mail.clone());
    assert!(reopened.active_pair().is_none());
    assert!(reopened.worker.lock().unwrap().is_none());
    reopened.apply(Action::Revoke {}).unwrap();
    assert_eq!(*mail.revoked.lock().unwrap(), [pair]);
    close(&reopened);
}

#[test]
fn activation_failure_and_pause_failure_remain_inactive() {
    let dir = directory();
    let mail = Arc::new(Mail::default());
    mail.bind(&saved_device(dir.clone(), Mode::Active)).unwrap();
    mail.fail_activate.store(true, Ordering::Release);
    let failed = Service::open_loopback(dir.clone(), mail.clone());
    assert!(failed.active_pair().is_none());
    assert_eq!(failed.status().error, Some("storage"));
    assert!(failed.worker.lock().unwrap().is_none());
    close(&failed);
    mail.fail_activate.store(false, Ordering::Release);
    let service = Service::open_loopback(dir.clone(), mail.clone());
    wait(&service, "listening");
    mail.fail_activate.store(true, Ordering::Release);
    assert!(service.apply(Action::Pause {}).is_err());
    assert!(service.active_pair().is_none());
    assert!(service.worker.lock().unwrap().is_none());
    close(&service);
    mail.fail_activate.store(false, Ordering::Release);
    let paused = Service::open_loopback(dir, mail);
    assert_eq!(paused.status().phase, "paused");
    close(&paused);
}

#[test]
fn shutdown_timeout_retains_join_ownership_until_callback_returns() {
    let (mail_a, mail_b) = (Arc::new(Mail::default()), Arc::new(Mail::default()));
    let a = Service::open_loopback(directory(), mail_a);
    let b = Service::open_loopback(directory(), mail_b.clone());
    let (entered, observed) = std::sync::mpsc::channel();
    let (release, wait) = std::sync::mpsc::channel();
    *mail_b.block.lock().unwrap() = Some((entered, wait));
    let code = prepare(&a, &b);
    b.apply(Action::Confirm { code }).unwrap();
    observed.recv_timeout(Duration::from_secs(6)).unwrap();
    let result = b.shutdown(Instant::now() + Duration::from_millis(30));
    assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
    assert!(b.active_pair().is_none());
    assert!(b.worker.lock().unwrap().is_some());
    assert!(mail_b.active.lock().unwrap().is_none());
    assert_eq!(b.status().error, Some("shutdown"));
    release.send(()).unwrap();
    close(&b);
    close(&a);
}

#[test]
fn review_channel_timed_out_pause_closes_admission_before_worker_join() {
    let mail = Arc::new(Mail::default());
    let a = Service::open_loopback(directory(), Arc::new(Mail::default()));
    let dir = directory();
    let b = Service::open_loopback(dir.clone(), mail.clone());
    let (entered, observed) = std::sync::mpsc::channel();
    let (release, wait) = std::sync::mpsc::channel();
    *mail.block.lock().unwrap() = Some((entered, wait));
    let code = prepare(&a, &b);
    b.apply(Action::Confirm { code }).unwrap();
    observed.recv_timeout(Duration::from_secs(6)).unwrap();
    assert!(mail.active.lock().unwrap().is_some());
    assert!(matches!(b.apply(Action::Pause {}), Err(e) if e.kind() == ErrorKind::TimedOut));
    assert!(b.active_pair().is_none() && mail.active.lock().unwrap().is_none());
    assert!(Vault::load(dir, true).0.device.unwrap().mode == Mode::Paused);
    release.send(()).unwrap();
    close(&b);
    close(&a);
}

#[test]
fn externally_changed_config_is_preserved_and_blocks_pause() {
    let dir = directory();
    let mail = Arc::new(Mail::default());
    mail.bind(&saved_device(dir.clone(), Mode::Active)).unwrap();
    let service = Service::open_loopback(dir.clone(), mail.clone());
    wait(&service, "listening");
    let file = dir.join(vault::NAME);
    std::fs::write(&file, b"external").unwrap();
    assert!(service.apply(Action::Pause {}).is_err());
    assert_eq!(service.status().error, Some("config"));
    assert!(service.active_pair().is_none() && mail.active.lock().unwrap().is_none());
    assert_eq!(std::fs::read(&file).unwrap(), b"external");
    close(&service);
}

#[test]
fn stale_corruption_view_cannot_clear_unrelated_queues() {
    let dir = directory();
    let file = dir.join(vault::NAME);
    std::fs::write(&file, b"invalid").unwrap();
    let mail = Arc::new(Mail::default());
    let service = Service::open_loopback(dir, mail.clone());
    std::fs::write(&file, b"replaced").unwrap();
    assert!(service.apply(Action::Revoke {}).is_err());
    assert!(mail.revoked.lock().unwrap().is_empty());
    assert_eq!(std::fs::read(file).unwrap(), b"replaced");
    close(&service);
}

#[test]
fn review_channel_ticket_is_not_a_pair_identifier() {
    let service = Service::open_loopback(directory(), Arc::new(Mail::default()));
    let view = serde_json::to_value(service.status()).unwrap();
    assert_eq!(view["ticket"].as_str().map(str::len), Some(32));
    close(&service);
}

#[test]
fn review_channel_delayed_revoke_resume_and_send_are_bound_to_a_ticket() {
    let dir = directory();
    let mail = Arc::new(Mail::default());
    let original = saved_device(dir.clone(), Mode::Paused);
    mail.bind(&original).unwrap();
    let service = Service::open_loopback(dir, mail.clone());
    let paused = service.status().ticket;
    assert_ne!(paused, original);
    assert!(paused.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    let live = service.apply_checked(&paused, Action::Resume {}).unwrap().ticket;
    service.with_active(&live, |pair| {
        assert_eq!(pair, original);
        assert_eq!(service.status().ticket, live);
        assert!(service.apply_checked(&live, Action::Revoke {}).is_err());
    }).unwrap();
    let again = service.apply_checked(&live, Action::Pause {}).unwrap().ticket;
    assert!(service.apply_checked(&paused, Action::Resume {}).is_err());
    assert!(service.with_active(&live, |_| panic!()).is_err());
    assert!(service.with_active(&again, |_| panic!()).is_err());
    service.apply_checked(&again, Action::Revoke {}).unwrap();
    let other = Service::open_loopback(directory(), Arc::new(Mail::default()));
    let code = prepare(&service, &other);
    other.apply(Action::Confirm { code }).unwrap();
    wait(&service, "connected");
    let replacement = service.active_pair().unwrap();
    assert_ne!(original, replacement);
    assert!(service.apply_checked(&again, Action::Revoke {}).is_err());
    assert!(service.with_active(&live, |_| panic!()).is_err());
    assert_eq!(service.active_pair(), Some(replacement));
    assert_eq!(*mail.revoked.lock().unwrap(), [original]);
    close(&service);
    close(&other);
}

#[test]
fn review_channel_failed_publication_stays_inert_and_resumes_with_matching_pin() {
    let (ma, mb) = (Arc::new(Mail::default()), Arc::new(Mail::default()));
    let a = Service::open_loopback(directory(), ma.clone());
    let b = Service::open_loopback(directory(), mb.clone());
    mb.fail_publish.store(true, Ordering::Release);
    let code = prepare(&a, &b);
    b.apply(Action::Confirm { code }).unwrap();
    // Both have returned OPEN. Publication is now a local operation, and a
    // failed publication cannot admit captures on the failing device.
    until(|| mb.publishes.load(Ordering::Acquire) > 0 && b.status().error == Some("storage"));
    assert!(b.active_pair().is_none() && mb.active.lock().unwrap().is_none());
    assert!(b.with_active(&b.status().ticket, |_| panic!()).is_err());
    mb.fail_publish.store(false, Ordering::Release);
    wait(&a, "connected");
    wait(&b, "connected");
    assert_eq!(ma.paired().unwrap(), a.active_pair());
    assert_eq!(mb.paired().unwrap(), b.active_pair());
    let publishes = mb.publishes.load(Ordering::Acquire);
    a.apply(Action::Pause {}).unwrap();
    wait(&b, "reconnecting");
    a.apply(Action::Resume {}).unwrap();
    wait(&b, "connected");
    assert_eq!(mb.publishes.load(Ordering::Acquire), publishes);
    close(&a);
    close(&b);
}

#[test]
fn review_channel_missing_sidecar_blocks_orphaned_queue_until_explicit_reset() {
    let mail = Arc::new(Mail::default());
    let pair = uuid::Uuid::new_v4().simple().to_string();
    *mail.owner.lock().unwrap() = Some(pair.clone());
    *mail.queued.lock().unwrap() = Some(7);
    let service = Service::open_loopback(directory(), mail.clone());
    assert_eq!(service.status().actions, ["revoke"]);
    assert_eq!(service.status().error, Some("config"));
    assert!(service.active_pair().is_none() && service.worker.lock().unwrap().is_none());
    assert_eq!(*mail.queued.lock().unwrap(), Some(7));
    service.apply(Action::Revoke {}).unwrap();
    assert_eq!(*mail.revoked.lock().unwrap(), [pair]);
    assert_eq!(service.status().phase, "unpaired");
    close(&service);
}

#[test]
fn review_channel_failed_first_stage_can_cancel_with_no_persistent_state() {
    let dir = directory();
    let a = Service::open_loopback(dir.clone(), Arc::new(Mail::default()));
    let b = Service::open_loopback(directory(), Arc::new(Mail::default()));
    let code = prepare(&a, &b);
    let missing = dir.join("unavailable");
    *a.core.vault.lock().unwrap() = Vault::load(missing.clone(), true).0;
    b.apply(Action::Confirm { code }).unwrap();
    wait(&a, "error");
    assert!(a.active_pair().is_none());
    std::fs::create_dir_all(missing).unwrap();
    a.apply(Action::Cancel {}).unwrap();
    assert_eq!(a.status().phase, "unpaired");
    close(&a);
    close(&b);
}

#[test]
fn settlement_pause_requires_persisted_queue_and_rejects_stale_tickets() {
    let dir = directory();
    let mail = Arc::new(Mail::default());
    let service = Service::open_loopback(dir.clone(), mail.clone());
    let mut peer = before_confirmation(&service, 2);
    let (entered, observed) = std::sync::mpsc::channel();
    let (release, wait) = std::sync::mpsc::channel();
    *mail.binding.lock().unwrap() = Some((entered, wait));
    let run = AtomicBool::new(false);
    peer.send(&[2], &run).unwrap();
    observed.recv_timeout(Duration::from_secs(5)).unwrap();
    let early = service.status();
    assert_eq!(early.phase, "binding");
    assert!(!early.paired && !early.actions.contains(&"pause"));
    assert!(service.apply_checked(&early.ticket, Action::Pause {}).is_err());
    release.send(()).unwrap();
    assert_eq!(peer.recv(&run).unwrap(), [3]);
    let bound = service.status();
    assert_eq!(bound.phase, "binding");
    assert!(bound.paired);
    assert!(service.apply_checked(&early.ticket, Action::Pause {}).is_err());
    assert!(service.with_active(&bound.ticket, |_| panic!()).is_err());
    assert!(service.with_queue(&bound.ticket, |_| panic!()).is_err());
    let paused = service.apply_checked(&bound.ticket, Action::Pause {}).unwrap();
    assert_eq!(paused.phase, "paused");
    assert!(service.apply_checked(&bound.ticket, Action::Resume {}).is_err());
    assert!(Vault::load(dir, true).0.device.unwrap().mode == Mode::PausedPending);
    assert_eq!(mail.publishes.load(Ordering::Acquire), 0);
    close(&service);
}

#[test]
fn settlement_pause_timeout_before_ready_cannot_reopen_offline() {
    let dir = directory();
    let mail = Arc::new(Mail::default());
    let service = Service::open_loopback(dir.clone(), mail.clone());
    let mut peer = before_confirmation(&service, 3);
    let (entered, observed) = std::sync::mpsc::channel();
    let (release, wait) = std::sync::mpsc::channel();
    *mail.preparing.lock().unwrap() = Some((entered, wait));
    peer.send(&[3], &AtomicBool::new(false)).unwrap();
    observed.recv_timeout(Duration::from_secs(5)).unwrap();
    *mail.queued.lock().unwrap() = Some(7);
    let result = service.apply(Action::Pause {});
    release.send(()).unwrap();
    drop(peer);
    assert!(matches!(result, Err(e) if e.kind() == ErrorKind::TimedOut));
    assert!(service.active_pair().is_none() && mail.active.lock().unwrap().is_none());
    close(&service);
    assert!(Vault::load(dir.clone(), true).0.device.unwrap().mode == Mode::PausedPending);
    let reopened = Service::open_loopback(dir, mail.clone());
    assert_eq!(reopened.status().phase, "paused");
    assert!(reopened.worker.lock().unwrap().is_none());
    let resumed = reopened.apply(Action::Resume {}).unwrap();
    assert_eq!(resumed.phase, "binding");
    assert!(reopened.active_pair().is_none());
    assert_eq!(mail.publishes.load(Ordering::Acquire), 0);
    assert_eq!(*mail.queued.lock().unwrap(), Some(7));
    close(&reopened);
}

#[test]
fn settlement_pause_during_failed_publication_requires_a_new_open() {
    let dir = directory();
    let mail = Arc::new(Mail::default());
    let service = Service::open_loopback(dir.clone(), mail.clone());
    let mut peer = before_confirmation(&service, 10);
    mail.fail_publish.store(true, Ordering::Release);
    peer.send(&[10], &AtomicBool::new(false)).unwrap();
    until(|| service.status().error == Some("storage"));
    // OPEN reached the vault, but admission never reached the mailbox.
    assert!(Vault::load(dir.clone(), true).0.device.unwrap().mode == Mode::Active);
    assert_eq!(service.status().phase, "binding");
    assert!(service.active_pair().is_none());
    service.apply(Action::Pause {}).unwrap();
    assert!(Vault::load(dir, true).0.device.unwrap().mode == Mode::PausedPending);
    mail.fail_publish.store(false, Ordering::Release);
    let resumed = service.apply(Action::Resume {}).unwrap();
    assert_eq!(resumed.phase, "binding");
    assert!(service.active_pair().is_none() && mail.active.lock().unwrap().is_none());
    close(&service);
}

#[test]
fn settlement_pause_legacy_binding_keeps_queue_until_explicit_resume_and_open() {
    for mode in [Mode::Paused, Mode::Active] {
        let (da, db) = (directory(), directory());
        let (ma, mb) = (Arc::new(Mail::default()), Arc::new(Mail::default()));
        let a = Service::open_loopback(da.clone(), ma.clone());
        let b = Service::open_loopback(db.clone(), mb.clone());
        let code = prepare(&a, &b);
        b.apply(Action::Confirm { code }).unwrap();
        wait(&a, "connected");
        wait(&b, "connected");
        close(&a);
        close(&b);
        let mut profile = Vault::load(da.clone(), true).0.device.unwrap();
        profile.mode = mode;
        std::fs::write(da.join(vault::NAME), vault::legacy_record(&profile)).unwrap();
        *ma.queued.lock().unwrap() = Some(11);
        *mb.queued.lock().unwrap() = Some(22);
        let polls = ma.next_calls.load(Ordering::Acquire);
        let publishes = ma.publishes.load(Ordering::Acquire);
        let a = Service::open_loopback(da.clone(), ma.clone());
        if mode == Mode::Paused {
            a.apply(Action::Resume {}).unwrap();
        }
        assert_eq!(a.status().phase, "binding");
        let paused = a.apply(Action::Pause {}).unwrap();
        assert_eq!(paused.phase, "paused");
        assert!(a.worker.lock().unwrap().is_none());
        assert!(a.with_active(&paused.ticket, |_| panic!()).is_err());
        assert_eq!(a.with_queue(&paused.ticket, str::to_owned).unwrap(), profile.pair);
        let moved = address();
        a.apply(Action::Relocate { address: moved.clone() }).unwrap();
        close(&a);
        assert!(Vault::load(da.clone(), true).0.device.unwrap().mode == Mode::PausedPending);
        let a = Service::open_loopback(da, ma.clone());
        assert_eq!(a.status().phase, "paused");
        assert_eq!(a.status().address.as_ref(), Some(&moved));
        assert!(a.worker.lock().unwrap().is_none());
        let b = Service::open_loopback(db, mb.clone());
        b.apply(Action::Relocate { address: moved }).unwrap();
        wait(&b, "reconnecting");
        assert_eq!(ma.next_calls.load(Ordering::Acquire), polls);
        assert_eq!(ma.publishes.load(Ordering::Acquire), publishes);
        assert!(ma.received.lock().unwrap().is_empty() && mb.received.lock().unwrap().is_empty());
        assert_eq!(*ma.queued.lock().unwrap(), Some(11));
        assert_eq!(*mb.queued.lock().unwrap(), Some(22));
        assert!(ma.revoked.lock().unwrap().is_empty());

        b.apply(Action::Pause {}).unwrap();
        let resumed = a.apply(Action::Resume {}).unwrap();
        assert_eq!(resumed.phase, "binding");
        assert!(a.active_pair().is_none());
        b.apply(Action::Resume {}).unwrap();
        wait(&a, "connected");
        until(|| ma.queued.lock().unwrap().is_none() && mb.queued.lock().unwrap().is_none());
        assert_eq!(*ma.received.lock().unwrap(), [22]);
        assert_eq!(*mb.received.lock().unwrap(), [11]);
        close(&a);
        close(&b);
    }
}

#[test]
fn legacy_activation_relocate_requires_a_persisted_binding_and_never_publishes_it() {
    for phase in [2, 10] {
        let dir = directory();
        let mail = Arc::new(Mail::default());
        let service = Service::open_loopback(dir.clone(), mail.clone());
        let peer = before_confirmation(&service, phase);
        let target = address();
        let before = service.status();
        let relocated = service.apply(Action::Relocate { address: target.clone() });
        if phase == 2 {
            assert!(!before.actions.contains(&"relocate"));
            assert!(relocated.is_err());
            assert!(!dir.join(vault::NAME).exists());
        } else {
            assert!(before.paired && before.actions.contains(&"relocate"));
            let after = relocated.unwrap();
            assert_eq!(after.phase, "binding");
            assert_eq!(after.address, Some(target));
            assert_ne!(after.ticket, before.ticket);
            assert!(service.apply(Action::Resume {}).is_err());
            let staged = Vault::load(dir, true).0.device.unwrap();
            assert!(staged.mode == Mode::Ready);
            assert_eq!(mail.paired().unwrap().as_ref(), Some(&staged.pair));
        }
        assert!(service.active_pair().is_none());
        assert_eq!(mail.publishes.load(Ordering::Acquire), 0);
        drop(peer);
        close(&service);
    }
}

#[test]
fn legacy_activation_active_retains_queue_but_needs_new_pinned_open() {
    let (da, db) = (directory(), directory());
    let (ma, mb) = (Arc::new(Mail::default()), Arc::new(Mail::default()));
    let a = Service::open_loopback(da.clone(), ma.clone());
    let b = Service::open_loopback(db.clone(), mb.clone());
    let code = prepare(&a, &b);
    b.apply(Action::Confirm { code }).unwrap();
    wait(&a, "connected");
    wait(&b, "connected");
    close(&a);
    close(&b);

    let profile = Vault::load(da.clone(), true).0.device.unwrap();
    let previous = vault::legacy_record(&profile);
    let path = da.join(vault::NAME);
    std::fs::write(&path, &previous).unwrap();
    *ma.queued.lock().unwrap() = Some(31);
    let count = ma.publishes.load(Ordering::Acquire);
    let a = Service::open_loopback(da.clone(), ma.clone());
    assert!(a.active_pair().is_none() && ma.active.lock().unwrap().is_none());
    assert_eq!(a.status().phase, "binding");
    assert!(a.apply(Action::Resume {}).is_err());
    assert!(a.with_active(&a.status().ticket, |_| panic!()).is_err());
    assert_eq!(ma.publishes.load(Ordering::Acquire), count);
    assert_eq!(*ma.queued.lock().unwrap(), Some(31));
    assert!(std::fs::read(&path).unwrap() == previous);
    let b = Service::open_loopback(db, mb.clone());
    wait(&a, "connected");
    wait(&b, "connected");
    until(|| ma.queued.lock().unwrap().is_none());
    assert_eq!(*mb.received.lock().unwrap(), [31]);
    assert_eq!(a.active_pair().as_ref(), Some(&profile.pair));
    close(&a);
    close(&b);

    let verified = Vault::load(da.clone(), true).0.device.unwrap();
    assert!(verified.mode == Mode::Active);
    assert!(verified.private == profile.private && verified.peer == profile.peer);
    let offline = Service::open_loopback(da, ma.clone());
    assert_eq!(offline.active_pair().as_ref(), Some(&profile.pair));
    assert!(ma.revoked.lock().unwrap().is_empty());
    close(&offline);
}

#[test]
fn legacy_activation_pause_and_relocate_never_grant_offline_permission() {
    for relocate in [false, true] {
        let dir = directory();
        let pair = saved_device(dir.clone(), Mode::Paused);
        let profile = Vault::load(dir.clone(), true).0.device.unwrap();
        std::fs::write(dir.join(vault::NAME), vault::legacy_record(&profile)).unwrap();
        let mail = Arc::new(Mail::default());
        mail.bind(&pair).unwrap();
        *mail.queued.lock().unwrap() = Some(7);
        let paused = Service::open_loopback(dir.clone(), mail.clone());
        assert_eq!(paused.status().phase, "paused");
        assert!(paused.worker.lock().unwrap().is_none());
        if relocate {
            paused.apply(Action::Relocate { address: address() }).unwrap();
        }
        close(&paused);
        let resumed = Service::open_loopback(dir.clone(), mail.clone());
        assert_eq!(resumed.status().phase, "paused");
        resumed.apply(Action::Resume {}).unwrap();
        assert!(resumed.active_pair().is_none() && mail.active.lock().unwrap().is_none());
        assert_eq!(resumed.status().phase, "binding");
        assert!(resumed.apply(Action::Resume {}).is_err());
        close(&resumed);
        let pending = Service::open_loopback(dir, mail.clone());
        assert_eq!(pending.status().phase, "binding");
        assert!(pending.active_pair().is_none());
        assert_eq!(mail.publishes.load(Ordering::Acquire), 0);
        assert_eq!(mail.paired().unwrap(), Some(pair));
        assert_eq!(*mail.queued.lock().unwrap(), Some(7));
        close(&pending);
    }
}

#[test]
fn legacy_activation_invalid_local_head_sends_only_deferred() {
    let mail = Arc::new(Mail::default());
    let service = Service::open_loopback(directory(), mail.clone());
    let mut peer = before_confirmation(&service, 10);
    *mail.queued.lock().unwrap() = Some(29);
    *mail.fail_next.lock().unwrap() = Some(ErrorKind::InvalidData);
    let run = AtomicBool::new(false);
    peer.send(&[10], &run).unwrap(); // OPEN
    wait(&service, "connected");
    peer.send(&[4], &run).unwrap(); // IDLE
    assert_eq!(peer.recv(&run).unwrap(), [11]); // DEFERRED carries no body or sequence.
    until(|| service.status().error == Some("storage"));
    assert_eq!(service.status().phase, "connected");
    assert_eq!(*mail.queued.lock().unwrap(), Some(29));
    close(&service);
}

#[test]
fn legacy_activation_connector_read_failure_leaves_reverse_direction_live() {
    let (ma, mb) = (Arc::new(Mail::default()), Arc::new(Mail::default()));
    let a = Service::open_loopback(directory(), ma.clone());
    let b = Service::open_loopback(directory(), mb.clone());
    *ma.queued.lock().unwrap() = Some(11);
    *mb.queued.lock().unwrap() = Some(7);
    *mb.fail_next.lock().unwrap() = Some(ErrorKind::Other);
    let code = prepare(&a, &b);
    b.apply(Action::Confirm { code }).unwrap();
    until(|| b.status().error == Some("storage"));
    assert_eq!(b.status().phase, "connected");
    until(|| ma.queued.lock().unwrap().is_none());
    assert_eq!(*mb.received.lock().unwrap(), [11]);
    assert_eq!(*mb.queued.lock().unwrap(), Some(7));
    assert!(ma.received.lock().unwrap().is_empty());
    assert_eq!(b.status().error, Some("storage"));
    *mb.fail_next.lock().unwrap() = None;
    until(|| mb.queued.lock().unwrap().is_none() && b.status().error.is_none());
    assert_eq!(*ma.received.lock().unwrap(), [7]);
    assert!(mb.next_calls.load(Ordering::Acquire) >= 2);
    close(&a);
    close(&b);
}

#[test]
fn review_channel_rejected_connector_does_not_starve_listener() {
    let (ma, mb) = (Arc::new(Mail::default()), Arc::new(Mail::default()));
    let a = Service::open_loopback(directory(), ma.clone());
    let b = Service::open_loopback(directory(), mb.clone());
    ma.reject.store(true, Ordering::Release);
    *ma.queued.lock().unwrap() = Some(1);
    *mb.queued.lock().unwrap() = Some(2);
    let code = prepare(&a, &b);
    b.apply(Action::Confirm { code }).unwrap();
    until(|| ma.queued.lock().unwrap().is_none());
    assert_eq!(*mb.received.lock().unwrap(), [1]);
    assert_eq!(*mb.queued.lock().unwrap(), Some(2));
    until(|| b.status().error == Some("storage"));
    ma.reject.store(false, Ordering::Release);
    until(|| mb.queued.lock().unwrap().is_none() && b.status().error.is_none());
    assert_eq!(*ma.received.lock().unwrap(), [2]);
    close(&a);
    close(&b);
}

#[test]
fn review_channel_failed_activation_does_not_open_either_direction() {
    let (ma, mb) = (Arc::new(Mail::default()), Arc::new(Mail::default()));
    let a = Service::open_loopback(directory(), ma.clone());
    let b = Service::open_loopback(directory(), mb.clone());
    mb.fail_activate.store(true, Ordering::Release);
    let code = prepare(&a, &b);
    b.apply(Action::Confirm { code }).unwrap();
    until(|| a.status().error.is_some() && b.status().error.is_some());
    for service in [&a, &b] {
        assert!(service.active_pair().is_none());
        assert_eq!(service.status().actions, ["pause", "relocate", "revoke"]);
    }
    assert!(ma.active.lock().unwrap().is_none() && mb.active.lock().unwrap().is_none());
    assert_eq!(ma.publishes.load(Ordering::Acquire), 0);
    assert_eq!(mb.publishes.load(Ordering::Acquire), 0);
    mb.fail_activate.store(false, Ordering::Release);
    for service in [&a, &b] {
        service.apply(Action::Revoke {}).unwrap();
        close(service);
    }
}

#[test]
fn review_channel_matching_pending_restart_needs_pinned_completion() {
    let (ma, mb) = (Arc::new(Mail::default()), Arc::new(Mail::default()));
    let (da, db) = (directory(), directory());
    let a = Service::open_loopback(da.clone(), ma.clone());
    let b = Service::open_loopback(db.clone(), mb.clone());
    mb.fail_activate.store(true, Ordering::Release);
    let code = prepare(&a, &b);
    b.apply(Action::Confirm { code }).unwrap();
    until(|| a.status().error.is_some() && b.status().error.is_some());
    close(&a);
    close(&b);
    assert!(Vault::load(da.clone(), true).0.device.unwrap().mode == Mode::Ready);
    assert!(Vault::load(db.clone(), true).0.device.unwrap().mode == Mode::Pending);
    mb.fail_activate.store(false, Ordering::Release);
    let a = Service::open_loopback(da, ma.clone());
    assert_eq!(a.status().actions, ["pause", "relocate", "revoke"]);
    assert!(a.with_active(&a.status().ticket, |_| panic!()).is_err());
    let b = Service::open_loopback(db, mb.clone());
    wait(&a, "connected");
    wait(&b, "connected");
    assert_eq!(a.active_pair(), ma.paired().unwrap());
    assert_eq!(b.active_pair(), mb.paired().unwrap());
    close(&a);
    close(&b);
}

#[test]
fn review_channel_peer_cannot_restart_active_if_final_storage_never_became_ready() {
    let (ma, mb) = (Arc::new(Mail::default()), Arc::new(Mail::default()));
    let (da, db) = (directory(), directory());
    let a = Service::open_loopback(da.clone(), ma.clone());
    let b = Service::open_loopback(db.clone(), mb.clone());
    let (entered, observed) = std::sync::mpsc::channel();
    let (release, wait_for_release) = std::sync::mpsc::channel();
    *mb.preparing.lock().unwrap() = Some((entered, wait_for_release));
    let code = prepare(&a, &b);
    b.apply(Action::Confirm { code }).unwrap();
    observed.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(ma.publishes.load(Ordering::Acquire), 0);
    let file = db.join(vault::NAME);
    std::fs::write(&file, b"external").unwrap();
    release.send(()).unwrap();
    wait(&b, "error");
    assert_eq!(b.status().error, Some("config"));
    until(|| a.status().error.is_some());
    assert_eq!(std::fs::read(file).unwrap(), b"external");
    assert_eq!(ma.publishes.load(Ordering::Acquire), 0);
    assert!(a.active_pair().is_none() && b.active_pair().is_none());
    close(&a);
    close(&b);
    let reopened = Service::open_loopback(da, ma.clone());
    assert!(reopened.active_pair().is_none());
    assert!(ma.active.lock().unwrap().is_none());
    assert_eq!(reopened.status().actions, ["pause", "relocate", "revoke"]);
    close(&reopened);
}
