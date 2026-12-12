//! Synthetic worker traffic only. The fixture host runs the production storage
//! thread with the desktop listener, worker and native writes disabled.
#![cfg(feature = "test-fixtures")]

use base64::{engine::general_purpose::STANDARD, Engine};
use pinfeather_lib::{
    clipboard::{capture::*, protocol::WorkerMessage},
    contracts::{ErrorCode, MAX_QUEUE_ITEMS},
    host::HostRuntime,
    store::Store,
};
use std::{
    fs,
    path::PathBuf,
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(5);

fn database() -> PathBuf {
    let root =
        PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").expect("isolated test root"));
    assert!(root.is_absolute() && root.is_dir());
    let dir = root.join(format!("preview-host-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    dir.join("history.sqlite3")
}

fn message() -> WorkerMessage {
    WorkerMessage {
        version: 1,
        capture_id: "fixture".into(),
        policy_epoch: 0,
    }
}

fn text(value: &str) -> Vec<u8> {
    value
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn response(seq: u32, value: &str) -> CaptureResponse {
    let mut r = CaptureResponse::empty(&message());
    r.result = CaptureResult::Captured;
    r.reason = None;
    r.sequence_before = seq;
    r.sequence_locked = seq;
    r.sequence_after = seq;
    r.attempts = 1;
    r.formats.push(WireFormat {
        name: "CF_UNICODETEXT".into(),
        data: STANDARD.encode(text(value)),
    });
    r
}

fn numbered(seq: u32) -> String {
    // Exactly 1024 bytes on the wire before base64, including the UTF-16 terminator.
    let value = format!("event-{seq:05}-{}", "x".repeat(499));
    assert_eq!(text(&value).len(), 1024);
    value
}

fn verify_numbered(path: &std::path::Path, count: u32) {
    let store = Store::open(path).unwrap();
    let usage = store.usage().unwrap();
    assert_eq!(
        (usage.items, usage.payload_bytes),
        (count as i64, count as i64 * 1024)
    );
    for seq in 1..=count {
        let row = store.get(seq.into()).unwrap().unwrap();
        assert_eq!(row.text_full.unwrap(), numbered(seq), "event {seq}");
        assert_eq!(row.snapshot.payloads[0].data, text(&numbered(seq)));
    }
}

#[test]
#[ignore = "paced A5 storage stress, takes at least 18 seconds"]
fn four_paced_series_survive_shutdown_in_order() {
    let path = database();
    let runtime = HostRuntime::for_test_file(path.clone(), Arc::new(|_, _| {})).unwrap();
    runtime.set_enabled(true).unwrap();
    let mut seq = 0;
    for ms in [100, 50, 20, 10] {
        let start = Instant::now();
        let mut stamps = Vec::new();
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(ms));
            seq += 1;
            stamps.push(start.elapsed().as_micros());
            runtime
                .inject_response(seq, response(seq, &numbered(seq)))
                .unwrap();
        }
        println!("interval_ms={ms} end_seq={seq} synthetic_injection_us={stamps:?}");
        let counters = runtime.status().counters;
        assert_eq!(counters.observed, seq.to_string());
        assert_eq!(counters.captured, seq.to_string());
        assert_eq!(counters.superseded, "0");
        assert_eq!(counters.overloaded, "0");
    }
    runtime.shutdown(TIMEOUT).unwrap();
    assert_eq!(runtime.status().counters.persisted, "400");
    drop(runtime);
    verify_numbered(&path, 400);
}

#[test]
fn full_queue_survives_real_write_lock_and_exit_retry_exactly_once() {
    let path = database();
    let (events, changed) = mpsc::channel();
    let runtime = HostRuntime::for_test_file(
        path.clone(),
        Arc::new(move |_, _| {
            let _ = events.send(());
        }),
    )
    .unwrap();
    runtime.set_enabled(true).unwrap();
    let mut lock =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .unwrap();
    let write = lock
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let (entered, ready) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let first = Mutex::new(Some(resume));
    *runtime.shared.before_commit.lock().unwrap() = Some(Arc::new(move || {
        if let Some(rx) = first.lock().unwrap().take() {
            let _ = entered.send(());
            let _ = rx.recv_timeout(TIMEOUT);
        }
    }));
    let limit = MAX_QUEUE_ITEMS as u32;
    for seq in 1..=limit + 1 {
        runtime
            .inject_response(seq, response(seq, &numbered(seq)))
            .unwrap();
        if seq == 1 {
            ready.recv_timeout(TIMEOUT).unwrap();
        }
    }
    let full = runtime.status();
    release.send(()).unwrap();
    assert_eq!(full.queue.items, limit as i64);
    assert_eq!(full.queue.bytes, limit as i64 * 1024);
    assert_eq!(full.state, "overloaded");
    assert_eq!(full.counters.overloaded, "1");
    let deadline = Instant::now() + TIMEOUT;
    while runtime.status().services.storage != "failed" {
        changed
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
    }
    let failed = runtime.status();
    assert_eq!(failed.queue.items, limit as i64);
    assert_eq!(failed.history.items, 0);
    let stopped = runtime.shutdown_until(Instant::now());
    write.rollback().unwrap();
    drop(lock);
    let refused = runtime.inject_response(200, response(200, "must not persist"));
    runtime.retry_saving().unwrap();
    runtime.shutdown(TIMEOUT).unwrap();
    assert_eq!(stopped.unwrap_err().code, ErrorCode::Timeout);
    assert_eq!(refused.unwrap_err().code, ErrorCode::Busy);
    assert_eq!(runtime.status().queue.items, 0);
    assert_eq!(runtime.status().counters.persisted, limit.to_string());
    drop(runtime);
    verify_numbered(&path, limit);
}

#[test]
fn pending_and_delayed_internal_events_do_not_suppress_equal_external_text() {
    let path = database();
    let runtime = HostRuntime::for_test_file(path.clone(), Arc::new(|_, _| {})).unwrap();
    runtime.set_enabled(true).unwrap();
    runtime.inject_response(1, response(1, "before")).unwrap();
    let (op, marker) = {
        let mut state = runtime.shared.state.lock().unwrap();
        state.origins.set_owner(81);
        state.origins.begin().unwrap()
    };
    let mut internal = response(2, "equal");
    internal.owner.hwnd = Some("81".into());
    internal.internal_origin = Some(STANDARD.encode(marker));
    runtime.inject_response(2, internal.clone()).unwrap();
    runtime.inject_response(3, response(3, "equal")).unwrap();
    assert!(runtime.status().queue.items >= 2);
    runtime
        .shared
        .state
        .lock()
        .unwrap()
        .origins
        .finish(op, Some(2));
    runtime.inject_response(2, internal).unwrap();
    runtime.inject_response(4, response(4, "equal")).unwrap();
    runtime.shutdown(TIMEOUT).unwrap();
    let status = runtime.status();
    assert_eq!(status.counters.ignored, "2");
    assert_eq!(status.counters.persisted, "3");
    drop(runtime);
    let store = Store::open(&path).unwrap();
    for (id, value) in [(1, "before"), (2, "equal"), (3, "equal")] {
        assert_eq!(
            store.get(id).unwrap().unwrap().text_full.as_deref(),
            Some(value)
        );
    }
}

#[derive(Default)]
struct VirtualClock(u64);
impl Clock for VirtualClock {
    fn now_ms(&self) -> u64 {
        self.0
    }
    fn sleep_ms(&mut self, ms: u64) {
        self.0 += ms;
    }
}

// During a read the synthetic producer replaces the clipboard. The new owner
// can deny history; in that case the second payload must not even be read.
struct Replacement {
    sequence: u32,
    attempts: u32,
    closes: u32,
    reads: Vec<u32>,
    deny: bool,
}
impl ClipboardApi for Replacement {
    fn sequence(&mut self) -> u32 {
        self.sequence
    }
    fn open(&mut self) -> bool {
        self.attempts += 1;
        self.attempts > 1
    }
    fn close(&mut self) -> Result<(), CaptureReason> {
        self.closes += 1;
        Ok(())
    }
    fn owner(&mut self) -> Owner {
        Owner::default()
    }
    fn formats(&mut self) -> Result<Vec<(u32, String)>, CaptureReason> {
        let marker = if self.attempts == 3 && self.deny {
            HISTORY
        } else {
            CLOUD
        };
        Ok(vec![(13, "CF_UNICODETEXT".into()), (99, marker.into())])
    }
    fn read(&mut self, format: u32, limit: usize) -> Result<Vec<u8>, CaptureReason> {
        if format == 99 {
            return Ok(0u32.to_le_bytes().to_vec());
        }
        assert_eq!(format, 13);
        self.reads.push(self.sequence);
        let bytes = if self.attempts == 2 {
            self.sequence += 1;
            text("superseded")
        } else {
            text("local only")
        };
        assert!(bytes.len() <= limit);
        Ok(bytes)
    }
}

#[test]
fn retries_recheck_privacy_and_excluded_or_sensitive_content_never_reaches_disk() {
    let path = database();
    let runtime = HostRuntime::for_test_file(path.clone(), Arc::new(|_, _| {})).unwrap();
    runtime
        .set_exclusions(vec![r"C:\Synthetic\private.exe".into()])
        .unwrap();
    runtime.set_enabled(true).unwrap();
    let owned = |seq, value: &str, process: &str| {
        let mut r = response(seq, value);
        r.owner = Owner {
            hwnd: Some("99".into()),
            pid: Some(123),
            process: Some(process.into()),
        };
        r
    };
    runtime
        .inject_response(1, response(1, "unknown owner"))
        .unwrap();
    runtime
        .inject_response(2, owned(2, "excluded", r"c:\SYNTHETIC\PRIVATE.exe"))
        .unwrap();
    let token = format!(
        "synthetic {}.{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    runtime
        .inject_response(3, owned(3, &token, r"C:\Synthetic\editor.exe"))
        .unwrap();
    assert_eq!(runtime.status().counters.ignored, "3");
    runtime.set_enabled(false).unwrap();
    assert!(runtime.inject_response(4, response(4, "paused")).is_err());
    runtime.set_exclusions(vec![]).unwrap();
    runtime.set_enabled(true).unwrap();
    for (seq, deny) in [(5, true), (7, false)] {
        let mut source = Replacement {
            sequence: seq,
            attempts: 0,
            closes: 0,
            reads: vec![],
            deny,
        };
        let mut clock = VirtualClock::default();
        let reply = capture_request(&message(), &mut source, &mut clock);
        assert_eq!((reply.attempts, source.closes, clock.0), (3, 2, 60));
        assert_eq!(reply.sequence_after, seq + 1);
        if deny {
            assert_eq!(source.reads, [seq]);
            assert_eq!(reply.reason, Some(CaptureReason::HistoryDenied));
            assert!(reply.formats.is_empty());
        } else {
            assert_eq!(source.reads, [seq, seq + 1]);
            assert_eq!(reply.result, CaptureResult::Captured);
        }
        runtime.inject_response(seq, reply).unwrap();
    }
    runtime.shutdown(TIMEOUT).unwrap();
    let counters = runtime.status().counters;
    assert_eq!(counters.ignored, "4");
    assert_eq!(counters.superseded, "1");
    assert_eq!(counters.persisted, "1");
    drop(runtime);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.usage().unwrap().items, 1);
    let row = store.get(1).unwrap().unwrap();
    assert_eq!(row.text_full.as_deref(), Some("local only"));
    assert_eq!(row.snapshot.payloads.len(), 1);
    assert_eq!(row.snapshot.payloads[0].data, text("local only"));
}
