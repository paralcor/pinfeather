//! SQLite history storage. Connections are owned by their creating storage thread.

pub mod library;
pub mod retention;
pub mod search;
pub mod tags;
pub(crate) mod transfer;
mod transfer_backup;
pub(crate) mod transfer_policy;

#[cfg(test)]
mod daily_tests;
#[cfg(test)]
mod transfer_policy_tests;

use crate::contracts::{
    ContractError, ContractResult, ErrorCode, HistoryUsage, JS_SAFE_INTEGER_MAX,
    MAX_HISTORY_ITEMS, MAX_HISTORY_PAYLOAD_BYTES, MAX_PAYLOAD_TOTAL_BYTES, MAX_PNG_BYTES,
    MAX_PREVIEW_SCALARS, MAX_TEXT_FORMAT_BYTES, MIN_MERGE_CLIP_IDS, MAX_MERGE_CLIP_IDS,
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::collections::BTreeSet;
use std::marker::PhantomData;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

pub const SCHEMA_VERSION: i64 = 6;
pub const APPLICATION_ID: i64 = 0x504E4631;

// The SQL is also the v1 schema fingerprint. Unknown tables, triggers, views or
// altered constraints require an explicit future migration, never an auto-repair.
const CLIPS_SQL: &str = "CREATE TABLE clips (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    capture_id TEXT NOT NULL UNIQUE,
    captured_at_ms INTEGER NOT NULL CHECK(captured_at_ms >= 0),
    text_full TEXT,
    preview TEXT NOT NULL,
    source_process TEXT,
    source_confidence TEXT NOT NULL CHECK(source_confidence IN ('owner','unknown')),
    omitted_formats_json TEXT NOT NULL,
    payload_bytes INTEGER NOT NULL CHECK(payload_bytes >= 0)
)";
const PAYLOADS_SQL: &str = "CREATE TABLE payloads (
    clip_id INTEGER NOT NULL REFERENCES clips(id) ON DELETE CASCADE,
    format_name TEXT NOT NULL CHECK(format_name IN ('CF_UNICODETEXT','HTML Format','PNG')),
    encoding_version INTEGER NOT NULL CHECK(encoding_version = 1),
    byte_size INTEGER NOT NULL CHECK(byte_size >= 0 AND byte_size = length(data)),
    data BLOB NOT NULL,
    PRIMARY KEY(clip_id,format_name)
)";
const FAVORITES_SQL: &str = "CREATE TABLE favorites (
    clip_id INTEGER PRIMARY KEY REFERENCES clips(id) ON DELETE CASCADE,
    favorited_at_ms INTEGER NOT NULL CHECK(favorited_at_ms >= 0)
)";
const RECENT_INDEX_SQL: &str = "CREATE INDEX clips_recent ON clips(captured_at_ms DESC,id DESC)";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Payload {
    pub format_name: String,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceConfidence {
    Owner,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub capture_id: String,
    pub captured_at_ms: i64,
    pub source_process: Option<String>,
    pub source_confidence: SourceConfidence,
    pub omitted_formats: Vec<String>,
    pub payloads: Vec<Payload>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct InsertResult {
    pub clip_id: i64,
    pub inserted: bool,
    pub usage: HistoryUsage,
    pub pruned_ids: Vec<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct StoredClip {
    pub clip_id: i64,
    pub snapshot: Snapshot,
    pub text_full: Option<String>,
    pub preview: String,
    pub payload_bytes: i64,
}

#[derive(Debug)]
pub enum MergedTextError {
    Transform(ContractError),
    NotFound(i64),
    InvalidInput,
    Storage(ContractError),
}

/// Construct and use on the dedicated storage thread. No connection or SQL is
/// exposed to callers; Rc's marker also prevents moving a live Store to a thread.
///
/// ```compile_fail
/// use pinfeather_lib::store::Store;
/// let store = Store::open_in_memory().unwrap();
/// std::thread::spawn(move || drop(store));
/// ```
pub struct Store {
    conn: Connection,
    pending_retention: Option<retention::Pending>,
    _owner: PhantomData<Rc<()>>,
    #[cfg(test)]
    limits: (i64, i64),
}

fn unavailable() -> ContractError {
    ContractError::new(ErrorCode::StorageUnavailable, "history storage is unavailable")
}

fn sql_error(error: rusqlite::Error) -> ContractError {
    if matches!(error.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)) {
        ContractError::new(ErrorCode::Busy, "history storage is busy")
    } else {
        // SQLite messages can include SQL and user data (including trigger text).
        unavailable()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SchemaState {
    Empty,
    V1,
    V2,
    V3,
    V4,
    V5,
    Current,
}

fn schema_sql(state: SchemaState) -> Vec<(&'static str, &'static str)> {
    let mut expected = vec![
        ("clips", CLIPS_SQL),
        ("clips_recent", RECENT_INDEX_SQL),
        ("payloads", PAYLOADS_SQL),
        ("sqlite_sequence", "CREATE TABLE sqlite_sequence(name,seq)"),
    ];
    if state != SchemaState::V1 {
        expected.push(("favorites", FAVORITES_SQL));
    }
    if matches!(state, SchemaState::V3 | SchemaState::V4 | SchemaState::V5 | SchemaState::Current) {
        expected.push(("library", library::LIBRARY_SQL));
    }
    if matches!(state, SchemaState::V4 | SchemaState::V5 | SchemaState::Current) {
        expected.push(("clip_tags", tags::TAGS_SQL));
        expected.push(("clip_tags_name", tags::INDEX_SQL));
        expected.push(("retention", retention::RETENTION_SQL));
    }
    if matches!(state, SchemaState::V5 | SchemaState::Current) {
        expected.push(("library_png", library::PNG_SQL));
    }
    if state == SchemaState::Current {
        expected.extend(transfer_policy::TABLES);
    }
    expected
}

fn check_database(conn: &Connection) -> ContractResult<SchemaState> {
    check_database_for(conn, false, &|| Ok(()), None)
}

fn check_database_for(
    conn: &Connection, restoring: bool, checkpoint: &dyn Fn() -> ContractResult<()>,
    verified_source: Option<&Connection>,
) -> ContractResult<SchemaState> {
    checkpoint()?;
    let mut check = conn.prepare("PRAGMA quick_check").map_err(sql_error)?;
    let rows = check.query_map([], |r| r.get::<_, String>(0)).map_err(sql_error)?;
    let result: Vec<String> = rows.collect::<rusqlite::Result<_>>().map_err(sql_error)?;
    if result != ["ok"] { return Err(unavailable()); }
    let app: i64 = conn.pragma_query_value(None, "application_id", |r| r.get(0)).map_err(sql_error)?;
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).map_err(sql_error)?;
    let mut statement = conn.prepare("SELECT name,sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY name").map_err(sql_error)?;
    let schema: Vec<(String, String)> = statement.query_map([], |r| Ok((r.get(0)?,r.get(1)?)))
        .map_err(sql_error)?.collect::<rusqlite::Result<_>>().map_err(sql_error)?;
    if app == 0 && version == 0 && schema.is_empty() { return Ok(SchemaState::Empty); }
    if app != APPLICATION_ID { return Err(unavailable()); }
    let state = match version {
        1 => SchemaState::V1,
        2 => SchemaState::V2,
        3 => SchemaState::V3,
        4 => SchemaState::V4,
        5 => SchemaState::V5,
        SCHEMA_VERSION => SchemaState::Current,
        _ => return Err(unavailable()),
    };
    let mut expected = schema_sql(state);
    expected.sort_unstable();
    if !schema.iter().map(|(name, sql)| (name.as_str(), sql.as_str())).eq(expected) {
        return Err(unavailable());
    }
    if matches!(state, SchemaState::V3 | SchemaState::V4 | SchemaState::V5 | SchemaState::Current) {
        let supports_images = matches!(state, SchemaState::V5 | SchemaState::Current);
        let library = library::check_snapshot(conn, supports_images, checkpoint, verified_source)?;
        if state == SchemaState::Current {
            transfer_policy::check(conn, &library)?;
        }
    }
    let auto_cleanup = if matches!(state, SchemaState::V4 | SchemaState::V5 | SchemaState::Current) {
        tags::check(conn)?;
        retention::load(conn)?.0.enabled
    } else { false };
    if conn.prepare("PRAGMA foreign_key_check").map_err(sql_error)?.exists([]).map_err(sql_error)? {
        return Err(unavailable());
    }
    if state != SchemaState::Current || restoring || auto_cleanup {
        // Preserve the read-only preflight and the check under the write lock.
        // Each full pass already verifies positive IDs, nonempty formats and
        // payload totals. Reuse it rather than scanning the same BLOBs again.
        check_history_while(conn, None, checkpoint)?;
        return Ok(state);
    }
    let inconsistent: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM clips c WHERE id <= 0 OR payload_bytes !=
         (SELECT coalesce(sum(byte_size),0) FROM payloads WHERE clip_id=c.id)
         OR NOT EXISTS(SELECT 1 FROM payloads WHERE clip_id=c.id))", [], |r| r.get(0),
    ).map_err(sql_error)?;
    if inconsistent { return Err(unavailable()); }
    let usage = read_schema_usage(conn, state != SchemaState::V1)?;
    if usage.items > MAX_HISTORY_ITEMS as i64 || usage.payload_bytes > MAX_HISTORY_PAYLOAD_BYTES as i64
        || !(0..=usage.items).contains(&usage.favorites) {
        return Err(unavailable());
    }
    Ok(state)
}

pub(crate) struct AutomaticCleaningMetadata {
    pub(crate) source: Option<String>,
    pub(crate) has_html: bool,
    pub(crate) html: Option<Vec<u8>>,
}

struct CheckedText<'a> {
    text: &'a str,
    utf16: &'a [u8],
}

