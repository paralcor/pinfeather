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
    assert_eq!(next.envelope.seq, 1);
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

#[test]
fn integration_saved_exclusion_stops_a_selected_but_unsent_message() {
    let a = open(&directory());
    let b = open(&directory());
    pair(&a, &b);
    let (reached, after_selection) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    *a.shared.before_device_write.lock().unwrap() = Some(Box::new(move || {
        reached.send(()).unwrap();
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
    }));
    capture(&a, 1, "never start a stale transmission", true);
    after_selection.recv_timeout(Duration::from_secs(5)).unwrap();
    // The synthetic capture has no owner, so adding any exclusion now blocks it.
    a.set_exclusions(vec![r"C:\Private\vault.exe".into()]).unwrap();
    resume.send(()).unwrap();
    until(|| status(&a).queue.is_some_and(|q| q.clips == 0));
    let skipped = status(&a).queue.unwrap().skipped;
    let received = history(&b);
    close(a);
    close(b);
    assert!(received.is_empty(), "the earlier selection leaked after settings publication");
    assert_eq!(skipped, 1);
}

#[test]
fn integration_collection_grant_is_closed_before_arrival_becomes_visible() {
    let rt = open(&directory());
    let local = active_mailbox(&rt);
    let grants = rt.shared.sharing.clone();
    grants.publish("local", "local material", "grant snapshot").unwrap();
    let (observed, events) = mpsc::channel();
    rt.set_transfer_listener(Arc::new(move |receipt| {
        observed.send((receipt.is_some(), grants.name())).unwrap();
    }));
    let message = || Envelope { seq: 1, body: b"PF1M\0\0\0\x01x\x01\x01\0\0\0\x01A".to_vec() };
    local.accept(PEER, message()).unwrap();
    let at_event = events.try_recv().unwrap();
    rt.shared.sharing.publish("new", "explicit regrant", "new snapshot").unwrap();
    local.accept(PEER, message()).unwrap();
    assert!(events.try_recv().is_err());
    assert_eq!(rt.share_status().as_deref(), Some("explicit regrant"));
    close(rt);
    assert_eq!(at_event, (true, None));
}

#[test]
fn suspended_storage_rejects_late_mail_without_importing_or_dropping_the_head() {
    let rt = open(&directory());
    let local = active_mailbox(&rt);
    capture(&rt, 1, "queued", true);
    let msg = local.next(PEER).unwrap().unwrap().envelope;
    let seq = msg.seq;
    local.suspend();
    for result in [
        local.next(PEER).map(|_| ()),
        local.accept(PEER, msg).map(|_| ()),
        local.ack(PEER, seq),
    ] {
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Other);
    }
    assert_eq!(history(&rt).len(), 1);
    local.activate(PEER, true).unwrap();
    local.publish(PEER).unwrap();
    assert_eq!(local.next(PEER).unwrap().unwrap().envelope.seq, seq);
    close(rt);
}

#[test]
fn integration_each_write_requires_the_current_policy_and_active_pair() {
    let rt = open(&directory());
    let local = active_mailbox(&rt);
    capture(&rt, 1, "preserve the head on a refused write", true);
    let select = || local.next(PEER).unwrap().unwrap();
    let first = select();
    let attempts = AtomicUsize::new(0);
    let may_send = |item: &PendingSend| (item.write)(&mut || {
        attempts.fetch_add(1, Ordering::Relaxed);
        Ok(8)
    }).is_ok();
    assert!(may_send(&first));
    rt.shared.state.lock().unwrap().settings_saving = true;
    assert!(!may_send(&first));
    {
        let mut state = rt.shared.state.lock().unwrap();
        state.settings_saving = false;
        state.settings_blocked = true;
    }
    assert!(!may_send(&first));
    rt.shared.state.lock().unwrap().settings_blocked = false;
    local.suspend();
    assert!(!may_send(&first));
    local.activate(PEER, true).unwrap();
    local.publish(PEER).unwrap();
    assert!(!may_send(&first), "stale session reused");
    let retry = select();
    assert_eq!(first.envelope.seq, retry.envelope.seq);
    assert!(may_send(&retry));
    rt.begin_shutdown(Instant::now() + Duration::from_secs(5));
    assert!(!may_send(&retry));
    assert_eq!(attempts.load(Ordering::Relaxed), 2);
    close(rt);
}

