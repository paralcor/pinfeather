//! All databases and files in this suite belong to its isolated run.
use pinfeather_lib::store::{Store, Snapshot, Payload, SourceConfidence};
use std::path::PathBuf;
fn root() -> PathBuf { let p=std::env::temp_dir().join(format!("pf-personal-{}",uuid::Uuid::new_v4())); std::fs::create_dir(&p).unwrap(); p }
fn add(s:&mut Store,id:&str)->i64 { s.insert(&Snapshot { capture_id:id.into(), captured_at_ms:123,source_process:Some(r"C:\Synthetic\editor.exe".into()),source_confidence:SourceConfidence::Owner,omitted_formats:vec![],payloads:vec![Payload{format_name:"CF_UNICODETEXT".into(),data:"样本".encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()},Payload{format_name:"HTML Format".into(),data:b"<b>sample</b>".to_vec()}] }).unwrap().clip_id }
#[test]
fn clear_is_transactional_and_cascades_payloads() { let mut s=Store::open_in_memory().unwrap(); add(&mut s,"a"); add(&mut s,"b"); assert_eq!(s.clear_history().unwrap().0,2);assert_eq!(s.usage().unwrap().items,0); assert_eq!(s.usage().unwrap().payload_bytes,0); assert_eq!(s.clear_history().unwrap().0,0); let id=add(&mut s,"c");assert!(id>2); }
#[test]
fn backup_restore_preserves_all_stored_fields_and_never_overwrites() { let p=root();let path=p.join("original.sqlite3");let mut s=Store::open(&path).unwrap();let a=add(&mut s,"a");let b=add(&mut s,"b");assert!(s.set_favorite(b,true,123).unwrap().0);let backup=p.join("backup.sqlite3");s.backup_to(&backup).unwrap();let bytes=std::fs::read(&backup).unwrap();assert!(s.backup_to(&backup).is_err());assert_eq!(std::fs::read(&backup).unwrap(),bytes);assert!(s.delete(a).unwrap());let dest=p.join("restored");Store::restore_to_new_directory(&backup,&dest).unwrap();assert_eq!(std::fs::read(&backup).unwrap(),bytes);let target=dest.join("history.sqlite3");assert_current_before_open(&target);let restored=Store::open(&target).unwrap();assert_eq!(restored.usage().unwrap().items,2);assert_eq!(restored.usage().unwrap().favorites,1);assert_eq!(restored.get(b).unwrap(),s.get(b).unwrap());assert_eq!(restored.get(a).unwrap().unwrap().text_full.as_deref(),Some("样本"));assert!(Store::restore_to_new_directory(&backup,&dest).is_err());assert_eq!(restored.usage().unwrap().items,2); }
#[test]
fn restore_rejects_unknown_and_existing_empty_target_before_creation() {let p=root();let unknown=p.join("unknown.sqlite3");let conn=rusqlite::Connection::open(&unknown).unwrap();conn.execute_batch("CREATE TABLE stranger(value TEXT)").unwrap();drop(conn);let before=std::fs::read(&unknown).unwrap();let dest=p.join("rejected");assert!(Store::restore_to_new_directory(&unknown,&dest).is_err());assert!(!dest.exists());assert_eq!(std::fs::read(&unknown).unwrap(),before);let empty=p.join("existing");std::fs::create_dir(&empty).unwrap();assert!(Store::restore_to_new_directory(&unknown,&empty).is_err());assert!(empty.exists());}

#[test]
fn clear_failure_rolls_back_and_reopening_checks_payload_integrity() {
 let p=root();let path=p.join("history.sqlite3");let mut s=Store::open(&path).unwrap();let id=add(&mut s,"a");add(&mut s,"b");
 let conn=rusqlite::Connection::open(&path).unwrap();conn.execute_batch("CREATE TRIGGER fail_delete BEFORE DELETE ON clips WHEN OLD.capture_id='b' BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;").unwrap();
 assert!(s.clear_history().is_err());assert_eq!(s.usage().unwrap().items,2);assert!(s.get(id).unwrap().is_some());
 conn.execute_batch("DROP TRIGGER fail_delete").unwrap();drop(conn);assert_eq!(s.clear_history().unwrap().0,2);drop(s);
 let reopened=Store::open(&path).unwrap();assert_eq!(reopened.usage().unwrap().payload_bytes,0);
}
#[test]
fn backup_refuses_empty_existing_file_and_unknown_version_restore_keeps_bytes() {
 let p=root();let mut s=Store::open_in_memory().unwrap();add(&mut s,"a");let target=p.join("existing.sqlite3");std::fs::write(&target,[]).unwrap();assert!(s.backup_to(&target).is_err());assert_eq!(std::fs::metadata(&target).unwrap().len(),0);
 let backup=p.join("backup.sqlite3");s.backup_to(&backup).unwrap();let conn=rusqlite::Connection::open(&backup).unwrap();conn.pragma_update(None,"user_version",99).unwrap();drop(conn);let before=std::fs::read(&backup).unwrap();let dest=p.join("unknown-version");assert!(Store::restore_to_new_directory(&backup,&dest).is_err());assert!(!dest.exists());assert_eq!(std::fs::read(&backup).unwrap(),before);
}

