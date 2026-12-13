use super::*;
use crate::clipboard::capture::{CaptureResponse, CaptureResult, Owner, WireFormat};
use crate::store::{retention::RetentionPolicy, search::Filters};
use base64::{engine::general_purpose::STANDARD, Engine};

fn input(rt: &HostRuntime, seq: u32, observed: u64, body: &str, pid: u32) {
    queue(rt, seq, seq, observed, body, pid);
    wait(rt, |s| s.queue.items == 0);
}

fn queue(rt: &HostRuntime, notice: u32, seq: u32, observed: u64, body: &str, pid: u32) {
    queue_with(rt, notice, seq, observed, body, pid, |_, _| {});
}

fn queue_with(
    rt: &HostRuntime,
    notice: u32,
    seq: u32,
    observed: u64,
    body: &str,
    pid: u32,
    adjust: impl FnOnce(&mut CaptureResponse, &crate::clipboard::protocol::WorkerMessage),
) {
    let mut state = rt.shared.state.lock().unwrap();
    state.observe(notice, observed).expect("capture admitted");
    let ticket = state.begin_current(seq).unwrap();
    let mut r = CaptureResponse::empty(&ticket.message);
    r.result = CaptureResult::Captured;
    r.reason = None;
    r.sequence_before = seq;
    r.sequence_after = seq;
    r.sequence_locked = seq;
    r.attempts = 1;
    if pid != 0 {
        r.owner = Owner {
            hwnd: Some("1234".into()),
            pid: Some(pid),
            process: Some(r"C:\Synthetic\notes.exe".into()),
        };
    }
    r.formats = vec![WireFormat {
        name: "CF_UNICODETEXT".into(),
        data: STANDARD.encode(
            body.encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        ),
    }];
    adjust(&mut r, &ticket.message);
    let data = crate::clipboard::protocol::decode_snapshot(
        &serde_json::to_vec(&r).unwrap(),
        &ticket.message,
    )
    .unwrap();
    state.complete(ticket, data);
    drop(state);
    rt.shared.wake.notify_all();
}