// CF_UNICODETEXT is terminated at the first aligned NUL. Bytes beyond it
// belong to allocation padding, not to the preview or the searchable text.
fn check_text<'a>(
    text: Option<&'a str>, preview: &str, payload: Option<&'a [u8]>,
) -> ContractResult<Option<CheckedText<'a>>> {
    let (text, data) = match (text, payload) {
        (None, None) if preview.is_empty() => return Ok(None),
        (Some(text), Some(data)) => (text, data),
        _ => return Err(unavailable()),
    };
    let (units, trailing) = data.as_chunks::<2>();
    if data.len() > MAX_TEXT_FORMAT_BYTES || !trailing.is_empty()
        || !text.chars().take(MAX_PREVIEW_SCALARS).eq(preview.chars()) {
        return Err(unavailable());
    }
    let mut remaining = units.iter();
    for word in text.encode_utf16() {
        if word == 0 || remaining.next() != Some(&word.to_le_bytes()) {
            return Err(unavailable());
        }
    }
    let end = units.len() - remaining.len();
    if remaining.next() != Some(&[0, 0]) { return Err(unavailable()); }
    Ok(Some(CheckedText { text, utf16: &data[..end * 2] }))
}

// Reject oversize values as an invalid (unterminated) blob without loading
// the full allocation. A missing CF_UNICODETEXT row must remain SQL NULL.
fn text_statement(conn: &Connection, by_id: bool) -> ContractResult<rusqlite::Statement<'_>> {
    history_statement(conn, by_id, false)
}