#[test]
fn offline_restore_executable_uses_new_directory_and_reports_exit_status() {
 let p=root();let mut s=Store::open_in_memory().unwrap();add(&mut s,"cli");let backup=p.join("backup.sqlite3");s.backup_to(&backup).unwrap();let before=std::fs::read(&backup).unwrap();let destination=p.join("cli-restored");
 let output=std::process::Command::new(env!("CARGO_BIN_EXE_history_restore")).arg(&backup).arg(&destination).output().unwrap();assert!(output.status.success(),"{:?}",output);
 assert_eq!(Store::open(&destination.join("history.sqlite3")).unwrap().usage().unwrap().items,1);
 assert_eq!(std::fs::read(&backup).unwrap(),before);
 assert_eq!(std::process::Command::new(env!("CARGO_BIN_EXE_history_restore")).arg(&backup).arg(&destination).output().unwrap().status.code(),Some(1));
 assert_eq!(std::process::Command::new(env!("CARGO_BIN_EXE_history_restore")).output().unwrap().status.code(),Some(2));
}

fn assert_current_before_open(path: &std::path::Path) {
    let conn = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(), 3);
    assert!(conn.table_exists(None, "favorites").unwrap());
    assert!(conn.table_exists(None, "library").unwrap());
}

#[test]
fn backup_restores_library_after_history_clear_and_rejects_damaged_snapshots() {
    use pinfeather_lib::store::library::{Collection, Library, LibraryRequest, Template};
    let p = root();
    let mut store = Store::open(&p.join("source.sqlite3")).unwrap();
    let clip = add(&mut store, "material");
    let collection_id = uuid::Uuid::new_v4().to_string();
    let library = Library {
        revision: "0".into(),
        collections: vec![Collection { id: collection_id.clone(), name: "模板材料".into(), items: vec![] }],
        templates: vec![Template { id: uuid::Uuid::new_v4().to_string(), name: "模板".into(), body: "{{材料}}".into() }],
    };
    let saved = store.library(LibraryRequest::Save { library }).unwrap();
    let updated = store.library(LibraryRequest::Append {
        revision: saved.revision,
        collection_id,
        clip_ids: vec![clip.to_string()],
    }).unwrap();
    assert_eq!(updated.collections[0].items[0].text, "样本");
    assert_eq!(store.clear_history().unwrap().0, 1);
    let backup = p.join("backup.sqlite3");
    store.backup_to(&backup).unwrap();
    let before = std::fs::read(&backup).unwrap();
    let directory = p.join("restored");
    Store::restore_to_new_directory(&backup, &directory).unwrap();
    assert_eq!(std::fs::read(&backup).unwrap(), before);
    let mut restored = Store::open(&directory.join("history.sqlite3")).unwrap();
    assert_eq!(restored.usage().unwrap().items, 0);
    assert_eq!(restored.library(LibraryRequest::Load).unwrap(), updated);

    for damage in [
        "UPDATE library SET snapshot='{}'",
        "UPDATE library SET snapshot='{\"revision\":\"01\",\"collections\":[],\"templates\":[]}'",
        "DELETE FROM library",
    ] {
        let conn = rusqlite::Connection::open(&backup).unwrap();
        conn.execute_batch(damage).unwrap();
        drop(conn);
        let damaged = std::fs::read(&backup).unwrap();
        let rejected = p.join("rejected");
        assert!(Store::open(&backup).is_err());
        assert!(Store::restore_to_new_directory(&backup, &rejected).is_err());
        assert!(!rejected.exists());
        assert_eq!(std::fs::read(&backup).unwrap(), damaged);
    }
}

