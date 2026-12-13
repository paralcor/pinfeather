use super::{directory, history, response, until, Local, PEER};
use crate::{
    contracts::{ContractResult, ErrorCode, MAX_HISTORY_ITEMS, MAX_HISTORY_PAYLOAD_BYTES, MAX_TEXT_FORMAT_BYTES},
    host::{devices::{submit, Reply, Work}, HostRuntime, Query, SharedRuntime},
    lan::{Envelope, Mailbox},
    store::{retention::RetentionPolicy, Store},
};
use rusqlite::{params, Connection, TransactionBehavior};
use std::{
    path::Path,
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

struct Barrier {
    owner: usize,
    arrived: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}

static BARRIERS: Mutex<Vec<Barrier>> = Mutex::new(Vec::new());

pub(crate) fn history_admitted(shared: &SharedRuntime) {
    let owner = shared as *const SharedRuntime as usize;
    let barrier = {
        let mut barriers = BARRIERS.lock().unwrap();
        barriers.iter().position(|gate| gate.owner == owner).map(|index| barriers.swap_remove(index))
    };
    if let Some(gate) = barrier {
        gate.arrived.send(()).unwrap();
        gate.release.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}

struct PausedImport {
    owner: usize,
    arrived: mpsc::Receiver<()>,
    release: Option<mpsc::Sender<()>>,
}

impl PausedImport {
    fn install(rt: &HostRuntime) -> Self {
        let owner = Arc::as_ptr(&rt.shared) as usize;
        let (arrived, wait) = mpsc::channel();
        let (release, barrier) = mpsc::channel();
        BARRIERS.lock().unwrap().push(Barrier { owner, arrived, release: barrier });
        Self { owner, arrived: wait, release: Some(release) }
    }

    fn wait(&self) {
        self.arrived.recv_timeout(Duration::from_secs(3)).unwrap();
    }

    fn release(&mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
    }
}

impl Drop for PausedImport {
    fn drop(&mut self) {
        self.release();
        BARRIERS.lock().unwrap().retain(|gate| gate.owner != self.owner);
    }
}

fn seed_rows(path: &Path, count: u64) {
    drop(Store::open(path).unwrap());
    let mut conn = Connection::open(path).unwrap();
    let tx = conn.transaction().unwrap();
    tx.execute(
        "WITH RECURSIVE sequence(i) AS (
           VALUES(1) UNION ALL SELECT i + 1 FROM sequence WHERE i < ?1
         )
         INSERT INTO clips(capture_id,captured_at_ms,text_full,preview,source_process,
                           source_confidence,omitted_formats_json,payload_bytes)
         SELECT 'seed-' || i,0,'P','P',NULL,'unknown','[]',4 FROM sequence",
        [count as i64],
    ).unwrap();
    tx.execute(
        "INSERT INTO payloads(clip_id,format_name,encoding_version,byte_size,data)
         SELECT id,'CF_UNICODETEXT',1,4,x'50000000' FROM clips",
        [],
    ).unwrap();
    tx.commit().unwrap();
}

fn seed_bytes(path: &Path, bytes: u64) {
    drop(Store::open(path).unwrap());
    let mut conn = Connection::open(path).unwrap();
    let tx = conn.transaction().unwrap();
    let mut remaining = bytes;
    let mut index = 0;
    while remaining != 0 {
        let size = remaining.min(MAX_TEXT_FORMAT_BYTES as u64);
        tx.execute(
            "INSERT INTO clips(capture_id,captured_at_ms,text_full,preview,source_process,
                               source_confidence,omitted_formats_json,payload_bytes)
             VALUES(?1,0,NULL,'',NULL,'unknown','[]',?2)",
            params![format!("seed-{index}"), size as i64],
        ).unwrap();
        tx.execute(
            "INSERT INTO payloads(clip_id,format_name,encoding_version,byte_size,data)
             VALUES(?1,'HTML Format',1,?2,zeroblob(?2))",
            params![tx.last_insert_rowid(), size as i64],
        ).unwrap();
        index += 1;
        remaining -= size;
    }
    tx.commit().unwrap();
}