fn history_statement(
    conn: &Connection,
    by_id: bool,
    metadata: bool,
) -> ContractResult<rusqlite::Statement<'_>> {
    let filter = if by_id { "WHERE c.id=?1" } else { "" };
    let extra = if metadata {
        // A missing or malformed format makes the aggregate NULL. Check the
        // byte totals without fetching HTML or PNG blobs into Rust.
        format!(", c.capture_id,c.captured_at_ms,c.source_process,c.source_confidence,c.omitted_formats_json,c.payload_bytes,
           (SELECT CASE WHEN min(typeof(data)='blob' AND byte_size=length(data) AND encoding_version=1
               AND ((format_name IN ('CF_UNICODETEXT','HTML Format') AND byte_size<={MAX_TEXT_FORMAT_BYTES})
                OR (format_name='PNG' AND byte_size<={MAX_PNG_BYTES}
                    AND substr(data,1,8)=x'89504E470D0A1A0A'))) THEN sum(byte_size) END
            FROM payloads WHERE clip_id=c.id), c.id")
    } else { String::new() };
    let sql = format!("SELECT c.text_full, c.preview,
        CASE WHEN length(p.data) > {MAX_TEXT_FORMAT_BYTES} THEN x'' ELSE p.data END{extra}
        FROM clips c LEFT JOIN payloads p ON p.clip_id=c.id AND p.format_name='CF_UNICODETEXT'
        {filter}");
    conn.prepare(&sql).map_err(sql_error)
}

fn checked_row<'a>(row: &'a rusqlite::Row<'_>) -> ContractResult<Option<CheckedText<'a>>> {
    let text = row.get_ref(0).map_err(sql_error)?.as_str_or_null().map_err(|_| unavailable())?;
    let preview = row.get_ref(1).map_err(sql_error)?.as_str().map_err(|_| unavailable())?;
    let payload = row.get_ref(2).map_err(sql_error)?.as_blob_or_null().map_err(|_| unavailable())?;
    check_text(text, preview, payload)
}

// Mirror the worker's metadata bounds without reinterpreting historical
// omitted names according to the formats supported by the current worker.
fn valid_metadata(
    capture_id: &str,
    captured_at_ms: i64,
    process: Option<&str>,
    owner: bool,
    omitted: &[String],
) -> bool {
    !capture_id.is_empty()
        && capture_id.len() <= 64
        && capture_id.bytes().all(|b| b.is_ascii_graphic())
        && (0..=JS_SAFE_INTEGER_MAX).contains(&captured_at_ms)
        && owner == process.is_some()
        && process.is_none_or(|p| !p.is_empty() && p.chars().count() <= 1024 && !p.contains('\0'))
        && omitted.len() <= crate::clipboard::capture::MAX_FORMATS
        && omitted
            .iter()
            .all(|name| !name.is_empty() && name.chars().count() <= 256)
}

fn check_history_record(row: &rusqlite::Row<'_>) -> ContractResult<i64> {
    checked_row(row)?;
    let capture = row
        .get_ref(3)
        .map_err(sql_error)?
        .as_str()
        .map_err(|_| unavailable())?;
    let time = row.get(4).map_err(sql_error)?;
    let process = row
        .get_ref(5)
        .map_err(sql_error)?
        .as_str_or_null()
        .map_err(|_| unavailable())?;
    let owner = match row
        .get_ref(6)
        .map_err(sql_error)?
        .as_str()
        .map_err(|_| unavailable())?
    {
        "owner" => true,
        "unknown" => false,
        _ => return Err(unavailable()),
    };
    let json = row
        .get_ref(7)
        .map_err(sql_error)?
        .as_str()
        .map_err(|_| unavailable())?;
    // At most 256 names of 256 characters each, even escaped as \uXXXX.
    if json.len() > crate::contracts::MAX_PAGE_JSON_BYTES {
        return Err(unavailable());
    }
    let omitted: Vec<String> = serde_json::from_str(json).map_err(|_| unavailable())?;
    let bytes: i64 = row.get(8).map_err(sql_error)?;
    let actual: i64 = row.get(9).map_err(sql_error)?;
    if row.get::<_, i64>(10).map_err(sql_error)? <= 0
        || bytes != actual
        || !(0..=MAX_PAYLOAD_TOTAL_BYTES as i64).contains(&bytes)
        || !valid_metadata(capture, time, process, owner, &omitted)
    {
        return Err(unavailable());
    }
    Ok(bytes)
}

fn check_history_records(conn: &Connection, targets: Option<&[i64]>) -> ContractResult<()> {
    check_history_while(conn, targets, &|| Ok(()))
}

fn check_history_while(
    conn: &Connection, targets: Option<&[i64]>, checkpoint: &dyn Fn() -> ContractResult<()>,
) -> ContractResult<()> {
    if targets.is_some_and(<[i64]>::is_empty) {
        return Ok(());
    }
    let mut statement = history_statement(conn, targets.is_some(), true)?;
    if let Some(ids) = targets {
        for id in ids {
            let mut rows = statement.query([id]).map_err(sql_error)?;
            check_history_record(rows.next().map_err(sql_error)?.ok_or_else(unavailable)?)?;
        }
    } else {
        let mut rows = statement.query([]).map_err(sql_error)?;
        let mut items = 0;
        let mut bytes = 0i64;
        while let Some(row) = rows.next().map_err(sql_error)? {
            checkpoint()?;
            items += 1;
            bytes += check_history_record(row)?;
            if items > MAX_HISTORY_ITEMS || bytes > MAX_HISTORY_PAYLOAD_BYTES as i64 {
                return Err(unavailable());
            }
        }
        // The foreign key check and the unique favorite key already ensure
        // there cannot be more favorites than clips (v1 has no favorites).
    }
    Ok(())
}

fn read_usage(conn: &Connection) -> ContractResult<HistoryUsage> {
    read_schema_usage(conn, true)
}

fn read_schema_usage(conn: &Connection, has_favorites: bool) -> ContractResult<HistoryUsage> {
    let sql = if has_favorites {
        "SELECT count(*),coalesce(sum(payload_bytes),0),(SELECT count(*) FROM favorites) FROM clips"
    } else {
        "SELECT count(*),coalesce(sum(payload_bytes),0),0 FROM clips"
    };
    conn.query_row(sql, [], |r| {
        Ok(HistoryUsage { items: r.get(0)?, payload_bytes: r.get(1)?, favorites: r.get(2)? })
    }).map_err(sql_error)
}

/// A missing or zero-byte main file is a genuinely new target only when the
/// name has no sidecars at all. Leftover WAL/journal/shm files are preserved
/// evidence of an interrupted or unknown owner: never absorb, reset or delete
/// them by creating a fresh database over the scene.
fn ensure_no_leftover_sidecars(path: &Path) -> ContractResult<()> {
    for suffix in ["-wal", "-journal", "-shm"] {
        let mut candidate = path.as_os_str().to_os_string();
        candidate.push(suffix);
        match std::fs::metadata(Path::new(&candidate)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(unavailable()),
        }
    }
    Ok(())
}

/// SQLite's normal read-only WAL opener can create shared-memory files. Freeze
/// the actual Windows files against writes/replacement first; then use SQLite's
/// built-in no-lock VFS with a private WAL index. This is never used for writes.
fn preflight(path: &Path) -> ContractResult<SchemaState> {
    preflight_for(path, false, &|| Ok(()), None)
}

#[cfg(windows)]
fn preflight_for(
    path: &Path, restore_checks: bool, checkpoint: &dyn Fn() -> ContractResult<()>,
    verified_source: Option<&Connection>,
) -> ContractResult<SchemaState> {
    use std::os::windows::fs::OpenOptionsExt;
    fn freeze(path: &Path) -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new().read(true)
            .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ).open(path)
    }
    let _main = freeze(path).map_err(|_| unavailable())?;
    let mut wal_path = path.as_os_str().to_os_string();
    wal_path.push("-wal");
    let wal = match freeze(Path::new(&wal_path)) {
        Ok(file) => Some(file),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err(unavailable()),
    };
    let mut journal_path = path.as_os_str().to_os_string();
    journal_path.push("-journal");
    // A hot rollback journal needs a separately authorized recovery path. Do
    // not ignore it and inspect a possibly half-written main file as immutable.
    match std::fs::metadata(Path::new(&journal_path)) {
        Ok(meta) if meta.len() != 0 => return Err(unavailable()),
        Ok(_) => {},
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
        Err(_) => return Err(unavailable()),
    }
    let has_wal = wal.as_ref().map(|f| f.metadata().map(|m| m.len() > 0))
        .transpose().map_err(|_| unavailable())?.unwrap_or(false);
    let mut uri = tauri::Url::from_file_path(path).map_err(|_| unavailable())?;
    uri.set_query(Some(if has_wal { "mode=ro&vfs=win32-none" } else { "mode=ro&immutable=1" }));
    let conn = Connection::open_with_flags(uri.as_str(), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI).map_err(sql_error)?;
    conn.busy_timeout(Duration::from_millis(250)).map_err(sql_error)?;
    if has_wal { conn.pragma_update(None, "locking_mode", "EXCLUSIVE").map_err(sql_error)?; }
    let state = check_database_for(&conn, restore_checks, checkpoint, verified_source)?;
    // Drop SQLite before the frozen handles; it cannot checkpoint this RO WAL.
    drop(conn);
    Ok(state)
}

#[cfg(not(windows))]
fn preflight_for(_path: &Path, _restore_checks: bool, _checkpoint: &dyn Fn() -> ContractResult<()>, _verified_source: Option<&Connection>) -> ContractResult<SchemaState> {
    // File storage is currently a Windows-only first-iteration interface.
    Err(unavailable())
}

/// Initialization is only for a genuinely new target: a missing or zero-byte
/// file with no sidecars, or an ephemeral in-memory database. An existing
/// non-empty file is never adopted, even when its schema is empty (e.g. after
/// DROP TABLE); logical emptiness is not permission to take over.
enum InitPermit<'p> {
    Memory,
    FreshFile(&'p Path),
    Denied,
}

fn initialize_or_check(conn: &mut Connection, permit: InitPermit<'_>) -> ContractResult<()> {
    initialize_controlled(conn, permit, &|| true, &|| Ok(()))
}