#[test]
fn v2_restore_and_in_place_upgrade_keep_payloads_and_favorite_timestamp() {
    let p = root();
    let source = p.join("v2.sqlite3");
    let conn = rusqlite::Connection::open(&source).unwrap();
    conn.execute_batch(&include_str!("../../tests/fixtures/history-schema-v1.sql").replace("\r\n", "\n")).unwrap();
    conn.execute_batch("CREATE TABLE favorites (
    clip_id INTEGER PRIMARY KEY REFERENCES clips(id) ON DELETE CASCADE,
    favorited_at_ms INTEGER NOT NULL CHECK(favorited_at_ms >= 0)
);
PRAGMA user_version=2;
INSERT INTO clips VALUES (9,'old',123,'A','A',NULL,'unknown','[]',4);
INSERT INTO payloads VALUES (9,'CF_UNICODETEXT',1,4,x'41000000');
INSERT INTO favorites VALUES (9,456);").unwrap();
    drop(conn);
    let bytes = std::fs::read(&source).unwrap();
    let directory = p.join("restored");
    Store::restore_to_new_directory(&source, &directory).unwrap();
    assert_eq!(std::fs::read(&source).unwrap(), bytes);
    let restored = directory.join("history.sqlite3");
    assert_current_before_open(&restored);
    for path in [restored, source] {
        let store = Store::open(&path).unwrap();
        assert_eq!(store.usage().unwrap().favorites, 1);
        assert_eq!(store.get(9).unwrap().unwrap().snapshot.payloads[0].data, [65, 0, 0, 0]);
        drop(store);
        assert_current_before_open(&path);
        let conn = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let stamp: i64 = conn.query_row("SELECT favorited_at_ms FROM favorites WHERE clip_id=9", [], |r| r.get(0)).unwrap();
        assert_eq!(stamp, 456);
    }
}

#[test]
fn restore_migrates_v1_backup_before_returning_and_preserves_its_bytes() {
    let p = root();
    let source = p.join("v1.sqlite3");
    let conn = rusqlite::Connection::open(&source).unwrap();
    conn.execute_batch(&include_str!("../../tests/fixtures/history-schema-v1.sql").replace("\r\n", "\n")).unwrap();
    conn.execute_batch(
        "INSERT INTO clips VALUES (9,'old',123,'A','A',NULL,'unknown','[]',4);
         INSERT INTO payloads VALUES (9,'CF_UNICODETEXT',1,4,x'41000000');"
    ).unwrap();
    drop(conn);
    let before = std::fs::read(&source).unwrap();
    let directory = p.join("restored-v1");
    let target = directory.join("history.sqlite3");
    Store::restore_to_new_directory(&source, &directory).unwrap();
    assert_current_before_open(&target);
    let store = Store::open(&target).unwrap();
    assert_eq!(store.get(9).unwrap().unwrap().snapshot.payloads[0].data, [65,0,0,0]);
    assert_eq!(std::fs::read(&source).unwrap(), before);
    assert_eq!(std::fs::read_dir(&p).unwrap().count(), 2);
}

#[test]
fn favorites_are_idempotent_protected_and_retained_on_clear() {
    use pinfeather_lib::contracts::ErrorCode;
    let p = root();
    let path = p.join("favorites.sqlite3");
    let mut store = Store::open(&path).unwrap();
    let kept = add(&mut store, "kept");
    let removed = add(&mut store, "removed");
    let original = store.get(kept).unwrap().unwrap();
    let (changed, usage) = store.set_favorite(kept, true, 123).unwrap();
    assert!(changed);
    assert_eq!((usage.items, usage.favorites), (2, 1));
    assert_eq!(store.set_favorite(kept, true, 999).unwrap(), (false, usage));
    assert_eq!(store.set_favorite(9_999, false, 123).unwrap_err().code, ErrorCode::NotFound);
    let error = store.delete(kept).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(!error.retryable);
    assert_eq!(error.message, "clip is favorited; unfavorite before deleting");
    let (deleted, usage) = store.clear_history().unwrap();
    assert_eq!(deleted, 1);
    assert_eq!((usage.items, usage.favorites, usage.payload_bytes), (1, 1, original.payload_bytes));
    assert!(store.get(removed).unwrap().is_none());
    assert_eq!(store.get(kept).unwrap().unwrap(), original);
    drop(store);

    let conn = rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let favorited_at: i64 = conn.query_row("SELECT favorited_at_ms FROM favorites WHERE clip_id=?1", [kept], |r| r.get(0)).unwrap();
    assert_eq!(favorited_at, 123);
    drop(conn);
    let mut store = Store::open(&path).unwrap();
    assert!(store.set_favorite(kept, false, 123).unwrap().0);
    assert!(!store.set_favorite(kept, false, 123).unwrap().0);
    assert!(store.delete(kept).unwrap());
    assert_eq!(store.usage().unwrap().payload_bytes, 0);
}

