use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use crate::{
    clipboard::{capture::{CaptureResponse, CaptureResult, WireFormat}, protocol::WorkerMessage},
    contracts::{ListClipsRequest, ClipSummary},
    store::library::{Collection, Item, LibraryRequest},
};
use std::{net::TcpListener, sync::atomic::{AtomicUsize, Ordering}};

#[path = "tests/admission.rs"]
pub(super) mod admission;

fn directory() -> PathBuf {
    let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap());
    assert!(root.is_absolute());
    let dir = root.join(format!("device-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    dir
}

fn until(mut check: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(16);
    while !check() {
        assert!(Instant::now() < until, "device condition timed out");
        thread::sleep(Duration::from_millis(20));
    }
}

fn open(dir: &std::path::Path) -> HostRuntime {
    let rt = HostRuntime::for_test_file(dir.join("history.sqlite3"), Arc::new(|_, _| {})).unwrap();
    rt.start_devices_with(Service::open_loopback);
    until(|| rt.service().is_ok());
    rt.set_enabled(true).unwrap();
    rt
}

fn status(rt: &HostRuntime) -> Snapshot { rt.device_status().unwrap() }

fn wait(rt: &HostRuntime, phase: &str) {
    let until = Instant::now() + Duration::from_secs(16);
    loop {
        let state = rt.service().unwrap().status();
        if state.phase == phase { return; }
        assert!(Instant::now() < until, "expected {phase}, got {} ({:?})", state.phase, state.error);
        thread::sleep(Duration::from_millis(20));
    }
}

fn act(rt: &HostRuntime, action: Action) -> Snapshot {
    rt.control_device(&status(rt).connection.ticket, action).unwrap()
}

fn pair(a: &HostRuntime, b: &HostRuntime) {
    let address = TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().to_string();
    act(a, Action::Listen { address: address.clone() });
    wait(a, "listening");
    act(b, Action::Connect { address });
    wait(a, "verifying");
    wait(b, "verifying");
    let code = status(a).connection.code.unwrap();
    assert_eq!(status(b).connection.code.as_ref(), Some(&code));
    act(a, Action::Confirm { code: code.clone() });
    act(b, Action::Confirm { code });
    wait(a, "connected");
    wait(b, "connected");
}

fn response(seq: u32, text: &str, allowed: bool) -> CaptureResponse {
    let mut r = CaptureResponse::empty(&WorkerMessage { version: 1, capture_id: "synthetic".into(), policy_epoch: 0 });
    r.result = CaptureResult::Captured;
    r.reason = None;
    r.attempts = 1;
    r.sequence_before = seq;
    r.sequence_locked = seq;
    r.sequence_after = seq;
    r.transfer_allowed = allowed;
    r.formats = vec![WireFormat {
        name: "CF_UNICODETEXT".into(),
        data: STANDARD.encode(text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<_>>()),
    }];
    r
}

fn history(rt: &HostRuntime) -> Vec<ClipSummary> {
    rt.list(ListClipsRequest {
        request_id: "test".into(), favorites_only: false, query: String::new(), limit: 50, cursor: None,
    }).unwrap().summaries
}

fn capture(rt: &HostRuntime, seq: u32, text: &str, allowed: bool) {
    rt.inject_response(seq, response(seq, text, allowed)).unwrap();
    until(|| history(rt).iter().any(|s| s.preview == text));
}

fn close(rt: HostRuntime) {
    rt.shutdown(Duration::from_secs(5)).unwrap();
    assert_eq!(rt.devices.service.get().unwrap().status().phase, "stopped");
    assert!(rt.device_status().is_err());
}

const PEER: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[test]
fn only_notifications_after_mutual_publish_can_enqueue_even_if_a_capture_finishes_late() {
    let rt = open(&directory());
    let local = rt.mailbox();
    capture(&rt, 1, "before", true);
    local.bind(PEER).unwrap();
    local.activate(PEER, true).unwrap();
    capture(&rt, 2, "not mutually confirmed", true);
    {
        let mut state = rt.shared.state.lock().unwrap();
        state.observe(3, 0);
    }
    local.publish(PEER).unwrap();
    {
        let mut state = rt.shared.state.lock().unwrap();
        let ticket = state.begin_current(3).unwrap();
        assert!(state.transfer_destination(&ticket).is_none());
        let mut r = response(3, "arrived late", true);
        r.capture_id = ticket.message.capture_id.clone();
        r.policy_epoch = ticket.message.policy_epoch;
        let result = crate::clipboard::protocol::decode_snapshot(&serde_json::to_vec(&r).unwrap(), &ticket.message).unwrap();
        state.complete(ticket, result);
    }
    rt.shared.wake.notify_all();
    until(|| history(&rt).len() == 3);
    assert!(local.next(PEER).unwrap().is_none());
    capture(&rt, 4, "allowed", true);
    let next = local.next(PEER).unwrap().expect("missing committed clipboard row");
    assert_eq!(next.seq, 1);
    local.suspend();
    assert!(local.next(PEER).is_err());
    local.activate(PEER, true).unwrap();
    local.suspend();
    assert!(local.publish(PEER).is_err());
    close(rt);
}

#[test]
fn two_sqlite_hosts_pair_over_loopback_resume_offline_delivery_and_never_touch_a_clipboard() {
    let (a_dir, b_dir) = (directory(), directory());
    let mut a = open(&a_dir);
    let mut b = open(&b_dir);
    let writers = Arc::new(AtomicUsize::new(0));
    let n = writers.clone();
    *b.shared.test_writer.lock().unwrap() = Some(Arc::new(move || {
        n.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }));
    capture(&a, 1, "existing", true);
    pair(&a, &b);
    let old_ticket = status(&a).connection.ticket;
    capture(&a, 2, "denied", false);
    capture(&a, 3, "新内容", true);
    until(|| status(&a).queue.unwrap().sent == 1);
    assert_eq!(status(&a).queue.unwrap().skipped, 1);
    let inbound = history(&b);
    assert_eq!(inbound.len(), 1);
    assert_eq!(inbound[0].preview, "新内容");
    assert_eq!(inbound[0].source_confidence, "remote");
    assert_eq!(inbound[0].source_process, None);
    assert_eq!(writers.load(Ordering::SeqCst), 0);
    assert_eq!(status(&b).queue.unwrap().clips, 0);
    act(&a, Action::Pause {});
    capture(&a, 4, "paused", true);
    assert!(a.control_device(&old_ticket, Action::Revoke {}).is_err());
    act(&a, Action::Resume {});
    wait(&a, "connected");
    close(b);
    capture(&a, 5, "offline", true);
    assert_eq!(status(&a).queue.unwrap().clips, 1);
    close(a);
    a = open(&a_dir);
    b = open(&b_dir);
    wait(&a, "connected");
    wait(&b, "connected");
    until(|| status(&a).queue.unwrap().sent == 2);
    capture(&b, 6, "reverse", true);
    until(|| status(&b).queue.unwrap().sent == 1);
    assert_eq!(history(&b).len(), 3);
    assert_eq!(history(&a).len(), 6);
    assert!(history(&b).iter().all(|s| !["existing", "denied", "paused"].contains(&s.preview.as_str())));
    assert!(history(&a).iter().any(|s| s.preview == "reverse" && s.source_confidence == "remote"));
    assert_eq!(status(&b).queue.unwrap().received, 2);

    let mut list = a.materials(LibraryRequest::Load).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    list.collections.push(Collection { id: id.clone(), name: "交付".into(), items: vec![Item {
        id: uuid::Uuid::new_v4().to_string(), text: "手工文字".into(), png: None,
    }] });
    let list = a.materials(LibraryRequest::Save { library: list }).unwrap();
    assert!(a.send_to_device(&old_ticket, list.revision.clone(), id.clone()).is_err());
    a.send_to_device(&status(&a).connection.ticket, list.revision, id).unwrap();
    until(|| status(&b).queue.unwrap().received == 3);
    let list = b.materials(LibraryRequest::Load).unwrap();
    assert_eq!(list.collections[0].items[0].text, "手工文字");
    assert!(b.send_to_device(&status(&b).connection.ticket, list.revision, list.collections[0].id.clone()).is_err());
    act(&a, Action::Revoke {});
    act(&b, Action::Revoke {});
    assert!(status(&a).queue.is_none());
    assert!(status(&b).queue.is_none());
    assert_eq!(history(&b).len(), 3);
    close(a);
    close(b);
}

fn active_mailbox(rt: &HostRuntime) -> Arc<Local> {
    let local = rt.mailbox();
    local.bind(PEER).unwrap();
    local.activate(PEER, true).unwrap();
    local.publish(PEER).unwrap();
    local
}

fn hold_next_commit(rt: &HostRuntime) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (enter, entered) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let resume = Mutex::new(Some(resume));
    *rt.shared.before_commit.lock().unwrap() = Some(Arc::new(move || {
        if let Some(rx) = resume.lock().unwrap().take() {
            enter.send(()).unwrap();
            rx.recv_timeout(Duration::from_secs(15)).unwrap();
        }
    }));
    (entered, release)
}