fn initialize_controlled(
    conn: &mut Connection,
    permit: InitPermit<'_>,
    authorize: &dyn Fn() -> bool,
    checkpoint: &dyn Fn() -> ContractResult<()>,
) -> ContractResult<()> {
    search::register(conn)?;
    conn.busy_timeout(Duration::from_millis(250)).map_err(sql_error)?;
    conn.pragma_update(None, "foreign_keys", true).map_err(sql_error)?;
    conn.pragma_update(None, "synchronous", "FULL").map_err(sql_error)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql_error)?;
    // Re-check under the write lock. A preflight result must not authorize DDL
    // against a database another opener initialized in the meantime.
    let state = check_database_for(&tx, false, checkpoint, None)?;
    if state == SchemaState::Empty {
        match permit {
            InitPermit::Denied => return Err(unavailable()),
            InitPermit::Memory => {}
            InitPermit::FreshFile(path) => {
                // Fresh length under the write lock, never the open-time
                // length: a concurrent creator's non-empty file must not be
                // taken over on a stale "it was new" observation.
                match std::fs::metadata(path) {
                    Ok(meta) if meta.is_file() && meta.len() == 0 => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    _ => return Err(unavailable()),
                }
            }
        }
        tx.execute_batch(CLIPS_SQL).map_err(sql_error)?;
        tx.execute_batch(PAYLOADS_SQL).map_err(sql_error)?;
        tx.execute_batch(RECENT_INDEX_SQL).map_err(sql_error)?;
        tx.pragma_update(None, "application_id", APPLICATION_ID).map_err(sql_error)?;
    }
    if matches!(state, SchemaState::Empty | SchemaState::V1) {
        tx.execute_batch(FAVORITES_SQL).map_err(sql_error)?;
    }
    if matches!(
        state,
        SchemaState::Empty | SchemaState::V1 | SchemaState::V2
    ) {
        library::initialize(&tx)?;
    }
    if !matches!(state, SchemaState::V4 | SchemaState::V5 | SchemaState::Current) {
        tx.execute_batch(tags::TAGS_SQL).map_err(sql_error)?;
        tx.execute_batch(tags::INDEX_SQL).map_err(sql_error)?;
        retention::initialize(&tx)?;
    }
    if !matches!(state, SchemaState::V5 | SchemaState::Current) {
        tx.execute_batch(library::PNG_SQL).map_err(sql_error)?;
    }
    if state != SchemaState::Current {
        for (_, sql) in transfer_policy::TABLES {
            tx.execute_batch(sql).map_err(sql_error)?;
        }
        tx.pragma_update(None, "user_version", SCHEMA_VERSION).map_err(sql_error)?;
        // An existing database may still be upgrading as the user exits.
        if state != SchemaState::Empty && !authorize() {
            return Err(unavailable());
        }
    }
    tx.commit().map_err(sql_error)
}

#[cfg(windows)]
fn publish_restored(staged: &Path, target: &Path) -> ContractResult<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
    let source: Vec<u16> = staged.as_os_str().encode_wide().chain([0]).collect();
    let destination: Vec<u16> = target.as_os_str().encode_wide().chain([0]).collect();
    // Both paths live in the same new directory. Omit REPLACE_EXISTING so a
    // competing creator can never lose its file between validation and rename.
    if unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(unavailable());
    }
    Ok(())
}

#[cfg(not(windows))]
fn publish_restored(_staged: &Path, _target: &Path) -> ContractResult<()> {
    Err(unavailable())
}

fn validate_snapshot(snapshot: &Snapshot) -> ContractResult<(Option<String>, i64)> {
    let invalid = || ContractError::invalid_input("invalid history snapshot");
    if !valid_metadata(&snapshot.capture_id, snapshot.captured_at_ms, snapshot.source_process.as_deref(),
        snapshot.source_confidence == SourceConfidence::Owner, &snapshot.omitted_formats)
        || snapshot.payloads.is_empty() || snapshot.payloads.len() > 3 {
        return Err(invalid());
    }
    let mut names = BTreeSet::new();
    let mut total = 0usize;
    let mut text = None;
    for payload in &snapshot.payloads {
        if !names.insert(payload.format_name.as_str()) { return Err(invalid()); }
        let limit = match payload.format_name.as_str() {
            "CF_UNICODETEXT" | "HTML Format" => MAX_TEXT_FORMAT_BYTES,
            "PNG" => MAX_PNG_BYTES,
            _ => return Err(invalid()),
        };
        if payload.data.len() > limit { return Err(invalid()); }
        total = total.checked_add(payload.data.len()).ok_or_else(invalid)?;
        match payload.format_name.as_str() {
            "CF_UNICODETEXT" => {
                if payload.data.len() % 2 != 0 { return Err(invalid()); }
                let mut units = Vec::with_capacity(payload.data.len() / 2);
                let mut terminated = false;
                for pair in payload.data.chunks_exact(2) {
                    let unit = u16::from_le_bytes([pair[0],pair[1]]);
                    if unit == 0 { terminated = true; break; }
                    units.push(unit);
                }
                if !terminated { return Err(invalid()); }
                text = Some(String::from_utf16(&units).map_err(|_| invalid())?);
            }
            "PNG" if !payload.data.starts_with(b"\x89PNG\r\n\x1a\n") => return Err(invalid()),
            _ => {}
        }
    }
    if total > MAX_PAYLOAD_TOTAL_BYTES { return Err(invalid()); }
    Ok((text, total as i64))
}

impl Store {
    /// Existing files are inspected read-only before changing journal mode or
    /// starting a write transaction. Opening failure never deletes/rebuilds them.
    pub fn open(path: &Path) -> ContractResult<Self> {
        Self::open_controlled(path, || Ok(()), &|| true)
    }

    pub(crate) fn open_controlled(
        path: &Path,
        checking: impl FnOnce() -> ContractResult<()>,
        authorize: &dyn Fn() -> bool,
    ) -> ContractResult<Self> {
        Self::open_while(path, checking, authorize, &|| Ok(()))
    }