#[test]
fn blocked_queue_copy_requires_the_current_pair_ticket_and_exact_confirmation_even_when_paused() {
    let path = directory();
    let a = open(&path);
    let b = open(&directory());
    pair(&a, &b);
    let stale = status(&a).connection.ticket;
    let ticket = act(&a, Action::Pause {}).connection.ticket;
    close(b);
    let conn = rusqlite::Connection::open(path.join("history.sqlite3")).unwrap();
    conn.execute_batch("BEGIN IMMEDIATE;
        UPDATE lan_peer SET next_seq=3 WHERE id=1;
        INSERT INTO lan_outbox(seq,body) VALUES(1,x'5046314D'),(2,x'5046314D');
        COMMIT;").unwrap();
    drop(conn);
    assert!(a.inspect_device_queue(&stale).is_err());
    let head = a.inspect_device_queue(&ticket).unwrap().unwrap();
    assert_eq!(head.reason, "invalid");
    assert_eq!(head.seq, "1");
    assert!(a.discard_device_copy(&stale, 1, head.fingerprint.clone()).is_err());
    assert!(a.discard_device_copy(&ticket, 1, "0".repeat(64)).is_err());
    assert_eq!(status(&a).queue.unwrap().collections, 2);
    a.discard_device_copy(&ticket, 1, head.fingerprint.clone()).unwrap();
    assert!(a.discard_device_copy(&ticket, 1, head.fingerprint).is_err());
    let info = status(&a);
    assert_eq!(info.connection.phase, "paused");
    let stats = info.queue.unwrap();
    assert_eq!((stats.sent, stats.skipped, stats.collections), (0, 1, 1));
    let second = a.inspect_device_queue(&ticket).unwrap().unwrap();
    assert_eq!(second.seq, "2");
    act(&a, Action::Revoke {});
    assert!(a.discard_device_copy(&ticket, 2, second.fingerprint).is_err());
    close(a);
}

#[test]
fn revision_limit_needs_a_matching_peer_refusal_and_never_acks_a_blocked_copy() {
    let (da, db) = (directory(), directory());
    let a = open(&da);
    let b = open(&db);
    pair(&a, &b);
    let paused = act(&a, Action::Pause {}).connection.ticket;
    // This exact legacy packet fits an empty library at revision 1, but the
    // original v1 sender didn't account for the receiving revision growing.
    let mut data = b"PF1M\0\0\0\x01x\x10".to_vec();
    for index in 0..16 {
        let size = if index == 15 { 261_124u32 } else { 262_144u32 };
        data.push(1);
        data.extend_from_slice(&size.to_be_bytes());
        data.resize(data.len() + size as usize, b'x');
    }
    let mut conn = rusqlite::Connection::open(da.join("history.sqlite3")).unwrap();
    let tx = conn.transaction().unwrap();
    tx.execute("UPDATE lan_peer SET next_seq=2 WHERE id=1", []).unwrap();
    tx.execute("INSERT INTO lan_outbox(seq,body) VALUES(1,?1)", [&data]).unwrap();
    tx.commit().unwrap();
    drop(conn);
    let conn = rusqlite::Connection::open(db.join("history.sqlite3")).unwrap();
    assert_eq!(conn.execute("UPDATE library SET snapshot=json_set(snapshot,'$.revision','9')", []).unwrap(), 1);
    drop(conn);
    assert!(a.inspect_device_queue(&paused).unwrap().is_none());
    act(&a, Action::Resume {});
    until(|| status(&a).connection.error == Some("storage"));
    let ticket = status(&a).connection.ticket;
    let issue = a.inspect_device_queue(&ticket).unwrap().expect("missing the peer's empty-library refusal");
    assert_eq!(issue.reason, "peer_limit");
    assert_eq!(issue.seq, "1");
    let stats = status(&a).queue.unwrap();
    assert_eq!((stats.collections, stats.sent, stats.skipped), (1, 0, 0));
    assert_eq!(status(&b).queue.unwrap().received, 0);
    assert_eq!(b.materials(LibraryRequest::Load).unwrap().revision, "9");
    capture(&a, 1, "queued after an old collection", true);
    a.discard_device_copy(&ticket, 1, issue.fingerprint).unwrap();
    until(|| status(&a).queue.is_some_and(|q| q.sent == 1 && q.skipped == 1 && q.collections == 0));
    assert_eq!(history(&b)[0].preview, "queued after an old collection");
    close(a);
    close(b);
}

#[test]
fn a_deferred_grant_cannot_outlive_an_expired_import_even_if_the_library_did_not_change() {
    let rt = Arc::new(open(&directory()));
    let local = active_mailbox(&rt);
    let id = uuid::Uuid::new_v4().to_string();
    let mut library = rt.materials(LibraryRequest::Load).unwrap();
    library.collections.push(Collection {
        id: id.clone(), name: "local text".into(),
        items: vec![Item { id: uuid::Uuid::new_v4().to_string(), text: "fixture".into(), png: None }],
    });
    let saved = rt.materials(LibraryRequest::Save { library }).unwrap();
    let preview = materials::Delivery {
        op: materials::Action::Preview, revision: saved.revision.clone(), collection_id: id.clone(),
        template_id: None, params: Default::default(), share_generation: None,
    };
    let request = materials::Delivery {
        op: materials::Action::Share,
        share_generation: rt.prepare_delivery()(preview.clone()).unwrap().share_generation,
        ..preview.clone()
    };
    let token = rt.prepare_delivery()(request.clone()).unwrap().token.unwrap();
    let delayed = rt.prepare_delivery();
    let (entered, release) = hold_next_commit(&rt);
    rt.inject_response(1, response(1, "hold storage", false)).unwrap();
    entered.recv_timeout(Duration::from_secs(2)).unwrap();
    let expired = local.accept(PEER, Envelope {
        seq: 1, body: b"PF1M\0\0\0\x01x\x01\x01\0\0\0\x01A".to_vec(),
    });
    release.send(()).unwrap();
    assert!(expired.is_err());
    assert_eq!(rt.materials(LibraryRequest::Load).unwrap().revision, saved.revision);
    assert!(crate::sharing::tests::open(&token).is_err());
    assert!(rt.share_status().is_none());
    let late = delayed(request.clone());
    let status = rt.share_status();
    // The command may reach the host only after expiry, bypassing an admission-only fence.
    let late_arrival = rt.prepare_delivery()(request.clone());
    let next = rt.prepare_delivery()(preview.clone()).unwrap();
    assert_ne!(next.share_generation, request.share_generation);
    let fresh = rt.prepare_delivery()(materials::Delivery {
        op: materials::Action::Share, share_generation: next.share_generation, ..preview
    }).unwrap().token.unwrap();
    assert!(rt.prepare_delivery()(request).is_err());
    assert_eq!(rt.share_status().as_deref(), Some("local text"));
    let read = crate::sharing::tests::ask(&fresh, serde_json::json!({"op":"read","id":id}));
    assert_eq!(read["data"]["text"], "fixture");
    rt.revoke_share();
    assert!(crate::sharing::tests::open(&fresh).is_err());
    rt.shutdown(Duration::from_secs(5)).unwrap();
    assert!(late.is_err(), "stale grant issued a new token");
    assert!(late_arrival.is_err(), "an expired preview issued a token after the timeout");
    assert_eq!(status, None);
}