fn host(path: &Path) -> (HostRuntime, Arc<Local>) {
    let runtime = HostRuntime::for_test_file(path.to_owned(), Arc::new(|_, _| {})).unwrap();
    let mailbox = runtime.mailbox();
    mailbox.bind(PEER).unwrap();
    mailbox.activate(PEER, true).unwrap();
    mailbox.publish(PEER).unwrap();
    runtime.set_enabled(true).unwrap();
    (runtime, mailbox)
}

fn clip(seq: u64, text: &str) -> Envelope {
    let mut body = b"PF1C\x01\x01".to_vec();
    body.extend_from_slice(&(text.len() as u32).to_be_bytes());
    body.extend_from_slice(text.as_bytes());
    Envelope { seq, body }
}

fn queue_import(rt: &HostRuntime, msg: Envelope) -> mpsc::Receiver<ContractResult<Reply>> {
    let (tx, rx) = mpsc::sync_channel(1);
    assert!(rt.queries.try_send(Query::Device(
        Work::Import(PEER.to_owned(), msg), Instant::now() + Duration::from_secs(5), tx,
    )).is_ok());
    rt.shared.wake.notify_all();
    rx
}

fn pause_local_commits(runtime: &HostRuntime, count: usize) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let pending = Mutex::new((count, release_rx));
    *runtime.shared.before_commit.lock().unwrap() = Some(Arc::new(move || {
        let (remaining, release) = &mut *pending.lock().unwrap();
        if *remaining != 0 {
            *remaining -= 1;
            entered_tx.send(()).unwrap();
            release.recv_timeout(Duration::from_secs(5)).unwrap();
        }
    }));
    (entered_rx, release_tx)
}

fn enable_one_item_retention(path: &Path) {
    let mut store = Store::open(path).unwrap();
    let policy = RetentionPolicy { enabled: true, max_items: 1, ..RetentionPolicy::default() };
    let preview = store.preview_retention(policy).unwrap();
    store.apply_retention(&preview.token).unwrap();
}

