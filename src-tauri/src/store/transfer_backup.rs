//! Copy logical rows from a pinned source snapshot. A physical database copy
//! followed by DELETE could expose queued bodies in the journal or free pages.
use super::{ensure_no_leftover_sidecars, schema_sql, sql_error, unavailable, ContractResult, SchemaState, APPLICATION_ID, SCHEMA_VERSION};
use rusqlite::{params_from_iter, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::{fs::OpenOptions, path::Path, time::Duration};

#[cfg(windows)]
fn pin_output_directory(path: &Path) -> ContractResult<std::fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    // Keep the directory pinned while SQLite opens the output and creates
    // its rollback journal. A junction must never redirect a backup.
    let directory = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path.parent().ok_or_else(unavailable)?)
        .map_err(|_| unavailable())?;
    let meta = directory.metadata().map_err(|_| unavailable())?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(unavailable());
    }
    Ok(directory)
}

pub(super) fn copy_snapshot(source: &Connection, path: &Path, file: &std::fs::File) -> ContractResult<()> {
    #[cfg(windows)]
    let _parent = pin_output_directory(path)?;
    copy_rows(source, path, file, &|| Ok(()))
}

#[cfg(not(windows))]
pub(super) fn backup(
    _source: &Connection, _path: &Path, _checkpoint: &dyn Fn() -> ContractResult<()>,
) -> ContractResult<()> {
    Err(unavailable())
}

#[cfg(windows)]
mod publication {
    use super::{unavailable, ContractResult, Path};
    use super::super::{ContractError, ErrorCode};
    use std::{fs::File, mem::{offset_of, size_of}, os::windows::{
        ffi::OsStrExt, io::AsRawHandle,
    }};
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, FileRenameInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx, SetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ID_INFO, FILE_RENAME_INFO,
    };

    pub(super) fn pending() -> ContractError {
        ContractError::new(ErrorCode::StorageUnavailable,
            "backup incomplete; check the backup directory for a .pending file")
    }

    pub(super) fn identity(file: &File) -> ContractResult<(u64, [u8; 16])> {
        let mut id = FILE_ID_INFO::default();
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.nNumberOfLinks != 1 || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), FileIdInfo,
                (&mut id as *mut FILE_ID_INFO).cast(), size_of::<FILE_ID_INFO>() as u32) } == 0
            || id.FileId.Identifier == [0; 16] {
            return Err(pending());
        }
        Ok((id.VolumeSerialNumber, id.FileId.Identifier))
    }

    pub(super) fn publish(file: &File, target: &Path) -> ContractResult<()> {
        let name: Vec<u16> = target.as_os_str().encode_wide().collect();
        if !target.is_absolute() || name.len() > 32767 { return Err(unavailable()); }
        // Native alignment and room for the variable-length FileName. A zero
        // ReplaceIfExists flag refuses a competing creator at publication.
        let length = name.len() * 2;
        let size = size_of::<FILE_RENAME_INFO>() + length;
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let raw = storage.as_mut_ptr().cast::<u8>();
        let ok = unsafe {
            (*raw.cast::<FILE_RENAME_INFO>()).FileNameLength = length as u32;
            std::ptr::copy_nonoverlapping(name.as_ptr(),
                raw.add(offset_of!(FILE_RENAME_INFO, FileName)).cast::<u16>(), name.len());
            SetFileInformationByHandle(file.as_raw_handle(), FileRenameInfo, raw.cast(), size as u32)
        };
        if ok == 0 { return Err(unavailable()); }
        Ok(())
    }
}

#[cfg(windows)]
pub(super) fn publish_restored(
    staged: &Path, target: &Path, lease: std::fs::File, before_publish: impl FnOnce(),
) -> ContractResult<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    };
    let id = |file: &std::fs::File| publication::identity(file).map_err(|_| unavailable());
    let original = id(&lease)?;
    let freeze = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(staged).map_err(|_| unavailable())?;
    if id(&freeze)? != original || super::preflight(staged)? != SchemaState::Current {
        return Err(unavailable());
    }
    // SQLite cannot share a DELETE handle. Overlap read guards across
    // that transition, then publish by handle only if the file ID matches.
    let guard = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(staged).map_err(|_| unavailable())?;
    drop(freeze);
    drop(lease);
    before_publish();
    let exclusive = OpenOptions::new().access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(staged).map_err(|_| unavailable())?;
    if id(&exclusive)? != original { return Err(unavailable()); }
    drop(guard);
    ensure_no_leftover_sidecars(staged)?;
    ensure_no_leftover_sidecars(target)?;
    publication::publish(&exclusive, target)
}

#[cfg(windows)]
pub(super) fn restore_lease(path: &Path) -> ContractResult<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path).map_err(|_| unavailable())
}