    pub(crate) fn open_while(
        path: &Path,
        checking: impl FnOnce() -> ContractResult<()>,
        authorize: &dyn Fn() -> bool,
        checkpoint: &dyn Fn() -> ContractResult<()>,
    ) -> ContractResult<Self> {
        if !path.is_absolute() { return Err(ContractError::invalid_input("history path must be absolute")); }
        let permit = match std::fs::metadata(path) {
            Ok(meta) if meta.is_file() => {
                if meta.len() == 0 {
                    // A zero-byte main file may initialize only as a truly new
                    // target; same-name sidecars mark an interrupted owner's scene.
                    ensure_no_leftover_sidecars(path)?;
                    if preflight(path)? != SchemaState::Empty {
                        return Err(unavailable());
                    }
                    InitPermit::FreshFile(path)
                } else {
                    // An existing non-empty target must already be ours at the
                    // read-only stage: an unknown or schema-less database (even
                    // one whose WAL holds the DROP) is rejected before any RW
                    // connection, which would checkpoint its WAL on close and
                    // rewrite the very scene we are refusing to adopt.
                    checking()?;
                    if preflight_for(path, false, checkpoint, None)? == SchemaState::Empty || !authorize() {
                        return Err(unavailable());
                    }
                    InitPermit::Denied
                }
            }
            Ok(_) => return Err(unavailable()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                ensure_no_leftover_sidecars(path)?;
                InitPermit::FreshFile(path)
            }
            Err(_) => return Err(unavailable()),
        };
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE).map_err(sql_error)?;
        initialize_controlled(&mut conn, permit, authorize, checkpoint)?;
        let journal: String = conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0)).map_err(sql_error)?;
        if !journal.eq_ignore_ascii_case("wal") { return Err(unavailable()); }
        retention::startup(&mut conn, authorize)?;
        Ok(Self::from_connection(conn))
    }

    /// Explicitly ephemeral storage for rule tests; it never resolves a user path.
    pub fn open_in_memory() -> ContractResult<Self> {
        let mut conn = Connection::open_in_memory().map_err(sql_error)?;
        initialize_or_check(&mut conn, InitPermit::Memory)?;
        Ok(Self::from_connection(conn))
    }

    fn from_connection(conn: Connection) -> Self {
        Self {
            conn,
            pending_retention: None,
            _owner: PhantomData,
            #[cfg(test)]
            limits: (MAX_HISTORY_ITEMS as i64, MAX_HISTORY_PAYLOAD_BYTES as i64),
        }
    }

    pub fn insert(&mut self, snapshot: &Snapshot) -> ContractResult<InsertResult> {
        self.insert_capture(snapshot, false)
    }

    pub(crate) fn insert_capture(
        &mut self,
        snapshot: &Snapshot,
        favorite: bool,
    ) -> ContractResult<InsertResult> {
        self.insert_with(snapshot, favorite, |_, _| Ok(()))
    }

    fn insert_with(
        &mut self,
        snapshot: &Snapshot,
        favorite: bool,
        after_insert: impl FnOnce(&rusqlite::Transaction<'_>, i64) -> ContractResult<()>,
    ) -> ContractResult<InsertResult> {
        let (text, bytes) = validate_snapshot(snapshot)?;
        let preview = text.as_deref().unwrap_or("").chars().take(MAX_PREVIEW_SCALARS).collect::<String>();
        let omitted = serde_json::to_string(&snapshot.omitted_formats).map_err(|_| unavailable())?;
        #[cfg(not(test))]
        let limits = (MAX_HISTORY_ITEMS as i64, MAX_HISTORY_PAYLOAD_BYTES as i64);
        #[cfg(test)]
        let limits = self.limits;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql_error)?;
        let existing: Option<i64> = tx.query_row("SELECT id FROM clips WHERE capture_id=?1", [&snapshot.capture_id], |r| r.get(0))
            .optional().map_err(sql_error)?;
        let usage = read_usage(&tx)?;
        if let Some(clip_id) = existing {
            tx.commit().map_err(sql_error)?;
            return Ok(InsertResult {
                clip_id,
                inserted: false,
                usage,
                pruned_ids: Vec::new(),
            });
        }
        let (usage, pruned_ids) = retention::before_insert(&tx, &usage, snapshot.captured_at_ms, bytes)?;
        if usage.items >= limits.0 || usage.payload_bytes.checked_add(bytes).filter(|sum| *sum <= limits.1).is_none() {
            return Err(ContractError::new(ErrorCode::CapacityExceeded, "history capacity reached"));
        }
        let source = match snapshot.source_confidence { SourceConfidence::Owner => "owner", SourceConfidence::Unknown => "unknown" };
        tx.execute("INSERT INTO clips(capture_id,captured_at_ms,text_full,preview,source_process,source_confidence,omitted_formats_json,payload_bytes)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![snapshot.capture_id,snapshot.captured_at_ms,text,preview,snapshot.source_process,source,omitted,bytes]).map_err(sql_error)?;
        let clip_id = tx.last_insert_rowid();
        for payload in &snapshot.payloads {
            tx.execute("INSERT INTO payloads(clip_id,format_name,encoding_version,byte_size,data) VALUES (?1,?2,1,?3,?4)",
                params![clip_id,payload.format_name,payload.data.len() as i64,payload.data]).map_err(sql_error)?;
        }
        if favorite {
            tx.execute(
                "INSERT INTO favorites(clip_id,favorited_at_ms) VALUES(?1,?2)",
                params![clip_id, snapshot.captured_at_ms],
            )
            .map_err(sql_error)?;
        }
        after_insert(&tx, clip_id)?;
        let usage = read_usage(&tx)?;
        tx.commit().map_err(sql_error)?;
        Ok(InsertResult {
            clip_id,
            inserted: true,
            usage,
            pruned_ids,
        })
    }

    pub fn usage(&self) -> ContractResult<HistoryUsage> { read_usage(&self.conn) }

    #[cfg(feature="test-fixtures")]
    pub fn set_test_commit_fault(&mut self,enabled:bool)->ContractResult<()> {
        self.conn.execute_batch(if enabled{"CREATE TABLE runtime_fault(parent_id INTEGER REFERENCES clips(id) DEFERRABLE INITIALLY DEFERRED); CREATE TRIGGER runtime_fault_insert AFTER INSERT ON clips BEGIN INSERT INTO runtime_fault VALUES(-1); END;"}else{"DROP TRIGGER IF EXISTS runtime_fault_insert; DROP TABLE IF EXISTS runtime_fault;"}).map_err(sql_error)
    }

    /// E06 recent summaries; BLOBs never cross this listing boundary.
    pub fn list_recent(&self,request:&crate::contracts::ListClipsRequest)->ContractResult<crate::contracts::ListClipsResult>{
        self.search_recent(request, &search::Filters::default())
    }

    /// Internal full record retrieval. This is not a WebView command or DTO;
    /// E08 will provide bounded summaries and text chunks for the UI.
    pub fn get(&self, clip_id: i64) -> ContractResult<Option<StoredClip>> {
        if clip_id <= 0 { return Err(ContractError::invalid_input("invalid history id")); }
        let tx = self.conn.unchecked_transaction().map_err(sql_error)?;
        let record = tx.query_row("SELECT capture_id,captured_at_ms,text_full,preview,source_process,source_confidence,omitted_formats_json,payload_bytes
            FROM clips WHERE id=?1", [clip_id], |r| {
            Ok((r.get::<_, String>(0)?,r.get::<_, i64>(1)?,r.get::<_, Option<String>>(2)?,r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,r.get::<_, String>(5)?,r.get::<_, String>(6)?,r.get::<_, i64>(7)?))
        }).optional().map_err(sql_error)?;
        let Some((capture_id,captured_at_ms,text_full,preview,source_process,confidence,omitted,payload_bytes)) = record else { return Ok(None); };
        let source_confidence = match confidence.as_str() {
            "owner" => SourceConfidence::Owner, "unknown" => SourceConfidence::Unknown, _ => return Err(unavailable()),
        };
        let omitted_formats = serde_json::from_str(&omitted).map_err(|_| unavailable())?;
        let payloads = {
            let mut statement = tx.prepare("SELECT format_name,data FROM payloads WHERE clip_id=?1 ORDER BY format_name").map_err(sql_error)?;
            let rows = statement.query_map([clip_id], |r| Ok(Payload { format_name: r.get(0)?, data: r.get(1)? })).map_err(sql_error)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(sql_error)?
        };
        let unicode = payloads.iter().find(|p| p.format_name == "CF_UNICODETEXT");
        check_text(text_full.as_deref(), &preview, unicode.map(|p| p.data.as_slice()))?;
        tx.commit().map_err(sql_error)?;
        Ok(Some(StoredClip { clip_id, snapshot: Snapshot { capture_id,captured_at_ms,source_process,source_confidence,omitted_formats,payloads },text_full,preview,payload_bytes }))
    }

    pub(crate) fn stored_unicode_text(&self, clip_id: i64) -> ContractResult<Option<String>> {
        let mut statement = text_statement(&self.conn, true)?;
        let mut rows = statement.query([clip_id]).map_err(sql_error)?;
        let row = rows.next().map_err(sql_error)?
            .ok_or_else(|| ContractError::new(ErrorCode::NotFound, "clip text not found"))?;
        Ok(checked_row(row)?.map(|part| part.text.to_owned()))
    }

    pub(crate) fn editor_paste_text(&self, clip_id: i64) -> ContractResult<String> {
        self.stored_unicode_text(clip_id)?
            .filter(|text| !text.is_empty())
            .ok_or_else(|| ContractError::invalid_input("clip has no nonempty Unicode text"))
    }

    pub fn get_merged_utf16_text(&self, clip_ids: &[i64]) -> Result<Vec<u8>, MergedTextError> {
        self.get_merged_utf16_text_with(clip_ids, |_, _| Ok(None))
    }

    pub(crate) fn get_automatic_cleaning_metadata(
        &self, id: i64, include_html: bool,
    ) -> ContractResult<AutomaticCleaningMetadata> {
        let sql = format!(
            "SELECT CASE WHEN c.source_confidence='owner' THEN c.source_process END,
                    h.clip_id IS NOT NULL,
                    CASE WHEN ?2 AND length(h.data) <= {MAX_TEXT_FORMAT_BYTES} THEN h.data END
             FROM clips c LEFT JOIN payloads h ON h.clip_id=c.id AND h.format_name='HTML Format'
             WHERE c.id=?1"
        );
        self.conn.query_row(&sql, params![id, include_html], |row| {
            Ok(AutomaticCleaningMetadata {
                source: row.get(0)?,
                has_html: row.get(1)?,
                html: row.get(2)?,
            })
        }).map_err(sql_error)
    }

    pub(crate) fn get_merged_utf16_text_with(
        &self,
        clip_ids: &[i64],
        mut transform: impl FnMut(i64, &str) -> ContractResult<Option<String>>,
    ) -> Result<Vec<u8>, MergedTextError> {
        use MergedTextError::{InvalidInput, NotFound, Storage, Transform};
        const SEPARATOR: [u8; 8] = [b'\r', 0, b'\n', 0, b'\r', 0, b'\n', 0];
        if !(MIN_MERGE_CLIP_IDS..=MAX_MERGE_CLIP_IDS).contains(&clip_ids.len()) {
            return Err(InvalidInput);
        }
        let sql = |error| Storage(sql_error(error));
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let mut parts = Vec::with_capacity(clip_ids.len());
        let mut total = (clip_ids.len() - 1) * SEPARATOR.len() + 2;
        let mut changed = false;
        {
            let mut statement = text_statement(&tx, true).map_err(Storage)?;
            for &id in clip_ids {
                let mut rows = statement.query([id]).map_err(sql)?;
                let row = rows.next().map_err(sql)?.ok_or(NotFound(id))?;
                let part = checked_row(row).map_err(|_| InvalidInput)?.ok_or(InvalidInput)?;
                let transformed = transform(id, part.text).map_err(Transform)?;
                changed |= transformed.is_some();
                let body = match transformed {
                    Some(text) => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                    None => part.utf16.to_vec(),
                };
                total += body.len();
                if total > MAX_TEXT_FORMAT_BYTES {
                    return Err(if changed {
                        Transform(ContractError::new(ErrorCode::CleaningFailed, "cleaned merge exceeds clipboard limit"))
                    } else {
                        InvalidInput
                    });
                }
                parts.push(body);
            }
        }
        tx.commit().map_err(sql)?;
        let mut data = Vec::with_capacity(total);
        for (index, part) in parts.into_iter().enumerate() {
            if index != 0 { data.extend_from_slice(&SEPARATOR); }
            data.extend(part);
        }
        data.extend_from_slice(&[0, 0]);
        let payload = Payload { format_name: "CF_UNICODETEXT".into(), data };
        crate::clipboard::capture::validate_payloads(std::slice::from_ref(&payload)).map_err(|_| InvalidInput)?;
        Ok(payload.data)
    }

    pub(crate) fn get_png(&self, clip_id: i64) -> ContractResult<Vec<u8>> {
        let data: Option<Option<Vec<u8>>> = self.conn.query_row(
            "SELECT CASE WHEN length(p.data) <= ?2 THEN p.data END
             FROM clips c LEFT JOIN payloads p ON c.id = p.clip_id AND p.format_name = 'PNG'
             WHERE c.id = ?1",
            params![clip_id, MAX_PNG_BYTES as i64],
            |row| row.get(0),
        ).optional().map_err(sql_error)?;
        data.ok_or_else(|| ContractError::new(ErrorCode::NotFound, "clip not found"))?
            .ok_or_else(|| ContractError::invalid_input("clip has no PNG within the storage limit"))
    }

    /// E08.2 bounded UTF-8 text frames over text_full; raw payloads never cross
    /// this boundary.
    pub fn get_clip_text(&self, request: &crate::contracts::GetClipTextRequest) -> ContractResult<crate::contracts::GetClipTextResult> {
        use crate::contracts::{parse_get_clip_text_request,parse_get_clip_text_result,GetClipTextResult,MAX_TEXT_FRAME_BYTES,positive_id_as_i64};
        let request=parse_get_clip_text_request(&serde_json::json!({"request_id":request.request_id,"clip_id":request.clip_id,"offset":request.offset}))?;
        // A present row without Unicode text is zero-length, never derived from HTML/PNG.
        let full=self.stored_unicode_text(positive_id_as_i64(&request.clip_id))?.unwrap_or_default();
        if request.offset>full.len() as i64||!full.is_char_boundary(request.offset as usize){
            return Err(ContractError::invalid_input("clip text offset is invalid"));
        }
        let start=request.offset as usize;
        let mut end=usize::min(start.saturating_add(MAX_TEXT_FRAME_BYTES),full.len());
        while !full.is_char_boundary(end){end-=1;}
        let result=GetClipTextResult{
            request_id:request.request_id.clone(),
            clip_id:request.clip_id.clone(),
            text:full[start..end].to_string(),
            next_offset:if end==full.len(){None}else{Some(i64::try_from(end).map_err(|_|unavailable())?)},
        };
        parse_get_clip_text_result(&serde_json::to_value(&result).map_err(|_|unavailable())?,&request).map_err(|_|unavailable())
    }

    pub fn set_favorite(&mut self, clip_id: i64, favorited: bool, now_ms: i64) -> ContractResult<(bool, HistoryUsage)> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql_error)?;
        if clip_id <= 0 { return Err(ContractError::invalid_input("invalid history id")); }
        if now_ms < 0 { return Err(ContractError::invalid_input("invalid favorite timestamp")); }
        let exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM clips WHERE id=?1)", [clip_id], |r| r.get(0)).map_err(sql_error)?;
        if !exists { return Err(ContractError::new(ErrorCode::NotFound, "clip not found")); }
        let changed = if favorited {
            tx.execute("INSERT OR IGNORE INTO favorites VALUES (?1,?2)", params![clip_id, now_ms])
        } else {
            tx.execute("DELETE FROM favorites WHERE clip_id=?1", [clip_id])
        }.map_err(sql_error)? != 0;
        let usage = read_usage(&tx)?;
        tx.commit().map_err(sql_error)?;
        Ok((changed, usage))
    }

    pub fn clear_history(&mut self) -> ContractResult<(u64, HistoryUsage)> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql_error)?;
        let deleted = tx.execute("DELETE FROM clips WHERE id NOT IN (SELECT clip_id FROM favorites)", []).map_err(sql_error)?;
        let usage = read_usage(&tx)?;
        tx.commit().map_err(sql_error)?;
        Ok((deleted as u64, usage))
    }
    /// One transaction pins the checked WAL snapshot throughout a logical copy.
    /// Pair and pending transfer rows never reach the output, even on failure.
    pub fn backup_to(&self, path: &Path) -> ContractResult<()> {
        self.backup_while(path, &|| Ok(()))
    }

    pub(crate) fn backup_while(
        &self, path: &Path, checkpoint: &dyn Fn() -> ContractResult<()>,
    ) -> ContractResult<()> {
        if std::fs::symlink_metadata(path).is_ok() { return Err(ContractError::invalid_input("backup target already exists")); }
        ensure_no_leftover_sidecars(path)?;
        // A successful backup must satisfy the stricter offline restore contract.
        // Reject an already damaged live library before creating the output.
        let snapshot = self.conn.unchecked_transaction().map_err(sql_error)?;
        if check_database_for(&snapshot, true, checkpoint, None)? != SchemaState::Current { return Err(unavailable()); }
        checkpoint()?;
        transfer_backup::backup(&snapshot, path, checkpoint)
    }
    /// Offline restore only: refuse unknown input before creating the destination.
    /// Keep a Windows read lease throughout validation/copy so the backup cannot change.
    pub fn restore_to_new_directory(source: &Path, directory: &Path) -> ContractResult<()> {
        if !source.is_absolute() || !directory.is_absolute() {
            return Err(ContractError::invalid_input("restore requires a new absolute directory"));
        }
        #[cfg(windows)]
        let _lease = { use std::os::windows::fs::OpenOptionsExt; std::fs::OpenOptions::new().read(true).share_mode(1).open(source).map_err(|_|unavailable())? };
        ensure_no_leftover_sidecars(source)?;
        // The Windows read lease pins the main file and all sidecars were
        // refused. Validate the same immutable connection used by the copy.
        #[cfg(not(windows))]
        preflight(source)?;
        let mut uri = tauri::Url::from_file_path(source).map_err(|_| unavailable())?;
        uri.set_query(Some("mode=ro&immutable=1"));
        let conn = Connection::open_with_flags(uri.as_str(), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)
            .map_err(sql_error)?;
        let source_state = check_database_for(&conn, true, &|| Ok(()), None)?;
        if source_state == SchemaState::Empty { return Err(unavailable()); }
        #[cfg(windows)]
        let _destination = crate::host_activation::profile::create_restore_directory(directory)
            .map_err(|_| unavailable())?;
        #[cfg(not(windows))]
        std::fs::create_dir(directory).map_err(|_|unavailable())?;
        // Never expose a runnable history file with the source's automation
        // still armed, even if migration or validation is interrupted.
        let staged = directory.join("restoring.sqlite3");
        if source_state == SchemaState::Current {
            // Also sanitize an offline restore of a live database, not only
            // backups produced by this version.
            transfer_backup::copy_snapshot(&conn, &staged)?;
        } else {
            conn.execute("VACUUM INTO ?1", [staged.to_str().ok_or_else(unavailable)?])
                .map_err(sql_error)?;
        }
        let mut restored = Connection::open_with_flags(&staged, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(sql_error)?;
        initialize_or_check(&mut restored, InitPermit::Denied)?;
        if restored
            .execute(
                "UPDATE retention SET enabled=0,double_copy=0 WHERE id=1",
                [],
            )
            .map_err(sql_error)?
            != 1
        {
            return Err(unavailable());
        }
        restored.close().map_err(|(_, error)| sql_error(error))?;
        ensure_no_leftover_sidecars(&staged)?;
        if preflight(&staged)? != SchemaState::Current {
            return Err(unavailable());
        }
        let target = directory.join("history.sqlite3");
        ensure_no_leftover_sidecars(&target)?;
        publish_restored(&staged, &target)
    }

    pub fn delete(&mut self, clip_id: i64) -> ContractResult<bool> {
        if clip_id <= 0 { return Err(ContractError::invalid_input("invalid history id")); }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql_error)?;
        let favorited: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM favorites WHERE clip_id=?1)", [clip_id], |r| r.get(0)).map_err(sql_error)?;
        if favorited {
            return Err(ContractError::invalid_input("clip is favorited; unfavorite before deleting"));
        }
        let deleted = tx.execute("DELETE FROM clips WHERE id=?1", [clip_id]).map_err(sql_error)? > 0;
        tx.commit().map_err(sql_error)?;
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str) -> Snapshot {
        Snapshot {
            capture_id: id.into(), captured_at_ms: 1,
            source_process: None, source_confidence: SourceConfidence::Unknown,
            omitted_formats: vec![],
            payloads: vec![
                Payload { format_name: "CF_UNICODETEXT".into(), data: vec![65,0,0,0] },
                Payload { format_name: "HTML Format".into(), data: b"<b>A</b>".to_vec() },
            ],
        }
    }

    fn merged_entry(store: &mut Store, name: &str, format: &str, data: Vec<u8>) -> i64 {
        let mut entry = sample(name);
        entry.payloads = vec![Payload { format_name: format.into(), data }];
        store.insert(&entry).unwrap().clip_id
    }

    fn utf16(text: &str) -> Vec<u8> {
        text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn merged_text_reads_unicode_only_in_requested_order_and_keeps_empty_slots() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store.insert(&sample("first")).unwrap().clip_id;
        let empty = merged_entry(&mut store, "empty", "CF_UNICODETEXT", utf16(""));
        let mut padded = utf16("B\n😀");
        padded.extend([7, 8, 0, 216]);
        let b = merged_entry(&mut store, "last", "CF_UNICODETEXT", padded);
        let png = merged_entry(&mut store, "png", "PNG", b"\x89PNG\r\n\x1a\n".to_vec());
        let html = merged_entry(&mut store, "html", "HTML Format", b"<p>x</p>".to_vec());
        assert_eq!(store.get_merged_utf16_text(&[b, empty, a]).unwrap(), utf16("B\n😀\r\n\r\n\r\n\r\nA"));
        assert!(matches!(store.get_merged_utf16_text(&[a, 99, 98]), Err(MergedTextError::NotFound(99))));
        for unsupported in [png, html] {
            assert!(matches!(store.get_merged_utf16_text(&[a, unsupported]), Err(MergedTextError::InvalidInput)));
        }
        assert!(store.conn.is_autocommit());
    }

    #[test]
    fn merged_text_rejects_malformed_unicode_and_enforces_exact_byte_limit() {
        let mut store = Store::open_in_memory().unwrap();
        let a = merged_entry(&mut store, "limit", "CF_UNICODETEXT", utf16(&"x".repeat((MAX_TEXT_FORMAT_BYTES - 10) / 2)));
        let b = merged_entry(&mut store, "second", "CF_UNICODETEXT", utf16(""));
        let exact = store.get_merged_utf16_text(&[a, b]).unwrap();
        assert_eq!(exact.len(), MAX_TEXT_FORMAT_BYTES);
        assert_eq!(&exact[exact.len() - 10..], utf16("\r\n\r\n"));
        for malformed in [utf16("x"), vec![0], vec![b'A', 0], vec![0, 216, 0, 0], vec![0; MAX_TEXT_FORMAT_BYTES + 2]] {
            store.conn.execute("UPDATE payloads SET byte_size = ?1, data = ?2 WHERE clip_id = ?3",
                params![malformed.len() as i64, malformed, b]).unwrap();
            assert!(matches!(store.get_merged_utf16_text(&[a, b]), Err(MergedTextError::InvalidInput)));
        }
        assert!(store.conn.is_autocommit());
    }

    fn assert_empty_and_consistent(store: &Store) {
        assert_eq!(store.usage().unwrap(), HistoryUsage { items: 0, payload_bytes: 0, favorites: 0 });
        assert_eq!(store.conn.query_row("SELECT count(*) FROM payloads", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert!(!store.conn.prepare("PRAGMA foreign_key_check").unwrap().exists([]).unwrap());
        assert_eq!(store.conn.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
    }

    #[test]
    fn sqlite_failures_after_metadata_before_second_payload_and_at_commit_roll_back_everything() {
        for fault in ["metadata", "second-payload", "commit"] {
            let mut store = Store::open_in_memory().unwrap();
            // These fixtures fail at real SQLite statement/COMMIT boundaries.
            // RAISE(FAIL) intentionally leaves a statement's earlier changes,
            // so only rollback of our enclosing transaction prevents a half row.
            let sql = match fault {
                "metadata" => "CREATE TRIGGER fail_insert AFTER INSERT ON clips BEGIN SELECT RAISE(FAIL,'private-sentinel'); END;",
                "second-payload" => "CREATE TRIGGER fail_insert BEFORE INSERT ON payloads WHEN NEW.format_name='HTML Format' BEGIN SELECT RAISE(FAIL,'private-sentinel'); END;",
                _ => "CREATE TABLE deferred_child(parent_id INTEGER REFERENCES clips(id) DEFERRABLE INITIALLY DEFERRED);
                    CREATE TRIGGER fail_insert AFTER INSERT ON clips BEGIN INSERT INTO deferred_child VALUES(-1); END;",
            };
            store.conn.execute_batch(sql).unwrap();
            let error = store.insert(&sample("fails")).unwrap_err();
            assert_eq!(error.code, ErrorCode::StorageUnavailable, "{fault}");
            assert!(!error.to_json().contains("private-sentinel"));
            assert!(store.conn.is_autocommit(), "{fault} left an open transaction");
            assert_empty_and_consistent(&store);
            if fault == "commit" {
                assert_eq!(store.conn.query_row("SELECT count(*) FROM deferred_child", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
            }
            store.conn.execute_batch("DROP TRIGGER fail_insert").unwrap();
            assert!(store.insert(&sample("fails")).unwrap().inserted, "retry after {fault}");
        }
    }

    #[test]
    fn capacity_boundaries_and_idempotent_retry_at_full_capacity() {
        let mut store = Store::open_in_memory().unwrap();
        let bytes = sample("a").payloads.iter().map(|p| p.data.len() as i64).sum::<i64>();
        store.limits = (2, bytes * 2);
        let first = store.insert(&sample("a")).unwrap();
        let second = store.insert(&sample("b")).unwrap();
        assert_eq!(second.usage, HistoryUsage { items: 2, payload_bytes: bytes * 2, favorites: 0 });
        assert_eq!(store.insert(&sample("c")).unwrap_err().code, ErrorCode::CapacityExceeded);
        let retry = store.insert(&sample("a")).unwrap();
        assert!(!retry.inserted);
        assert_eq!(retry.clip_id, first.clip_id);
        assert_eq!(retry.usage, second.usage);
        assert!(store.delete(first.clip_id).unwrap());
        assert!(store.insert(&sample("c")).unwrap().inserted);
        // Separate byte pressure from item pressure, including one byte short.
        let mut bytes_only = Store::open_in_memory().unwrap();
        bytes_only.limits = (100, bytes * 2 - 1);
        bytes_only.insert(&sample("a")).unwrap();
        assert_eq!(bytes_only.insert(&sample("b")).unwrap_err().code, ErrorCode::CapacityExceeded);
        assert_eq!(bytes_only.usage().unwrap(), first.usage);
        let mut items_only = Store::open_in_memory().unwrap();
        items_only.limits = (1, i64::MAX);
        items_only.insert(&sample("a")).unwrap();
        assert_eq!(items_only.insert(&sample("b")).unwrap_err().code, ErrorCode::CapacityExceeded);
    }

    #[test]
    fn png_lookup_returns_the_registered_payload_by_id_and_distinguishes_deletion() {
        let mut store = Store::open_in_memory().unwrap();
        let plain = store.insert(&sample("plain")).unwrap().clip_id;
        let mut mixed = sample("mixed");
        let png = crate::png_clip::sample_png(2, 1);
        mixed.payloads.push(Payload { format_name: "PNG".into(), data: png.clone() });
        let mixed_id = store.insert(&mixed).unwrap().clip_id;
        assert_eq!(store.get_png(mixed_id).unwrap(), png);
        assert_eq!(store.get_png(plain).unwrap_err().code, ErrorCode::InvalidInput);
        assert!(store.delete(mixed_id).unwrap());
        assert_eq!(store.get_png(mixed_id).unwrap_err().code, ErrorCode::NotFound);
    }

    #[test]
    fn connection_settings_and_schema_constraints_are_effective() {
        let mut store = Store::open_in_memory().unwrap();
        for (name, value) in [("foreign_keys",1), ("synchronous",2), ("busy_timeout",250), ("user_version",SCHEMA_VERSION), ("application_id",APPLICATION_ID)] {
            assert_eq!(store.conn.pragma_query_value(None, name, |r| r.get::<_, i64>(0)).unwrap(), value, "{name}");
        }
        let result = store.insert(&sample("constraints")).unwrap();
        assert!(store.conn.execute("UPDATE payloads SET byte_size=0 WHERE clip_id=?1", [result.clip_id]).is_err());
        assert!(store.conn.execute("UPDATE payloads SET encoding_version=2 WHERE clip_id=?1", [result.clip_id]).is_err());
        assert!(store.conn.execute("INSERT INTO payloads VALUES (-1,'PNG',1,0,x'')", []).is_err());
        assert!(store.conn.execute("INSERT INTO payloads SELECT * FROM payloads", []).is_err());
        assert!(store.delete(result.clip_id).unwrap());
        assert_empty_and_consistent(&store);
    }

    #[test]
    fn initialization_rechecks_schema_under_the_write_lock() {
        let mut conn = Connection::open_in_memory().unwrap();
        assert!(check_database(&conn).unwrap() == SchemaState::Empty);
        conn.execute_batch("CREATE TABLE another_owner(value TEXT)").unwrap();
        assert_eq!(initialize_or_check(&mut conn, InitPermit::Memory).unwrap_err().code, ErrorCode::StorageUnavailable);
        assert_eq!(conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert!(!conn.table_exists(None, "clips").unwrap());
        assert!(conn.table_exists(None, "another_owner").unwrap());
    }

    #[test]
    fn schema_less_nonempty_file_is_denied_initialization() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE unrelated(secret TEXT); INSERT INTO unrelated VALUES ('sentinel'); DROP TABLE unrelated;").unwrap();
        assert!(check_database(&conn).unwrap() == SchemaState::Empty);
        let deny = initialize_or_check(&mut conn, InitPermit::Denied).unwrap_err();
        assert_eq!(deny.code, ErrorCode::StorageUnavailable);
        assert_eq!(conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert!(!conn.table_exists(None, "clips").unwrap());
    }
}