fn wait(rt: &HostRuntime, ready: impl Fn(&StatusResult) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !ready(&rt.status()) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn load(rt: &HostRuntime) -> crate::contracts::ListClipsRequest {
    assert_eq!(rt.status().services.storage, "ready");
    crate::contracts::parse_list_clips_request(
        &serde_json::json!({"request_id":"daily","query":""}),
    )
    .unwrap()
}

fn apply(rt: &HostRuntime, items: i64) {
    let policy = RetentionPolicy {
        enabled: true,
        max_items: items,
        ..Default::default()
    };
    let Response::Preview(preview) = rt.daily(Request::Preview { policy }).unwrap() else {
        panic!()
    };
    assert!(preview.can_apply);
    rt.daily(Request::Apply {
        token: preview.token,
    })
    .unwrap();
}

#[test]
fn slow_auto_cleanup_returns_paused_then_notifies_without_late_capture() {
    let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap());
    let dir = root.join(format!("slow-open-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("history.sqlite3");
    let mut db = Store::open(&path).unwrap();
    let preview = db
        .preview_retention(RetentionPolicy {
            enabled: true,
            ..Default::default()
        })
        .unwrap();
    db.apply_retention(&preview.token).unwrap();
    drop(db);
    std::fs::write(
        dir.join(crate::startup_capture::FILE_NAME),
        br#"{"schema_version":1,"last_manual_state":"listening"}"#,
    )
    .unwrap();
    let (release, held) = mpsc::channel();
    let (event, events) = mpsc::channel();
    let result = HostRuntime::create_with_startup_io(
        Target::File(path),
        dir.display().to_string(),
        Arc::new(move |name, _| {
            if name == "status_changed" {
                let _ = event.send(());
            }
        }),
        false,
        None,
        false,
        move |store| {
            let _ = held.recv_timeout(Duration::from_secs(8));
            store.usage()
        },
        crate::config::read_settings,
    );
    let before = result
        .as_ref()
        .ok()
        .map(|rt| (rt.status(), rt.set_enabled(true)));
    let _ = release.send(());
    let rt = result.unwrap();
    let (status, start) = before.unwrap();
    assert_eq!(status.services.storage, "starting");
    assert!(!status.capture.admission_open);
    assert!(start.is_err());
    events.recv_timeout(Duration::from_secs(2)).unwrap();
    wait(&rt, |s| s.services.storage == "ready");
    assert_eq!(
        rt.startup_capture().outcome,
        crate::startup_capture::StartupOutcome::Blocked
    );
    assert!(!rt.status().capture.user_enabled);
    rt.set_enabled(true).unwrap();
    input(&rt, 1, 1000, "ready", 8);
    assert_eq!(rt.status().history.items, 1);
    rt.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn expired_list_request_releases_storage_for_the_next_capture() {
    let rt = HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap();
    let (tx, rx) = mpsc::sync_channel(1);
    rt.queries
        .try_send(Query::List(
            load(&rt),
            Filters::default(),
            Instant::now(),
            tx,
        ))
        .unwrap();
    rt.shared.wake.notify_all();
    let error = rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout);
    rt.set_enabled(true).unwrap();
    input(&rt, 1, 1000, "after timeout", 10);
    assert_eq!(
        rt.list(load(&rt)).unwrap().summaries[0].preview,
        "after timeout"
    );
    rt.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn protected_full_history_refuses_without_freezing_the_unsaved_queue() {
    let rt = HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap();
    apply(&rt, 1);
    rt.set_enabled(true).unwrap();
    input(&rt, 1, 0, "first", 10);
    input(&rt, 2, 1000, "second", 10);
    let row = rt.list(load(&rt)).unwrap().summaries.remove(0);
    assert_eq!(row.preview, "second");
    assert_eq!(rt.status().history.items, 1);
    rt.set_favorite(
        SetFavoriteRequest {
            request_id: "a".into(),
            clip_id: row.id.clone(),
            favorited: true,
        },
        None,
    )
    .unwrap();
    input(&rt, 3, 2000, "rejected", 10);
    let s = rt.status();
    assert_eq!(s.state, "overloaded");
    assert_eq!(s.counters.overloaded, "1");
    assert_eq!(s.queue.items, 0);
    assert_eq!(s.history.favorites, 1);
    assert_eq!(rt.list(load(&rt)).unwrap().summaries[0].id, row.id);
    rt.set_enabled(false).unwrap();
    apply(&rt, 2);
    rt.set_enabled(true).unwrap();
    input(&rt, 4, 3000, "third", 10);
    assert_eq!(rt.status().history.items, 2);
    rt.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn tags_combine_with_favorites_and_preserve_the_full_history() {
    let rt = HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap();
    rt.set_enabled(true).unwrap();
    input(&rt, 1, 0, "参考", 8);
    input(&rt, 2, 1000, "文献", 8);
    assert!(
        matches!(rt.daily(Request::Preview{policy:RetentionPolicy::default()}),Err(e) if e.code==ErrorCode::Busy)
    );
    let edit = || Request::ReplaceTags {
        clip_id: "1".into(),
        expected: vec![],
        tags: vec!["论文".into()],
    };
    rt.daily(edit()).unwrap();
    assert!(matches!(rt.daily(edit()),Err(e) if e.code==ErrorCode::TargetChanged));
    let mut request = load(&rt);
    let filters = Filters {
        tag: "论文".into(),
        ..Default::default()
    };
    assert_eq!(
        rt.search(request.clone(), filters.clone())
            .unwrap()
            .summaries[0]
            .preview,
        "参考"
    );
    request.favorites_only = true;
    assert!(rt
        .search(request.clone(), filters.clone())
        .unwrap()
        .summaries
        .is_empty());
    rt.set_favorite(
        SetFavoriteRequest {
            request_id: "a".into(),
            clip_id: "1".into(),
            favorited: true,
        },
        None,
    )
    .unwrap();
    assert_eq!(
        rt.search(request.clone(), filters.clone())
            .unwrap()
            .summaries
            .len(),
        1
    );
    assert!(
        matches!(rt.daily(Request::RemoveTag{name:"论文".into(),expected_count:1,expected_revision:"0".into()}),Err(e) if e.code==ErrorCode::TargetChanged)
    );
    rt.daily(Request::RemoveTag {
        name: "论文".into(),
        expected_count: 1,
        expected_revision: rt.status().history.revision,
    })
    .unwrap();
    assert!(rt.search(request, filters).unwrap().summaries.is_empty());
    assert_eq!(rt.list(load(&rt)).unwrap().summaries.len(), 2);
    rt.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn double_copy_recognizes_windows_aliases_only_for_their_saved_payload() {
    let rt = HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap();
    rt.daily(Request::DoubleCopy { enabled: true }).unwrap();
    rt.set_enabled(true).unwrap();
    let capture = |seq: u32, png: bool, omitted: &[&str]| {
        queue_with(
            &rt,
            seq,
            seq,
            300 * u64::from(seq),
            "中文 test",
            8,
            |r, _| {
                if png {
                    r.formats = vec![WireFormat {
                        name: "PNG".into(),
                        data: STANDARD.encode(crate::png_clip::sample_png(2, 2)),
                    }];
                }
                r.omitted_formats = omitted.iter().map(|n| n.to_string()).collect();
            },
        );
        wait(&rt, |s| s.queue.items == 0);
    };
    capture(1, false, &["win32:1", "win32:7", "win32:16"]);
    capture(2, false, &["win32:16", "win32:1", "win32:7"]);
    assert_eq!(rt.status().history.favorites, 1);
    capture(3, false, &["win32:1", "win32:7"]);
    assert_eq!(rt.status().history.favorites, 1, "a pair is consumed");
    capture(4, true, &["win32:2", "win32:9"]);
    capture(5, true, &["win32:2", "win32:9"]);
    assert_eq!(rt.status().history.favorites, 2);
    for (idx, (png, extra)) in [
        (false, "win32:2"),
        (true, "win32:1"),
        (false, "registered:win32:1"),
        (false, "win32:01"),
        (false, "vendor"),
        (false, "unsupported:CF_DIB"),
        (false, "win32:15"),
    ]
    .iter()
    .enumerate()
    {
        let seq = 6 + idx as u32 * 2;
        capture(seq, *png, &[extra]);
        capture(seq + 1, *png, &[extra]);
        assert_eq!(rt.status().history.favorites, 2, "unexpected match {extra}");
    }
    // None of the previous pairs is eligible. Compare two fresh, otherwise
    // identical captures, including an equally sized but different alias set.
    capture(20, false, &["win32:1", "win32:16"]);
    capture(21, false, &["win32:7", "win32:16"]);
    assert_eq!(rt.status().history.favorites, 2, "different alias");
    capture(22, false, &["win32:7"]);
    assert_eq!(rt.status().history.favorites, 2, "missing alias");
    capture(23, false, &["win32:7"]);
    assert_eq!(rt.status().history.favorites, 3, "identical aliases");
    rt.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn double_copy_from_worker_requires_a_complete_pair_and_undo_targets_the_second_clip() {
    use crate::clipboard::capture::{capture_request, CaptureReason, ClipboardApi, Clock, HISTORY};
    struct Frozen;
    impl Clock for Frozen {
        fn now_ms(&self) -> u64 {
            0
        }
        fn sleep_ms(&mut self, _: u64) {
            panic!("no delayed retries expected")
        }
    }
    struct Mixed {
        sequence: u32,
        extra: Option<(u32, &'static str)>,
    }
    impl ClipboardApi for Mixed {
        fn sequence(&mut self) -> u32 {
            self.sequence
        }
        fn open(&mut self) -> bool {
            true
        }
        fn close(&mut self) -> Result<(), CaptureReason> {
            Ok(())
        }
        fn owner(&mut self) -> Owner {
            Owner {
                hwnd: Some("1234".into()),
                pid: Some(8),
                process: Some(r"C:\Synthetic\notes.exe".into()),
            }
        }
        fn formats(&mut self) -> Result<Vec<(u32, String)>, CaptureReason> {
            Ok([
                (13, "CF_UNICODETEXT"),
                (1, "win32:1"),
                (7, "win32:7"),
                (16, "win32:16"),
                (8, "CF_DIB"),
                (2, "win32:2"),
                (9, "win32:9"),
            ]
            .into_iter()
            .chain(self.extra)
            .map(|(id, name)| (id, name.into()))
            .collect())
        }
        fn read(&mut self, id: u32, _: usize) -> Result<Vec<u8>, CaptureReason> {
            Ok(match id {
                13 => vec![65, 0, 0, 0],
                8 => crate::png_clip::dib::from_png(&crate::png_clip::sample_png(2, 2)).unwrap(),
                0xc001 => b"invalid png".to_vec(),
                0xc002 => vec![0; 4],
                _ => panic!("must not read alias or registered lookalike {id}"),
            })
        }
    }
    let rt = HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap();
    rt.daily(Request::DoubleCopy { enabled: true }).unwrap();
    rt.set_enabled(true).unwrap();
    let capture = |sequence, extra| {
        queue_with(
            &rt,
            sequence,
            sequence,
            300 * u64::from(sequence),
            "",
            8,
            |response, msg| {
                *response = capture_request(msg, &mut Mixed { sequence, extra }, &mut Frozen);
                if extra == Some((0xc001, "PNG")) {
                    assert_eq!(response.attempts, 2);
                    assert_eq!(response.result, CaptureResult::Captured);
                }
            },
        );
        wait(&rt, |s| s.queue.items == 0);
    };
    capture(1, None);
    capture(2, None);
    let page = rt.list(load(&rt)).unwrap();
    assert_eq!(page.summaries.len(), 2);
    assert!(page.summaries[0].favorited && !page.summaries[1].favorited);
    rt.set_favorite(
        SetFavoriteRequest {
            request_id: "undo".into(),
            clip_id: page.summaries[0].id.clone(),
            favorited: false,
        },
        None,
    )
    .unwrap();
    capture(3, Some((0xc000, "win32:1")));
    capture(4, Some((0xc000, "win32:1")));
    capture(5, Some((0xc001, "PNG")));
    capture(6, Some((0xc001, "PNG")));
    capture(7, None);
    capture(8, Some((0xc002, HISTORY)));
    capture(9, None);
    assert_eq!(rt.status().history.favorites, 0);
    assert_eq!(rt.status().history.items, 8);
    rt.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn double_copy_is_opt_in_consecutive_and_tied_to_a_stable_known_owner() {
    let (tx, rx) = mpsc::channel();
    let rt = HostRuntime::for_test_memory(Arc::new(move |name, revision| {
        if name == "double_copy_favorite" {
            tx.send(revision).unwrap();
        }
    }))
    .unwrap();
    rt.set_enabled(true).unwrap();
    input(&rt, 1, 10, "hello", 8);
    input(&rt, 2, 510, "hello", 8);
    assert_eq!(rt.status().history.favorites, 0);
    rt.set_enabled(false).unwrap();
    rt.daily(Request::DoubleCopy { enabled: true }).unwrap();
    rt.set_enabled(true).unwrap();
    input(&rt, 3, 1010, "hello", 8);
    input(&rt, 4, 1020, "hello", 8);
    input(&rt, 5, 3500, "hello", 8);
    input(&rt, 6, 3900, "hello", 9);
    input(&rt, 7, 4300, "hello", 0);
    input(&rt, 8, 4600, "hello", 0);
    input(&rt, 9, 4950, "hello", 8);
    input(&rt, 10, 5350, "other", 8);
    rt.set_enabled(false).unwrap();
    rt.set_enabled(true).unwrap();
    input(&rt, 11, 5800, "other", 8);
    assert_eq!(rt.status().history.favorites, 0);
    input(&rt, 12, 6100, "other", 8);
    let latest = rt.list(load(&rt)).unwrap().summaries;
    assert!(latest[0].favorited && !latest[1].favorited);
    assert_eq!(rt.status().history.favorites, 1);
    assert!(rx.recv_timeout(Duration::from_secs(1)).is_ok());
    rt.set_favorite(
        SetFavoriteRequest {
            request_id: "undo".into(),
            clip_id: latest[0].id.clone(),
            favorited: false,
        },
        None,
    )
    .unwrap();
    assert_eq!(rt.status().history.favorites, 0);
    rt.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn failed_zero_sequence_breaks_continuity_even_before_the_first_copy_is_saved() {
    for pending in [false, true] {
        let rt = HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap();
        rt.daily(Request::DoubleCopy { enabled: true }).unwrap();
        rt.set_enabled(true).unwrap();
        // Hold the commit gate for the pending case, so previous_copy is still None.
        let gate = pending.then(|| rt.shared.gate.lock().unwrap());
        queue(&rt, 11, 11, 10, "A", 8);
        if !pending {
            wait(&rt, |s| s.queue.items == 0);
        }
        assert!(rt.shared.state.lock().unwrap().observe(0, 210).is_none());
        queue(&rt, 13, 13, 410, "A", 8);
        drop(gate);
        wait(&rt, |s| s.queue.items == 0);
        assert_eq!(rt.status().history.items, 2);
        assert_eq!(rt.status().history.favorites, 0, "pending={pending}");
        input(&rt, 14, 810, "A", 8);
        assert_eq!(
            rt.status().history.favorites,
            1,
            "the next valid pair still qualifies"
        );
        rt.shutdown(Duration::from_secs(3)).unwrap();
    }
}

#[test]
fn covered_notifications_never_qualify_even_if_the_current_content_matches() {
    let rt = HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap();
    rt.daily(Request::DoubleCopy { enabled: true }).unwrap();
    rt.set_enabled(true).unwrap();
    input(&rt, 1, 10, "A", 8);
    queue(&rt, 2, 3, 410, "A", 8);
    wait(&rt, |s| s.queue.items == 0);
    assert_eq!(rt.status().history.items, 2);
    assert_eq!(rt.status().history.favorites, 0);
    rt.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn a_storage_retry_keeps_the_original_duplicate_decision_and_never_replays_events() {
    let rt = HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap();
    rt.daily(Request::DoubleCopy { enabled: true }).unwrap();
    rt.set_enabled(true).unwrap();
    input(&rt, 1, 10, "A", 8);
    rt.set_test_fault(true).unwrap();
    queue(&rt, 2, 2, 410, "A", 8);
    wait(&rt, |s| s.services.storage == "failed");
    assert_eq!(rt.status().history.favorites, 0);
    rt.set_test_fault(false).unwrap();
    rt.set_enabled(true).unwrap();
    wait(&rt, |s| s.queue.items == 0);
    assert_eq!(rt.status().history.items, 2);
    assert_eq!(rt.status().history.favorites, 1);
    rt.shutdown(Duration::from_secs(3)).unwrap();
}

type HistoryEvents = Arc<Mutex<Vec<serde_json::Value>>>;

fn pruned_fixture() -> (HostRuntime, HistoryEvents) {
    let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap());
    assert!(root.is_absolute());
    let dir = root.join(format!("prune-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let trace = HistoryEvents::default();
    let changed = trace.clone();
    let rt = HostRuntime::for_test_file(
        dir.join("history.sqlite3"),
        Arc::new(move |name, _| {
            if name == "history_changed" {
                changed.lock().unwrap().push(serde_json::json!("changed"));
            }
        }),
    )
    .unwrap();
    let pruned = trace.clone();
    let shared = Arc::downgrade(&rt.shared);
    rt.set_pruned_listener(Arc::new(move |change| {
        let rt = shared.upgrade().unwrap();
        // Status polling may briefly take state on the test thread.
        let deadline = Instant::now() + Duration::from_secs(1);
        while rt.gate.try_lock().is_err() || rt.state.try_lock().is_err() {
            assert!(
                Instant::now() < deadline,
                "listener invoked under a runtime lock"
            );
            std::thread::yield_now();
        }
        let db = rusqlite::Connection::open_with_flags(
            dir.join("history.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        for id in &change.clip_ids {
            let present: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM clips WHERE id=?1)",
                    [id],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(
                !present,
                "victim still visible outside the writer transaction"
            );
        }
        pruned
            .lock()
            .unwrap()
            .push(serde_json::to_value(change).unwrap());
    }));
    (rt, trace)
}

fn events(rt: &HostRuntime, trace: &HistoryEvents) -> Vec<serde_json::Value> {
    // A read queued on the same storage thread waits for prior notifications.
    rt.list(load(rt)).unwrap();
    std::mem::take(&mut *trace.lock().unwrap())
}

#[test]
fn pruned_commit_follows_unlock_and_precedes_revision_once_after_retry() {
    use serde_json::json;
    let (rt, trace) = pruned_fixture();
    apply(&rt, 1);
    assert!(events(&rt, &trace).is_empty());
    rt.set_enabled(true).unwrap();
    input(&rt, 1, 0, "first", 10);
    assert_eq!(events(&rt, &trace), [json!("changed")]);
    rt.set_test_fault(true).unwrap();
    queue(&rt, 2, 2, 500, "replacement", 10);
    wait(&rt, |s| s.services.storage == "failed");
    assert!(trace.lock().unwrap().is_empty());
    rt.set_test_fault(false).unwrap();
    rt.set_enabled(true).unwrap();
    wait(&rt, |s| s.queue.items == 0);
    let actual = events(&rt, &trace);
    assert_eq!(
        rt.list(load(&rt)).unwrap().summaries[0].preview,
        "replacement"
    );
    rt.shutdown(Duration::from_secs(3)).unwrap();
    assert_eq!(actual, [json!({"clip_ids":["1"]}), json!("changed")]);
}

#[test]
fn pruned_manual_apply_skips_favorites_and_never_notifies_for_preview_or_replay() {
    use serde_json::json;
    let (rt, trace) = pruned_fixture();
    rt.set_enabled(true).unwrap();
    for seq in 1..=4 {
        input(&rt, seq, seq as u64 * 500, "item", 10);
    }
    rt.set_enabled(false).unwrap();
    rt.set_favorite(
        SetFavoriteRequest {
            request_id: "keep".into(),
            clip_id: "2".into(),
            favorited: true,
        },
        None,
    )
    .unwrap();
    events(&rt, &trace);
    let policy = RetentionPolicy {
        enabled: true,
        max_items: 2,
        ..Default::default()
    };
    let Response::Preview(preview) = rt.daily(Request::Preview { policy }).unwrap() else {
        panic!()
    };
    assert_eq!(preview.remove_items, 2);
    assert!(events(&rt, &trace).is_empty());
    let apply = || Request::Apply {
        token: preview.token.clone(),
    };
    rt.daily(apply()).unwrap();
    let mut actual = events(&rt, &trace);
    if let Some(ids) = actual[0]["clip_ids"].as_array_mut() {
        ids.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    }
    assert!(rt.daily(apply()).is_err());
    assert!(events(&rt, &trace).is_empty());
    let left = rt.list(load(&rt)).unwrap().summaries;
    assert_eq!(left.iter().map(|s| &*s.id).collect::<Vec<_>>(), ["4", "2"]);
    rt.shutdown(Duration::from_secs(3)).unwrap();
    assert_eq!(actual, [json!({"clip_ids":["1", "3"]}), json!("changed")]);
}

#[test]
fn daily_actions_expire_before_any_write() {
    let rt = HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap();
    let mut db = Some(Store::open_in_memory().unwrap());
    assert!(on_storage(
        &rt.shared,
        &mut db,
        Request::DoubleCopy { enabled: true },
        Instant::now()
    )
    .is_err());
    assert!(!db.unwrap().double_copy_enabled().unwrap());
    rt.shutdown(Duration::from_secs(3)).unwrap();
}