#[test]
fn integration_blocked_settings_never_release_or_discard_the_previous_queue() {
    let dir = directory();
    let rt = open(&dir);
    let local = active_mailbox(&rt);
    capture(&rt, 1, "only send with a confirmed policy", true);
    assert!(local.next(PEER).unwrap().is_some());
    close(rt);

    let settings = dir.join("settings.json");
    std::fs::write(&settings, b"{").unwrap();
    let restart = || {
        let host = HostRuntime::for_test_file(dir.join("history.sqlite3"), Arc::new(|_, _| {})).unwrap();
        let mail = host.mailbox();
        mail.activate(PEER, true).unwrap();
        mail.publish(PEER).unwrap();
        (host, mail)
    };
    let (rt, local) = restart();
    assert!(rt.settings().blocked);
    let refused = local.next(PEER).unwrap().is_none();
    let Reply::Stats(queue) = local.submit(Work::Stats(PEER.into())).unwrap() else { panic!() };
    rt.shutdown(Duration::from_secs(4)).unwrap();
    assert!(refused, "a corrupt policy released an existing capture");
    assert_eq!((queue.clips, queue.skipped), (1, 0));

    std::fs::write(&settings, br#"{"schema_version":1,"excluded_apps":["C:\\Private\\vault.exe"]}"#).unwrap();
    let (rt, local) = restart();
    assert!(!rt.settings().blocked);
    // The capture has no verified owner, so a valid nonempty policy now excludes it.
    assert!(local.next(PEER).unwrap().is_none());
    let Reply::Stats(queue) = local.submit(Work::Stats(PEER.into())).unwrap() else { panic!() };
    assert_eq!((queue.clips, queue.skipped), (0, 1));
    rt.shutdown(Duration::from_secs(4)).unwrap();
}

#[test]
fn integration_exit_drains_existing_local_captures_to_the_original_active_pair_only() {
    for pause in [false, true] {
        let dir = directory();
        let rt = open(&dir);
        let local = active_mailbox(&rt);
        let (entered, release) = hold_next_commit(&rt);
        rt.inject_response(1, response(1, "saving", true)).unwrap();
        entered.recv_timeout(Duration::from_secs(2)).unwrap();
        rt.inject_response(2, response(2, "admitted", true)).unwrap();
        assert_eq!(rt.shared.state.lock().unwrap().queue_usage().0, 2);
        if pause { local.suspend(); }
        rt.begin_shutdown(Instant::now() + Duration::from_secs(5));
        assert!(local.next(PEER).is_err());
        release.send(()).unwrap();
        close(rt);
        let mut db = Store::open(&dir.join("history.sqlite3")).unwrap();
        assert_eq!(db.usage().unwrap().items, 2);
        assert_eq!(db.device_queue(PEER).unwrap().clips, if pause { 1 } else { 2 });
        let first = db.next_transfer(PEER, |_| true).unwrap().unwrap();
        db.acknowledge(PEER, first.seq).unwrap();
        assert_eq!(db.next_transfer(PEER, |_| true).unwrap().is_none(), pause);
    }
}

#[test]
fn integration_expired_import_is_not_an_arrival_then_one_commit_emits_exactly_once() {
    let (events, notices) = mpsc::channel();
    let rt = HostRuntime::for_test_file(directory().join("history.sqlite3"), Arc::new(|_, _| {})).unwrap();
    rt.set_transfer_listener(Arc::new(move |receipt| {
        events.send(serde_json::json!(receipt)).unwrap();
    }));
    rt.set_enabled(true).unwrap();
    let local = active_mailbox(&rt);
    let (entered, release) = hold_next_commit(&rt);
    rt.inject_response(1, response(1, "hold storage", false)).unwrap();
    entered.recv_timeout(Duration::from_secs(2)).unwrap();
    let message = || Envelope { seq: 1, body: b"PF1M\0\0\0\x01x\x01\x01\0\0\0\x01A".to_vec() };
    let deferred = local.accept(PEER, message());
    release.send(()).unwrap();
    assert!(deferred.is_err());
    assert!(rt.materials(LibraryRequest::Load).unwrap().collections.is_empty());
    assert!(notices.try_recv().unwrap().is_null(), "a timed-out request only invalidates access");
    local.accept(PEER, message()).unwrap();
    local.accept(PEER, message()).unwrap();
    let saved = rt.materials(LibraryRequest::Load).unwrap();
    assert_eq!(saved.collections.len(), 1);
    assert_eq!(notices.try_recv().unwrap(), serde_json::json!({
        "collection_id": saved.collections[0].id, "revision": saved.revision,
    }));
    assert!(notices.try_recv().is_err(), "duplicate arrival");
    rt.shutdown(Duration::from_secs(5)).unwrap();
}
