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
    assert_eq!(conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(), 6);
    assert!(conn.table_exists(None, "clip_tags").unwrap());
    assert!(conn.table_exists(None, "retention").unwrap());
    assert!(conn.table_exists(None, "favorites").unwrap());
    assert!(conn.table_exists(None, "library").unwrap());
    assert!(conn.table_exists(None, "library_png").unwrap());
    assert!(conn.table_exists(None, "lan_peer").unwrap());
    assert!(conn.table_exists(None, "lan_allowed_item").unwrap());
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
    for version in 1..=6 {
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
            if version < 6 {
                conn.execute_batch("DROP TABLE lan_outbox; DROP TABLE lan_peer; DROP TABLE lan_received;
                    DROP TABLE lan_allowed_item; DROP TABLE lan_allowed_clip;").unwrap();
            }
            if version < 5 { conn.execute_batch("DROP TABLE library_png").unwrap(); }
            if version < 4 {
                conn.execute_batch("DROP TABLE clip_tags; DROP TABLE retention").unwrap();
            }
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
            if version < 6 {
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

#[test]
fn v3_upgrade_and_restore_preserve_nonempty_library_and_disable_automation() {
    let p = root();
    let source = p.join("v3.sqlite3");
    let conn = rusqlite::Connection::open(&source).unwrap();
    conn.execute_batch(
        &include_str!("../../tests/fixtures/history-schema-v1.sql").replace("\r\n", "\n"),
    )
    .unwrap();
    conn.execute_batch("CREATE TABLE favorites (
    clip_id INTEGER PRIMARY KEY REFERENCES clips(id) ON DELETE CASCADE,
    favorited_at_ms INTEGER NOT NULL CHECK(favorited_at_ms >= 0)
);
CREATE TABLE library (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    snapshot TEXT NOT NULL CHECK(typeof(snapshot) = 'text' AND length(CAST(snapshot AS BLOB)) <= 4194304)
);
PRAGMA user_version=3;
INSERT INTO clips VALUES (9,'old',123,'A','A',NULL,'unknown','[]',4);
INSERT INTO payloads VALUES (9,'CF_UNICODETEXT',1,4,x'41000000');
INSERT INTO favorites VALUES (9,456);").unwrap();
    let library = r#"{"revision":"7","collections":[],"templates":[{"id":"c500416a-870e-415f-b187-72dddf88de34","name":"test","body":"A{{材料}}"}]}"#;
    conn.execute("INSERT INTO library VALUES(1, ?1)", [library])
        .unwrap();
    drop(conn);
    let before = std::fs::read(&source).unwrap();
    let directory = p.join("restored");
    Store::restore_to_new_directory(&source, &directory).unwrap();
    assert_eq!(std::fs::read(&source).unwrap(), before);
    let restored = directory.join("history.sqlite3");
    assert_current_before_open(&restored);
    for path in [source, restored] {
        let store = Store::open(&path).unwrap();
        assert_eq!(store.usage().unwrap().favorites, 1);
        assert_eq!(
            store.get(9).unwrap().unwrap().snapshot.payloads[0].data,
            [65, 0, 0, 0]
        );
        drop(store);
        assert_current_before_open(&path);
        let conn = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let saved: String = conn
            .query_row("SELECT snapshot FROM library", [], |r| r.get(0))
            .unwrap();
        assert_eq!(saved, library);
        let flags: (bool, bool) = conn
            .query_row("SELECT enabled,double_copy FROM retention", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(flags, (false, false));
    }
}

#[test]
fn startup_prunes_expired_history_but_restore_disarms_both_options_before_first_open() {
    let p = root();
    let backup = p.join("active.sqlite3");
    let mut store = Store::open_in_memory().unwrap();
    let kept = add(&mut store, "favorite");
    let expired = add(&mut store, "expired");
    store.set_favorite(kept, true, 124).unwrap();
    store.backup_to(&backup).unwrap();
    let conn = rusqlite::Connection::open(&backup).unwrap();
    assert!(conn.table_exists(None, "retention").unwrap());
    conn.execute_batch(
        "UPDATE retention SET enabled=1,max_days=2,double_copy=1;
        INSERT INTO clip_tags VALUES(1,'保留'),(2,'过期');",
    )
    .unwrap();
    drop(conn);
    let before = std::fs::read(&backup).unwrap();
    let directory = p.join("restored");
    Store::restore_to_new_directory(&backup, &directory).unwrap();
    assert_eq!(std::fs::read(&backup).unwrap(), before);
    let target = directory.join("history.sqlite3");
    assert_current_before_open(&target);
    let conn =
        rusqlite::Connection::open_with_flags(&target, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let settings: (bool, bool, i64) = conn
        .query_row(
            "SELECT enabled,double_copy,max_days FROM retention",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(settings, (false, false, 2));
    drop(conn);
    for (path, expected) in [(target, 2), (backup, 1)] {
        let reopened = Store::open(&path).unwrap();
        assert_eq!(reopened.usage().unwrap().items, expected);
        assert_eq!(reopened.get(kept).unwrap(), store.get(kept).unwrap());
        assert_eq!(reopened.get(expired).unwrap().is_some(), expected == 2);
        drop(reopened);
        let conn = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let tags: i64 = conn
            .query_row("SELECT count(*) FROM clip_tags", [], |r| r.get(0))
            .unwrap();
        assert_eq!(tags, expected);
    }
}

#[test]
fn damaged_v4_is_rejected_before_open_or_restore_writes() {
    for damage in [
        "DROP INDEX clip_tags_name",
        "DELETE FROM retention",
        "PRAGMA ignore_check_constraints=ON; UPDATE retention SET enabled=2",
        "PRAGMA ignore_check_constraints=ON; UPDATE retention SET double_copy=-1",
        "PRAGMA ignore_check_constraints=ON; INSERT INTO retention VALUES(2,1,4,50,100,1)",
        "PRAGMA ignore_check_constraints=ON; UPDATE retention SET max_payload_bytes=0",
        "INSERT INTO clip_tags VALUES (1, ' invalid')",
        "INSERT INTO clip_tags VALUES (1, 'n'||char(0)||'ul')",
        "WITH RECURSIVE t(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM t WHERE n<17)
         INSERT INTO clip_tags SELECT 1, 'tag'||n FROM t",
        "PRAGMA foreign_keys=OFF; INSERT INTO clip_tags VALUES (999,'orphan')",
    ] {
        let p = root();
        let backup = p.join("damaged.sqlite3");
        let mut store = Store::open_in_memory().unwrap();
        add(&mut store, "sample");
        store.backup_to(&backup).unwrap();
        let conn = rusqlite::Connection::open(&backup).unwrap();
        assert!(conn.table_exists(None, "clip_tags").unwrap());
        conn.execute_batch(damage).unwrap();
        drop(conn);
        let before = std::fs::read(&backup).unwrap();
        let dest = p.join("rejected");
        assert!(Store::open(&backup).is_err(), "{damage}");
        assert!(
            Store::restore_to_new_directory(&backup, &dest).is_err(),
            "{damage}"
        );
        assert!(!dest.exists(), "{damage}");
        assert_eq!(std::fs::read(&backup).unwrap(), before);
        assert_eq!(std::fs::read_dir(p).unwrap().count(), 1);
    }
}

#[test]
fn daily_settings_and_tags_round_trip_with_library_independent_of_eviction() {
    use pinfeather_lib::store::library::{Collection, Library, LibraryRequest};
    use pinfeather_lib::store::retention::RetentionPolicy;
    let p = root();
    let source = p.join("daily.sqlite3");
    let mut s = Store::open(&source).unwrap();
    let first = add(&mut s, "first");
    let second = add(&mut s, "second");
    let id = uuid::Uuid::new_v4().to_string();
    let library = Library {
        revision: "0".into(),
        collections: vec![Collection {
            id: id.clone(),
            name: "独立集合".into(),
            items: vec![],
        }],
        templates: vec![],
    };
    let saved = s.library(LibraryRequest::Save { library }).unwrap();
    let updated = s
        .library(LibraryRequest::Append {
            revision: saved.revision,
            collection_id: id,
            clip_ids: vec![first.to_string()],
        })
        .unwrap();
    s.replace_clip_tags(first, &[], &["旧".into()]).unwrap();
    let tags = s
        .replace_clip_tags(second, &[], &["工作".into(), "❤️".into()])
        .unwrap();
    s.set_double_copy_enabled(true).unwrap();
    let bytes = s.get(first).unwrap().unwrap().payload_bytes;
    let policy = RetentionPolicy {
        enabled: true,
        max_payload_bytes: bytes,
        ..Default::default()
    };
    let preview = s.preview_retention(policy).unwrap();
    assert_eq!((preview.remove_items, preview.remove_bytes), (1, bytes));
    assert_eq!(s.apply_retention(&preview.token).unwrap().items, 1);
    drop(s);
    let backup = p.join("backup.sqlite3");
    let dest = p.join("restored");
    let reopened = Store::open(&source).unwrap();
    assert!(reopened.double_copy_enabled().unwrap());
    assert_eq!(reopened.retention_policy().unwrap(), policy);
    reopened.backup_to(&backup).unwrap();
    let before = std::fs::read(&backup).unwrap();
    Store::restore_to_new_directory(&backup, &dest).unwrap();
    assert_eq!(std::fs::read(&backup).unwrap(), before);
    let restored = Store::open(&dest.join("history.sqlite3")).unwrap();
    assert!(!restored.double_copy_enabled().unwrap());
    assert_eq!(
        restored.retention_policy().unwrap(),
        RetentionPolicy {
            enabled: false,
            ..policy
        }
    );
    for mut store in [reopened, restored] {
        assert!(store.get(first).unwrap().is_none());
        assert_eq!(store.clip_tags(second).unwrap(), tags);
        assert_eq!(store.list_tags().unwrap().len(), 2);
        assert_eq!(store.library(LibraryRequest::Load).unwrap(), updated);
    }
}

#[test]
fn preflight_rejects_corrupt_v4_before_automatic_pruning() {
    for damage in [
        "UPDATE payloads SET data=x'42000000' WHERE clip_id=9",
        "UPDATE clips SET omitted_formats_json='not-json'",
    ] {
        let p = root();
        let source = p.join("active.sqlite3");
        Store::open_in_memory().unwrap().backup_to(&source).unwrap();
        let conn = rusqlite::Connection::open(&source).unwrap();
        conn.execute_batch(
            "INSERT INTO clips VALUES(9,'old',123,'A','A',NULL,'unknown','[]',4);
            INSERT INTO payloads VALUES(9,'CF_UNICODETEXT',1,4,x'41000000');
            UPDATE retention SET enabled=1,max_days=1;",
        )
        .unwrap();
        conn.execute_batch(damage).unwrap();
        drop(conn);
        let before = std::fs::read(&source).unwrap();
        assert!(Store::open(&source).is_err(), "{damage}");
        assert_eq!(std::fs::read(&source).unwrap(), before);
        assert_eq!(std::fs::read_dir(p).unwrap().count(), 1);
    }
}

#[test]
fn backup_rejects_a_live_v4_database_that_cannot_be_restored() {
    let dir = root();
    let path = dir.join("history.sqlite3");
    let mut db = Store::open(&path).unwrap();
    add(&mut db, "A");
    let other = rusqlite::Connection::open(&path).unwrap();
    other
        .execute_batch("UPDATE clips SET omitted_formats_json='{'")
        .unwrap();
    drop(other);
    let dest = dir.join("bad.sqlite3");
    assert!(db.backup_to(&dest).is_err());
    assert!(!dest.exists());
    assert_eq!(db.usage().unwrap().items, 1);
}

#[test]
fn a_broken_png_header_cannot_be_backed_up_or_restored() {
    let dir = root();
    let path = dir.join("history.sqlite3");
    let db = Store::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO clips VALUES(1,'png',7,NULL,'',NULL,'unknown','[]',8);
        INSERT INTO payloads VALUES(1,'PNG',1,8,x'004e470d0a1a0a00');",
    )
    .unwrap();
    drop(conn);
    let dest = dir.join("invalid.sqlite3");
    let restored = dir.join("restored");
    assert!(db.backup_to(&dest).is_err());
    drop(db);
    assert!(Store::restore_to_new_directory(&path, &restored).is_err());
    assert!(!dest.exists() && !restored.exists());
}

#[test]
fn restore_enforces_individual_png_and_html_limits_even_when_under_the_total_limit() {
    for (name, limit) in [
        ("PNG", pinfeather_lib::contracts::MAX_PNG_BYTES),
        (
            "HTML Format",
            pinfeather_lib::contracts::MAX_TEXT_FORMAT_BYTES,
        ),
    ] {
        for delta in 0..=1 {
            let dir = root();
            let path = dir.join("backup.sqlite3");
            Store::open_in_memory().unwrap().backup_to(&path).unwrap();
            let conn = rusqlite::Connection::open(&path).unwrap();
            let size = (limit + delta) as i64;
            conn.execute(
                "INSERT INTO clips VALUES(1,'x',7,NULL,'',NULL,'unknown','[]',?1)",
                [size],
            )
            .unwrap();
            let mut blob = vec![0; size as usize];
            if name == "PNG" {
                blob[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
            }
            conn.execute(
                "INSERT INTO payloads VALUES(1,?1,1,?2,?3)",
                rusqlite::params![name, size, blob],
            )
            .unwrap();
            drop(conn);
            let target = dir.join("restored");
            assert_eq!(
                Store::restore_to_new_directory(&path, &target).is_ok(),
                delta == 0,
                "{name} delta={delta}"
            );
            assert_eq!(target.is_dir(), delta == 0);
        }
    }
}

#[test]
fn preflight_rejects_unbrowsable_metadata_before_upgrade_or_restore() {
    for version in 1..=6 {
        for damage in [
            "UPDATE clips SET omitted_formats_json='{'",
            "UPDATE clips SET omitted_formats_json='[42]'",
            "UPDATE clips SET captured_at_ms=9007199254740992",
            "UPDATE clips SET source_process=x'ff',source_confidence='owner'",
            "UPDATE clips SET source_confidence='owner'",
            "UPDATE clips SET capture_id='invalid id'",
            "UPDATE clips SET text_full=NULL,preview=''; UPDATE payloads SET format_name='HTML Format',data='abcd'",
            "UPDATE clips SET source_process=printf('%.*c',1048576,'X'),source_confidence='owner'",
        ] {
            let p = root();
            let source = p.join("malformed.sqlite3");
            Store::open_in_memory().unwrap().backup_to(&source).unwrap();
            let conn = rusqlite::Connection::open(&source).unwrap();
            if version < 6 {
                conn.execute_batch("DROP TABLE lan_outbox; DROP TABLE lan_peer; DROP TABLE lan_received;
                    DROP TABLE lan_allowed_item; DROP TABLE lan_allowed_clip;").unwrap();
            }
            if version < 5 { conn.execute_batch("DROP TABLE library_png").unwrap(); }
            if version < 4 {
                conn.execute_batch("DROP TABLE clip_tags; DROP TABLE retention").unwrap();
            }
            if version < 3 { conn.execute_batch("DROP TABLE library").unwrap(); }
            if version < 2 { conn.execute_batch("DROP TABLE favorites").unwrap(); }
            conn.pragma_update(None, "user_version", version).unwrap();
            conn.execute_batch("INSERT INTO clips VALUES(9,'old',123,'A','A',NULL,'unknown','[]',4);
                INSERT INTO payloads VALUES(9,'CF_UNICODETEXT',1,4,x'41000000');").unwrap();
            conn.execute_batch(damage).unwrap();
            drop(conn);
            let before = std::fs::read(&source).unwrap();
            let target = p.join("restored");
            assert!(Store::restore_to_new_directory(&source, &target).is_err(), "v{version}: {damage}");
            assert!(!target.exists(), "v{version}: {damage}");
            if version < 6 {
                assert!(Store::open(&source).is_err(), "v{version}: {damage}");
            }
            assert_eq!(std::fs::read(&source).unwrap(), before);
            assert_eq!(std::fs::read_dir(p).unwrap().count(), 1);
        }
    }
}
