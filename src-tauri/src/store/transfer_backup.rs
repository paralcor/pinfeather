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

pub(super) fn copy_snapshot(source: &Connection, path: &Path) -> ContractResult<()> {
    #[cfg(windows)]
    let _parent = pin_output_directory(path)?;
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
    let file = options.open(path).map_err(|_| unavailable())?;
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
            // ValueRef borrows SQLite's current row. No collection or history
            // payload is accumulated across iterations.
            let values = (0..columns)
                .map(|i| row.get_ref(i).map(rusqlite::types::ToSqlOutput::Borrowed))
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sql_error)?;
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
    tx.commit().map_err(sql_error)?;
    destination.close().map_err(|(_, error)| sql_error(error))?;
    file.sync_all().map_err(|_| unavailable())
}