#[test]
fn history_admission_keeps_the_last_item_for_already_admitted_capture_and_replays_at_capacity() {
    let dir = directory();
    let path = dir.join("history.sqlite3");
    seed_rows(&path, MAX_HISTORY_ITEMS - 2);
    let (runtime, _) = host(&path);
    let (entered_rx, release_tx) = pause_local_commits(&runtime, 1);
    runtime.inject_response(1, response(1, "previous local", false)).unwrap();
    entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    // The preceding local write owns the storage thread. The second local
    // capture is admitted and queued while the inlet job waits to run first.
    runtime.inject_response(2, response(2, "reserved local", false)).unwrap();
    assert_eq!(runtime.shared.state.lock().unwrap().queue_usage().0, 2);
    let receipt = queue_import(&runtime, clip(1, "incoming"));
    release_tx.send(()).unwrap();
    let error = receipt.recv_timeout(Duration::from_secs(3)).unwrap().err();
    if error.is_none() {
        // A red run must release the deliberately wedged synthetic host.
        runtime.set_enabled(false).unwrap();
    }
    runtime.shutdown(Duration::from_secs(3)).unwrap();
    assert_eq!(error.unwrap().code, ErrorCode::CapacityExceeded);
    drop(runtime);

    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.usage().unwrap().items, MAX_HISTORY_ITEMS as i64);
    assert_eq!(store.get(MAX_HISTORY_ITEMS as i64).unwrap().unwrap().snapshot.source_process, None);
    assert_eq!(store.get(MAX_HISTORY_ITEMS as i64).unwrap().unwrap().preview, "reserved local");
    assert_eq!(store.device_queue(PEER).unwrap().received, 0);
    assert!(store.delete(1).unwrap());
    drop(store);
    let (runtime, local) = host(&path);
    local.accept(PEER, clip(1, "incoming")).unwrap();
    assert_eq!(runtime.status().history.items, MAX_HISTORY_ITEMS as i64);
    local.accept(PEER, clip(1, "ignored duplicate body")).unwrap();
    assert!(matches!(submit(&runtime.shared, &runtime.queries, Work::Stats(PEER.to_owned())).unwrap(),
        Reply::Stats(stats) if stats.received == 1));
    runtime.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn history_admission_retention_drains_earlier_captures_before_a_fresh_import_but_accepts_replay() {
    let dir = directory();
    let path = dir.join("history.sqlite3");
    enable_one_item_retention(&path);
    let (runtime, local) = host(&path);
    local.accept(PEER, clip(1, "previous import")).unwrap();
    let (entered_rx, release_tx) = pause_local_commits(&runtime, 2);
    runtime.inject_response(1, response(1, "previous local", false)).unwrap();
    entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    runtime.inject_response(2, response(2, "queued local", false)).unwrap();
    let local_ms = runtime.shared.state.lock().unwrap().queue.front().unwrap().captured_at_ms;
    // Equal timestamps allow the later insert to win by id. Make the review's
    // competing import strictly newer before releasing the storage owner.
    until(|| SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() > local_ms as u128);
    let replay = queue_import(&runtime, clip(1, "replayed import"));
    let fresh = queue_import(&runtime, clip(2, "new import"));
    release_tx.send(()).unwrap();
    assert!(matches!(replay.recv_timeout(Duration::from_secs(3)).unwrap(), Ok(Reply::Ok)));
    let first_attempt = fresh.recv_timeout(Duration::from_secs(3)).unwrap();
    entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(runtime.status().queue.items, 1);
    let deadline = Instant::now() + Duration::from_secs(3);
    runtime.begin_shutdown(deadline);
    release_tx.send(()).unwrap();
    runtime.shutdown_until(deadline).unwrap();
    let counts = runtime.status().counters;
    assert_eq!(counts.captured, "2");
    assert_eq!(counts.persisted, "2", "normal close must save the already accepted local capture");
    assert_eq!(counts.overloaded, "0");
    assert!(matches!(first_attempt, Err(error) if error.code == ErrorCode::Busy));
    drop(runtime);

    let (runtime, local) = host(&path);
    assert_eq!(history(&runtime)[0].preview, "queued local");
    assert!(matches!(submit(&runtime.shared, &runtime.queries, Work::Stats(PEER.to_owned())).unwrap(),
        Reply::Stats(stats) if stats.received == 1));
    local.accept(PEER, clip(2, "new import")).unwrap();
    assert_eq!(history(&runtime).iter().map(|clip| clip.preview.as_str()).collect::<Vec<_>>(), ["new import"]);
    local.accept(PEER, clip(2, "replayed again")).unwrap();
    assert!(matches!(submit(&runtime.shared, &runtime.queries, Work::Stats(PEER.to_owned())).unwrap(),
        Reply::Stats(stats) if stats.received == 2));
    runtime.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn history_admission_retention_preserves_a_local_capture_during_inbound_rollback() {
    let dir = directory();
    let path = dir.join("history.sqlite3");
    enable_one_item_retention(&path);
    let (runtime, _) = host(&path);
    let mut blocker = Connection::open(&path).unwrap();
    let transaction = blocker.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
    let mut gate = PausedImport::install(&runtime);
    let fresh = queue_import(&runtime, clip(1, "new import"));
    gate.wait();
    let (entered_rx, release_tx) = pause_local_commits(&runtime, 1);
    runtime.inject_response(1, response(1, "local after reservation", false)).unwrap();
    assert_eq!(runtime.status().queue.items, 1);
    gate.release();
    let first_attempt = fresh.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(matches!(first_attempt, Err(error) if error.code == ErrorCode::Busy));
    entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    drop(transaction);
    drop(blocker);
    release_tx.send(()).unwrap();
    runtime.shutdown(Duration::from_secs(3)).unwrap();
    assert_eq!(runtime.status().counters.persisted, "1");
    assert_eq!(runtime.status().counters.overloaded, "0");
    drop(runtime);

    let (runtime, local) = host(&path);
    assert_eq!(history(&runtime)[0].preview, "local after reservation");
    assert!(matches!(submit(&runtime.shared, &runtime.queries, Work::Stats(PEER.to_owned())).unwrap(),
        Reply::Stats(stats) if stats.received == 0));
    local.accept(PEER, clip(1, "new import")).unwrap();
    assert_eq!(history(&runtime)[0].preview, "new import");
    runtime.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn history_admission_reserves_real_byte_cost_across_a_lost_reply_and_concurrent_local_capture() {
    let dir = directory();
    let path = dir.join("history.sqlite3");
    seed_bytes(&path, MAX_HISTORY_PAYLOAD_BYTES - 14);
    let (runtime, local) = host(&path);
    let mut gate = PausedImport::install(&runtime);
    let receipt = queue_import(&runtime, clip(1, "😀"));
    gate.wait();
    assert!(matches!(receipt.recv_timeout(Duration::ZERO), Err(mpsc::RecvTimeoutError::Timeout)));
    drop(receipt);
    // The abandoned caller cannot release the storage owner's reservation.
    // Emoji uses four UTF-8 bytes but consumes six stored bytes with its NUL.
    runtime.inject_response(1, response(1, "abcdef", false)).unwrap();
    let admitted = runtime.shared.state.lock().unwrap().queue_usage().0;
    if admitted != 0 { runtime.set_enabled(false).unwrap(); }
    gate.release();
    until(|| history(&runtime).iter().any(|item| item.preview == "😀"));
    if admitted != 0 { runtime.shutdown(Duration::from_secs(3)).unwrap(); }
    assert_eq!(admitted, 0);
    assert_eq!(runtime.status().history.payload_bytes, MAX_HISTORY_PAYLOAD_BYTES as i64 - 8);
    // The transfer's temporary pressure does not leave capture stuck.
    runtime.inject_response(2, response(2, "abc", false)).unwrap();
    until(|| runtime.status().history.payload_bytes == MAX_HISTORY_PAYLOAD_BYTES as i64);
    local.accept(PEER, clip(1, "😀")).unwrap();
    assert!(matches!(submit(&runtime.shared, &runtime.queries, Work::Stats(PEER.to_owned())).unwrap(),
        Reply::Stats(stats) if stats.received == 1));
    runtime.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn history_admission_releases_the_reservation_after_sqlite_busy_without_retiring_the_sequence() {
    let dir = directory();
    let path = dir.join("history.sqlite3");
    seed_rows(&path, MAX_HISTORY_ITEMS - 1);
    let (runtime, local) = host(&path);
    let mut blocker = Connection::open(&path).unwrap();
    let transaction = blocker.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
    let mut gate = PausedImport::install(&runtime);
    let receipt = queue_import(&runtime, clip(1, "wait"));
    gate.wait();
    runtime.inject_response(1, response(1, "competing capture", false)).unwrap();
    let admitted = runtime.shared.state.lock().unwrap().queue_usage().0;
    if admitted != 0 { runtime.set_enabled(false).unwrap(); }
    gate.release();
    let code = receipt.recv_timeout(Duration::from_secs(3)).unwrap().err().unwrap().code;
    drop(transaction);
    assert_eq!(admitted, 0);
    assert_eq!(code, ErrorCode::Busy);
    let status = runtime.status();
    assert_eq!(status.history.items, MAX_HISTORY_ITEMS as i64 - 1);
    assert_eq!(status.counters.captured, "1");
    assert_eq!(status.counters.persisted, "0");
    assert_eq!(status.counters.overloaded, "1");
    assert!(status.capture.admission_open);
    assert!(matches!(submit(&runtime.shared, &runtime.queries, Work::Stats(PEER.to_owned())).unwrap(),
        Reply::Stats(stats) if stats.received == 0));

    local.accept(PEER, clip(1, "wait")).unwrap();
    assert_eq!(runtime.status().history.items, MAX_HISTORY_ITEMS as i64);
    runtime.shutdown(Duration::from_secs(3)).unwrap();
}
