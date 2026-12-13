use super::*;
use std::net::TcpListener;
use std::sync::atomic::AtomicUsize;

type Block = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

#[derive(Default)]
struct Mail {
    block: Mutex<Option<Block>>,
    active: Mutex<Option<String>>,
    queued: Mutex<Option<u64>>,
    received: Mutex<Vec<u64>>,
    revoked: Mutex<Vec<String>>,
    activations: AtomicUsize,
    fail_activate: AtomicBool,
    fail_revoke: AtomicBool,
}

impl Mailbox for Mail {
    fn bind(&self, pair: &str) -> io::Result<()> { self.activate(pair, true) }

    fn activate(&self, pair: &str, active: bool) -> io::Result<()> {
        self.activations.fetch_add(1, Ordering::Relaxed);
        if self.fail_activate.load(Ordering::Acquire) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        *self.active.lock().unwrap() = active.then(|| pair.to_owned());
        Ok(())
    }

    fn revoke(&self, pair: &str) -> io::Result<()> {
        if self.fail_revoke.load(Ordering::Acquire) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        self.revoked.lock().unwrap().push(pair.to_owned());
        self.queued.lock().unwrap().take();
        Ok(())
    }

    fn next(&self, pair: &str) -> io::Result<Option<Envelope>> {
        assert_eq!(self.active.lock().unwrap().as_deref(), Some(pair));
        if let Some((entered, wait)) = self.block.lock().unwrap().take() {
            entered.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        Ok(self.queued.lock().unwrap().map(|seq| Envelope { seq, body: vec![7, 0, 21] }))
    }

    fn accept(&self, pair: &str, msg: Envelope) -> io::Result<()> {
        assert_eq!(self.active.lock().unwrap().as_deref(), Some(pair));
        assert_eq!(msg.body, [7, 0, 21]);
        self.received.lock().unwrap().push(msg.seq);
        Ok(())
    }

    fn ack(&self, pair: &str, seq: u64) -> io::Result<()> {
        assert_eq!(self.active.lock().unwrap().as_deref(), Some(pair));
        assert_eq!(self.queued.lock().unwrap().take(), Some(seq));
        Ok(())
    }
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
    saved_device(dir.clone(), Mode::Active);
    let mail = Arc::new(Mail::default());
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
    assert_eq!(b.status().error, Some("shutdown"));
    release.send(()).unwrap();
    close(&b);
    close(&a);
}

#[test]
fn externally_changed_config_is_preserved_and_blocks_pause() {
    let dir = directory();
    saved_device(dir.clone(), Mode::Active);
    let mail = Arc::new(Mail::default());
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