#[test]
fn restore_and_legacy_upgrade_reject_inconsistent_unicode_before_writing() {
    use pinfeather_lib::contracts::ErrorCode;
    for version in 1..=3 {
        for damage in [
            "UPDATE payloads SET data=x'42000000' WHERE clip_id=9",
            "UPDATE clips SET preview='B' WHERE id=9",
            "UPDATE clips SET text_full=NULL, preview='' WHERE id=9",
            "UPDATE payloads SET format_name='HTML Format' WHERE clip_id=9",
            "UPDATE payloads SET data=x'41004100' WHERE clip_id=9",
            "UPDATE clips SET text_full='A'||char(0)||'B', preview='A'||char(0)||'B', payload_bytes=8 WHERE id=9;
             UPDATE payloads SET byte_size=8, data=x'4100000042000000' WHERE clip_id=9;",
        ] {
            let p = root();
            let backup = p.join("inconsistent.sqlite3");
            Store::open_in_memory().unwrap().backup_to(&backup).unwrap();
            let conn = rusqlite::Connection::open(&backup).unwrap();
            if version < 3 {
                conn.execute_batch("DROP TABLE library").unwrap();
            }
            if version < 2 {
                conn.execute_batch("DROP TABLE favorites").unwrap();
            }
            conn.pragma_update(None, "user_version", version).unwrap();
            conn.execute_batch(
                "INSERT INTO clips VALUES (9,'old',123,'A','A',NULL,'unknown','[]',4);
                 INSERT INTO payloads VALUES (9,'CF_UNICODETEXT',1,4,x'41000000');"
            ).unwrap();
            conn.execute_batch(damage).unwrap();
            drop(conn);
            let before = std::fs::read(&backup).unwrap();
            let dest = p.join("rejected");
            let error = Store::restore_to_new_directory(&backup, &dest).unwrap_err();
            assert_eq!(error.code, ErrorCode::StorageUnavailable, "v{version}: {damage}");
            assert!(!dest.exists());
            if version < 3 {
                assert!(Store::open(&backup).is_err(), "v{version}: {damage}");
            }
            assert_eq!(std::fs::read(&backup).unwrap(), before);
            assert_eq!(std::fs::read_dir(&p).unwrap().count(), 1);
        }
    }
}

#[test]
fn restore_accepts_empty_missing_and_padded_text_with_scalar_preview() {
    let p = root();
    let mut store = Store::open_in_memory().unwrap();
    let text = format!("{}😀尾", "字".repeat(199));
    for (tag, value) in [("none", None), ("empty", Some("")), ("padded", Some(text.as_str()))] {
        let payload = match value {
            Some(s) => Payload {
                format_name: "CF_UNICODETEXT".into(),
                data: s.encode_utf16().chain([0, 0xd800]).flat_map(u16::to_le_bytes).collect(),
            },
            None => Payload { format_name: "HTML Format".into(), data: b"<b>test</b>".to_vec() },
        };
        store.insert(&Snapshot {
            capture_id: tag.into(), captured_at_ms: 123, source_process: None,
            source_confidence: SourceConfidence::Unknown, omitted_formats: vec![], payloads: vec![payload],
        }).unwrap();
    }
    let backup = p.join("padded.sqlite3");
    store.backup_to(&backup).unwrap();
    let dest = p.join("restored");
    Store::restore_to_new_directory(&backup, &dest).unwrap();
    let restored = Store::open(&dest.join("history.sqlite3")).unwrap();
    for id in 1..=3 {
        assert_eq!(restored.get(id).unwrap().unwrap(), store.get(id).unwrap().unwrap());
    }
}