#[cfg(windows)]
pub(super) fn backup(
    source: &Connection, path: &Path, checkpoint: &dyn Fn() -> ContractResult<()>,
) -> ContractResult<()> {
    use publication::{identity, pending, publish};
    use std::{mem::size_of, os::windows::{fs::OpenOptionsExt, io::AsRawHandle}};
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_DISPOSITION_INFO,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    };

    let _parent = pin_output_directory(path)?;
    let stage = path.with_file_name(format!("history-{}.pending", uuid::Uuid::new_v4()));
    let file = create(&stage)?;
    // Keep a handle to the original identity across the transition between
    // SQLite's write, frozen read and exclusive publish/cleanup handles.
    let owner = OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(&stage).map_err(|_| pending())?;
    let result = copy_rows(source, &stage, &file, checkpoint);
    drop(file);
    let mut read_guard = None;
    let result = result.and_then(|()| {
        // Refuse an already-open writer. Keep the same file pinned against
        // replacement and writes throughout SQLite's readback.
        let freeze = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(&stage).map_err(|_| unavailable())?;
        if identity(&owner)? != identity(&freeze)? { return Err(pending()); }
        if super::preflight_for(&stage, true, checkpoint, Some(source))? != SchemaState::Current {
            return Err(unavailable());
        }
        // A DELETE handle needs delete sharing. Acquire the next write
        // exclusion before dropping the previous one. Renames can now
        // compete, so publication must still verify the original file ID.
        read_guard = Some(OpenOptions::new().read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(&stage).map_err(|_| unavailable())?);
        drop(freeze);
        checkpoint()?;
        ensure_no_leftover_sidecars(path)
    });
    let exclusive = OpenOptions::new().access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&stage).map_err(|_| pending())?;
    if identity(&owner)? != identity(&exclusive)? { return Err(pending()); }
    drop(read_guard);
    let result = result.and_then(|()| publish(&exclusive, path));
    if result.is_err() {
        // Delete only the verified, still-exclusive file, never by pathname.
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        if unsafe { SetFileInformationByHandle(exclusive.as_raw_handle(), FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(), size_of::<FILE_DISPOSITION_INFO>() as u32) } == 0 {
            return Err(pending());
        }
    }
    result
}

pub(super) fn create(path: &Path) -> ContractResult<std::fs::File> {
    ensure_no_leftover_sidecars(path)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        // A competing creator cannot redirect this newly created file by rename.
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    options.open(path).map_err(|_| unavailable())
}

// Historical receivers embedded the pair and positive, canonical sequence
// in a UNIQUE identifier. The marker survives revocation, unlike lan_peer.
fn legacy_received_id(id: &str) -> bool {
    let Some((pair, seq)) = id.strip_prefix("lan-").and_then(|s| s.split_once('-')) else {
        return false;
    };
    pair.len() == 32 && pair.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && seq.parse::<i64>().is_ok_and(|n| n > 0 && n.to_string() == seq)
}

fn copy_rows(
    source: &Connection, path: &Path, file: &std::fs::File,
    checkpoint: &dyn Fn() -> ContractResult<()>,
) -> ContractResult<()> {
    checkpoint()?;
    let mut destination = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(sql_error)?;
    destination.busy_timeout(Duration::from_millis(250)).map_err(sql_error)?;
    destination.pragma_update(None, "foreign_keys", true).map_err(sql_error)?;
    destination.pragma_update(None, "synchronous", "FULL").map_err(sql_error)?;
    let tx = destination.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql_error)?;
    if file.metadata().map_err(|_| unavailable())?.len() != 0 { return Err(unavailable()); }

    // Only execute the compiled schema. Never execute SQL supplied by a backup.
    for (name, sql) in schema_sql(SchemaState::Current) {
        if name != "sqlite_sequence" {
            tx.execute_batch(sql).map_err(sql_error)?;
        }
    }
    let mut received = source.prepare("SELECT 1 FROM main.lan_received WHERE clip_id=?1")
        .map_err(sql_error)?;
    for table in [
        "clips", "payloads", "favorites", "library", "library_png", "clip_tags",
        "retention", "lan_allowed_clip", "lan_allowed_item", "lan_received",
    ] {
        let mut query = source.prepare(&format!("SELECT * FROM main.{table}")).map_err(sql_error)?;
        let columns = query.column_count();
        let placeholders = vec!["?"; columns].join(",");
        let mut insert = tx.prepare(&format!("INSERT INTO {table} VALUES({placeholders})")).map_err(sql_error)?;
        let mut rows = query.query([]).map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            checkpoint()?;
            // ValueRef borrows SQLite's current row. No collection or history
            // payload is accumulated across iterations.
            let mut values = (0..columns)
                .map(|i| row.get_ref(i).map(rusqlite::types::ToSqlOutput::Borrowed))
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sql_error)?;
            // Sanitize before INSERT so the old identifier never reaches
            // the output pages, capture_id index or journal. Keep clips.id
            // and every foreign key, local dedup key and modern UUID intact.
            if table == "clips" && legacy_received_id(row.get_ref("capture_id")
                .map_err(sql_error)?.as_str().map_err(|_| unavailable())?)
                && received.exists([row.get::<_, i64>("id").map_err(sql_error)?]).map_err(sql_error)? {
                let index = row.as_ref().column_index("capture_id").map_err(sql_error)?;
                values[index] = rusqlite::types::ToSqlOutput::Owned(uuid::Uuid::new_v4().to_string().into());
            }
            insert.execute(params_from_iter(values)).map_err(sql_error)?;
        }
    }
    // Preserve AUTOINCREMENT even if the highest historical ID was deleted.
    let high_water: Option<i64> = source.query_row(
        "SELECT seq FROM main.sqlite_sequence WHERE name='clips'", [], |row| row.get(0),
    ).optional().map_err(sql_error)?;
    if let Some(seq) = high_water {
        tx.execute("DELETE FROM sqlite_sequence WHERE name='clips'", []).map_err(sql_error)?;
        tx.execute("INSERT INTO sqlite_sequence(name,seq) VALUES('clips',?1)", [seq]).map_err(sql_error)?;
    }
    tx.pragma_update(None, "application_id", APPLICATION_ID).map_err(sql_error)?;
    tx.pragma_update(None, "user_version", SCHEMA_VERSION).map_err(sql_error)?;
    checkpoint()?;
    tx.commit().map_err(sql_error)?;
    destination.close().map_err(|(_, error)| sql_error(error))?;
    file.sync_all().map_err(|_| unavailable())
}
