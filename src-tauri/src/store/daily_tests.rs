//! Transactional checks against disposable SQLite databases.
use super::{retention::RetentionPolicy, tags::TagCount, *};

fn sample(name: &str) -> Snapshot {
    Snapshot {
        capture_id: name.to_owned(),
        captured_at_ms: 123,
        source_process: None,
        source_confidence: SourceConfidence::Unknown,
        omitted_formats: vec![],
        payloads: vec![Payload {
            format_name: "CF_UNICODETEXT".into(),
            data: vec![65, 0, 0, 0],
        }],
    }
}

fn limit(max_items: i64) -> RetentionPolicy {
    RetentionPolicy {
        enabled: true,
        max_items,
        ..Default::default()
    }
}

fn enable(store: &mut Store, policy: RetentionPolicy) -> HistoryUsage {
    let preview = store.preview_retention(policy).unwrap();
    assert!(preview.can_apply);
    store.apply_retention(&preview.token).unwrap()
}

#[cfg(feature = "test-fixtures")]
fn startup_file() -> std::path::PathBuf {
    let root = std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap());
    assert!(root.is_absolute());
    let dir = root.join(format!("startup-open-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    dir.join("history.sqlite3")
}

#[cfg(feature = "test-fixtures")]
#[test]
fn opening_notifies_before_preflight_even_when_cleanup_is_off() {
    let path = startup_file();
    drop(Store::open(&path).unwrap());
    let announced = std::cell::Cell::new(false);
    // Supply evidence of a hot journal in the callback. If it runs after
    // preflight, opening would either succeed or reach writable SQLite.
    let journal = path.with_file_name("history.sqlite3-journal");
    let result = Store::open_controlled(
        &path,
        || {
            announced.set(true);
            std::fs::write(&journal, b"retain").unwrap();
            Ok(())
        },
        &|| panic!("read-only refusal must not authorize a writable open"),
    );
    assert!(announced.get());
    assert!(result.is_err());
    assert_eq!(std::fs::read(&journal).unwrap(), b"retain");
}

#[cfg(feature = "test-fixtures")]
#[test]
fn closing_before_writable_open_or_migration_commit_keeps_v3_intact() {
    let path = startup_file();
    let mut s = Store::open(&path).unwrap();
    s.insert(&sample("v3")).unwrap();
    transfer_policy::remove_schema_for_fixture(&s.conn);
    s.conn
        .execute_batch("DROP TABLE library_png; DROP TABLE clip_tags; DROP TABLE retention; PRAGMA user_version=3;")
        .unwrap();
    drop(s);
    let original = std::fs::read(&path).unwrap();
    for denied in [1, 2] {
        let calls = std::cell::Cell::new(0);
        let result = Store::open_controlled(&path, || Ok(()), &|| {
            calls.set(calls.get() + 1);
            calls.get() < denied
        });
        assert!(result.is_err(), "authorization point {denied}");
        assert_eq!(calls.get(), denied);
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let conn = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            3
        );
    }
    assert_eq!(Store::open(&path).unwrap().usage().unwrap().items, 1);
}

#[test]
fn startup_rechecks_inside_the_deletion_transaction_and_rolls_back_a_cancelled_commit() {
    let mut s = Store::open_in_memory().unwrap();
    for i in 0..520 {
        s.insert(&sample(&format!("old-{i}"))).unwrap();
    }
    s.set_favorite(1, true, 5).unwrap();
    s.replace_clip_tags(2, &[], &["old".into()]).unwrap();
    s.conn
        .execute("UPDATE retention SET enabled=1, max_days=1", [])
        .unwrap();
    assert!(matches!(check_database(&s.conn), Ok(SchemaState::Current)));
    // Simulate another connection changing the file after the opening check.
    s.conn
        .execute("UPDATE clips SET text_full='broken' WHERE id=520", [])
        .unwrap();
    assert!(retention::startup(&mut s.conn, &|| true).is_err());
    assert_eq!(s.usage().unwrap().items, 520);
    s.conn
        .execute("UPDATE clips SET text_full='A' WHERE id=520", [])
        .unwrap();
    for deny in [1, 2, 4] {
        let calls = std::cell::Cell::new(0);
        let result = retention::startup(&mut s.conn, &|| {
            calls.set(calls.get() + 1);
            calls.get() < deny
        });
        assert!(result.is_err(), "cancel check {deny}");
        assert!(s.conn.is_autocommit());
        assert_eq!(s.usage().unwrap().items, 520);
        assert_eq!(s.clip_tags(2).unwrap().tags, ["old"]);
    }
    retention::startup(&mut s.conn, &|| true).unwrap();
    assert_eq!(s.usage().unwrap().items, 1);
    assert!(s.get(1).unwrap().is_some());
    assert!(s.list_tags().unwrap().is_empty());
}

#[test]
fn equal_counts_cannot_authorize_a_different_deletion_and_tokens_are_single_use() {
    let mut s = Store::open_in_memory().unwrap();
    assert_eq!(s.retention_policy().unwrap(), RetentionPolicy::default());
    assert!(!s.double_copy_enabled().unwrap());
    let a = s.insert(&sample("first")).unwrap().clip_id;
    let b = s.insert(&sample("second")).unwrap().clip_id;
    let c = s.insert(&sample("third")).unwrap().clip_id;
    s.set_favorite(a, true, 1).unwrap();
    let preview = s.preview_retention(limit(2)).unwrap();
    assert_eq!((preview.remove_items, preview.remove_bytes), (1, 4));
    assert_eq!(s.usage().unwrap(), preview.usage);
    s.set_favorite(a, false, 2).unwrap();
    s.set_favorite(b, true, 3).unwrap();
    assert_eq!(
        s.apply_retention(&preview.token).unwrap_err().code,
        ErrorCode::TargetChanged
    );
    assert_eq!(s.usage().unwrap(), preview.usage);
    assert!(!s.retention_policy().unwrap().enabled);
    s.set_double_copy_enabled(true).unwrap();
    let preview = s.preview_retention(limit(2)).unwrap();
    assert_eq!(s.apply_retention(&preview.token).unwrap().items, 2);
    assert_eq!(
        s.apply_retention(&preview.token).unwrap_err().code,
        ErrorCode::TargetChanged
    );
    assert!(s.get(a).unwrap().is_none());
    assert!(s.get(b).unwrap().is_some());
    assert!(s.get(c).unwrap().is_some());
    assert!(s.double_copy_enabled().unwrap());
    s.set_double_copy_enabled(false).unwrap();
    assert_eq!(s.retention_policy().unwrap(), limit(2));
}

#[test]
fn impossible_favorite_quota_or_oversize_insert_does_not_delete_anything() {
    let mut s = Store::open_in_memory().unwrap();
    s.insert(&sample("old")).unwrap();
    let b = s.insert(&sample("favorite")).unwrap().clip_id;
    s.set_favorite(b, true, 123).unwrap();
    let impossible = RetentionPolicy {
        max_payload_bytes: 3,
        ..limit(2)
    };
    let preview = s.preview_retention(impossible).unwrap();
    assert!(!preview.can_apply);
    assert_eq!(
        s.apply_retention(&preview.token).unwrap_err().code,
        ErrorCode::CapacityExceeded
    );
    assert_eq!(s.usage().unwrap(), preview.usage);
    assert!(!s.retention_policy().unwrap().enabled);
    enable(
        &mut s,
        RetentionPolicy {
            max_payload_bytes: 8,
            ..limit(2)
        },
    );
    let mut incoming = sample("large");
    incoming.payloads[0].data.extend([0, 0]);
    assert_eq!(
        s.insert(&incoming).unwrap_err().code,
        ErrorCode::CapacityExceeded
    );
    assert_eq!(s.usage().unwrap(), preview.usage);
    assert!(s.get(1).unwrap().is_some());
    assert_eq!(s.insert(&sample("small")).unwrap().usage, preview.usage);
    assert!(s.get(1).unwrap().is_none());
    assert!(s.get(b).unwrap().is_some());
}

#[test]
fn preview_and_insert_rollback_preserve_policy_payload_and_tags_then_retry_once() {
    let mut s = Store::open_in_memory().unwrap();
    let a = s.insert(&sample("first")).unwrap().clip_id;
    s.replace_clip_tags(a, &[], &["tag".into()]).unwrap();
    let b = s.insert(&sample("second")).unwrap();
    let preview = s.preview_retention(limit(1)).unwrap();
    s.conn.execute_batch("CREATE TRIGGER reject_update AFTER UPDATE ON retention BEGIN SELECT RAISE(FAIL,'fixture'); END;").unwrap();
    assert_eq!(
        s.apply_retention(&preview.token).unwrap_err().code,
        ErrorCode::StorageUnavailable
    );
    assert!(!s.retention_policy().unwrap().enabled);
    assert_eq!(s.usage().unwrap(), b.usage);
    s.conn.execute_batch("DROP TRIGGER reject_update").unwrap();
    enable(&mut s, limit(2));
    s.conn.execute_batch("CREATE TABLE child(pid INTEGER REFERENCES clips(id) DEFERRABLE INITIALLY DEFERRED);
        CREATE TRIGGER reject_commit AFTER INSERT ON clips BEGIN INSERT INTO child VALUES(-1); END;").unwrap();
    assert_eq!(
        s.insert(&sample("third")).unwrap_err().code,
        ErrorCode::StorageUnavailable
    );
    assert_eq!(s.usage().unwrap(), b.usage);
    assert_eq!(s.clip_tags(a).unwrap().tags, ["tag"]);
    assert_eq!(s.get(a).unwrap().unwrap().snapshot, sample("first"));
    s.conn.execute_batch("DROP TRIGGER reject_commit").unwrap();
    let ack = s.insert(&sample("third")).unwrap();
    assert!(ack.inserted);
    assert_eq!(ack.pruned_ids, [a]);
    assert!(s.get(a).unwrap().is_none());
    assert!(s.list_tags().unwrap().is_empty());
    let retry = s.insert(&sample("third")).unwrap();
    assert!(retry.pruned_ids.is_empty());
    assert_eq!(
        (retry.inserted, retry.clip_id, retry.usage),
        (false, ack.clip_id, b.usage)
    );
    assert!(s.get(b.clip_id).unwrap().is_some());
}

#[test]
fn pruned_full_expiry_batch_returns_only_real_positive_unique_ids() {
    let root = std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap());
    assert!(root.is_absolute());
    let dir = root.join(format!("pruned-expiry-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let mut db = Store::open(&dir.join("history.sqlite3")).unwrap();
    // Populate a full database without 10,000 synchronous disk commits.
    db.conn
        .execute_batch(
            "BEGIN;
         WITH RECURSIVE n(id) AS (VALUES(1) UNION ALL SELECT id+1 FROM n WHERE id<10000)
         INSERT INTO clips(id,capture_id,captured_at_ms,text_full,preview,source_confidence,
             omitted_formats_json,payload_bytes)
         SELECT id, 'expired-'||id, 123,'A','A','unknown','[]',4 FROM n;
         INSERT INTO payloads SELECT id,'CF_UNICODETEXT',1,4,x'41000000' FROM clips;
         COMMIT;",
        )
        .unwrap();
    let policy = RetentionPolicy {
        max_days: 1,
        ..limit(10_000)
    };
    let preview = db.preview_retention(policy).unwrap();
    assert_eq!(preview.remove_items, 10_000);
    let mut applied = db.apply_retention_with_pruned(&preview.token).unwrap();
    applied.pruned_ids.sort_unstable();
    assert!(applied.pruned_ids.into_iter().eq(1..=10_000));
    assert_eq!(db.usage().unwrap().items, 0);

    // Age a second batch in-place instead of sleeping a day between captures.
    let mut live = sample("current");
    live.captured_at_ms = JS_SAFE_INTEGER_MAX;
    let mut ids = Vec::new();
    for name in ["expired-a", "keep", "expired-b"] {
        let snapshot = Snapshot {
            capture_id: name.to_owned(),
            ..live.clone()
        };
        ids.push(db.insert(&snapshot).unwrap().clip_id);
    }
    db.set_favorite(ids[1], true, 123).unwrap();
    db.conn
        .execute("UPDATE clips SET captured_at_ms=123", [])
        .unwrap();
    let mut ack = db.insert(&live).unwrap();
    ack.pruned_ids.sort_unstable();
    assert_eq!(ack.pruned_ids, [ids[0], ids[2]]);
    assert_eq!(ack.usage.items, 2);
    assert!(db.get(ids[1]).unwrap().is_some());
    let replay = db.insert(&live).unwrap();
    assert!(!replay.inserted);
    assert!(replay.pruned_ids.is_empty());
}

#[test]
fn policy_validates_boundaries_and_expiry_respects_favorites() {
    let mut s = Store::open_in_memory().unwrap();
    for bad in [
        limit(0),
        limit(10_001),
        RetentionPolicy {
            max_days: -1,
            ..limit(2)
        },
        RetentionPolicy {
            max_days: 36_501,
            ..limit(2)
        },
        RetentionPolicy {
            max_payload_bytes: 0,
            ..limit(2)
        },
        RetentionPolicy {
            max_payload_bytes: 268_435_457,
            ..limit(2)
        },
    ] {
        assert_eq!(
            s.preview_retention(bad).unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
    let a = s.insert(&sample("expired")).unwrap().clip_id;
    let b = s.insert(&sample("favorite")).unwrap().clip_id;
    s.set_favorite(b, true, 123).unwrap();
    let mut future = sample("future");
    future.captured_at_ms = JS_SAFE_INTEGER_MAX;
    s.insert(&future).unwrap();
    let policy = RetentionPolicy {
        max_days: 1,
        ..limit(3)
    };
    assert_eq!(enable(&mut s, policy).items, 2);
    assert!(s.get(a).unwrap().is_none());
    assert!(s.get(b).unwrap().is_some());
    s.set_favorite(b, false, 124).unwrap();
    assert!(!s.insert(&future).unwrap().inserted);
    assert!(s.get(b).unwrap().is_some());
    future.capture_id = "next".into();
    assert_eq!(s.insert(&future).unwrap().usage.items, 2);
    assert!(s.get(b).unwrap().is_none());
    assert_eq!(
        enable(
            &mut s,
            RetentionPolicy {
                enabled: false,
                ..limit(1)
            }
        )
        .items,
        2
    );
    assert_eq!(s.insert(&sample("disabled")).unwrap().usage.items, 3);
}

#[test]
fn tags_are_sets_with_conflict_detection_and_cascade_but_favorites_keep_theirs() {
    let mut s = Store::open_in_memory().unwrap();
    let a = s.insert(&sample("one")).unwrap().clip_id;
    let b = s.insert(&sample("two")).unwrap().clip_id;
    let names = ["测试".to_owned(), "tag".into()];
    let saved = s.replace_clip_tags(a, &[], &names).unwrap();
    assert_eq!(saved.tags, ["tag", "测试"]);
    assert_eq!(saved.clip_id, a.to_string());
    assert_eq!(
        s.replace_clip_tags(a, &[], &[]).unwrap_err().code,
        ErrorCode::TargetChanged
    );
    assert_eq!(s.clip_tags(a).unwrap(), saved);
    s.replace_clip_tags(b, &[], &["tag".into()]).unwrap();
    assert_eq!(
        s.list_tags().unwrap(),
        [
            TagCount {
                name: "tag".into(),
                count: 2
            },
            TagCount {
                name: "测试".into(),
                count: 1
            },
        ]
    );
    assert_eq!(
        s.rename_tag("tag", 1, None).unwrap_err().code,
        ErrorCode::TargetChanged
    );
    assert_eq!(
        s.rename_tag("tag", 2, Some("测试")).unwrap_err().code,
        ErrorCode::TargetChanged
    );
    assert_eq!(s.clip_tags(a).unwrap(), saved);
    s.rename_tag("tag", 2, Some("other")).unwrap();
    assert_eq!(s.clip_tags(a).unwrap().tags, ["other", "测试"]);
    s.rename_tag("other", 2, None).unwrap();
    assert_eq!(s.clip_tags(b).unwrap().tags.len(), 0);
    assert_eq!(s.get(a).unwrap().unwrap().snapshot, sample("one"));
    s.replace_clip_tags(b, &[], &["more".into()]).unwrap();
    s.set_favorite(a, true, 123).unwrap();
    assert_eq!(s.clear_history().unwrap().0, 1);
    assert_eq!(s.clip_tags(b).unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(
        s.list_tags().unwrap(),
        [TagCount {
            name: "测试".into(),
            count: 1
        }]
    );
    s.set_favorite(a, false, 124).unwrap();
    s.delete(a).unwrap();
    assert!(s.list_tags().unwrap().is_empty());
}

#[test]
fn tag_input_and_distinct_name_caps_are_atomic() {
    let mut s = Store::open_in_memory().unwrap();
    let a = s.insert(&sample("initial")).unwrap().clip_id;
    for invalid in [
        vec![String::new()],
        vec!["\t".into()],
        vec!["\u{3000}前".into()],
        vec!["后 ".into()],
        vec!["a\0b".into()],
        vec!["😀".repeat(33)],
        vec!["x".into(), "x".into()],
        (0..17).map(|i| i.to_string()).collect(),
    ] {
        assert!(s.replace_clip_tags(a, &[], &invalid).is_err());
        assert!(s.clip_tags(a).unwrap().tags.is_empty());
    }
    let long = "😀".repeat(32);
    s.replace_clip_tags(a, &[], std::slice::from_ref(&long))
        .unwrap();
    for i in 0..16 {
        let id = s.insert(&sample(&format!("clip-{i}"))).unwrap().clip_id;
        let names = (0..if i == 15 { 15 } else { 16 })
            .map(|j| format!("{i}-{j}"))
            .collect::<Vec<_>>();
        s.replace_clip_tags(id, &[], &names).unwrap();
    }
    assert_eq!(s.list_tags().unwrap().len(), 256);
    let extra = [long.clone(), "too many".into()];
    assert_eq!(
        s.replace_clip_tags(a, std::slice::from_ref(&long), &extra)
            .unwrap_err()
            .code,
        ErrorCode::CapacityExceeded
    );
    assert_eq!(s.clip_tags(a).unwrap().tags, std::slice::from_ref(&long));
    s.replace_clip_tags(a, &[long], &["replacement".into()])
        .unwrap();
    assert_eq!(s.list_tags().unwrap().len(), 256);
}

#[test]
fn delayed_capture_cannot_displace_newer_history_or_trigger_expiry_on_retry() {
    let mut s = Store::open_in_memory().unwrap();
    let mut newest = sample("newest");
    newest.captured_at_ms = 456;
    let id = s.insert(&newest).unwrap().clip_id;
    enable(&mut s, limit(1));
    assert_eq!(
        s.insert(&sample("clock-backwards")).unwrap_err().code,
        ErrorCode::CapacityExceeded
    );
    assert_eq!(s.get(id).unwrap().unwrap().snapshot, newest);
    s.set_favorite(id, true, 123).unwrap();
    enable(
        &mut s,
        RetentionPolicy {
            max_days: 1,
            ..limit(2)
        },
    );
    s.set_favorite(id, false, 456).unwrap();
    assert!(!s.insert(&newest).unwrap().inserted);
    let mut stale = sample("expired");
    stale.captured_at_ms = 789;
    assert_eq!(
        s.insert(&stale).unwrap_err().code,
        ErrorCode::CapacityExceeded
    );
    assert_eq!(s.get(id).unwrap().unwrap().snapshot, newest);
}

#[test]
fn v3_out_of_space_rolls_back_partial_schema_and_can_retry() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        &include_str!("../../../tests/fixtures/history-schema-v1.sql").replace("\r\n", "\n"),
    )
    .unwrap();
    conn.execute_batch(FAVORITES_SQL).unwrap();
    library::initialize(&conn).unwrap();
    conn.execute_batch(
        "PRAGMA user_version=3;
        INSERT INTO clips VALUES (9,'old',123,'A','A',NULL,'unknown','[]',4);
        INSERT INTO payloads VALUES (9,'CF_UNICODETEXT',1,4,x'41000000');
        INSERT INTO favorites VALUES (9,456);",
    )
    .unwrap();
    let pages: i64 = conn
        .pragma_query_value(None, "page_count", |r| r.get(0))
        .unwrap();
    // Leave space for clip_tags and its primary key, but not the rest of v4.
    conn.pragma_update(None, "max_page_count", pages + 2)
        .unwrap();
    let failure = initialize_or_check(&mut conn, InitPermit::Denied).unwrap_err();
    assert_eq!(failure.code, ErrorCode::StorageUnavailable);
    assert!(check_database(&conn).unwrap() == SchemaState::V3);
    assert!(!conn.table_exists(None, "clip_tags").unwrap());
    assert!(!conn.table_exists(None, "retention").unwrap());
    conn.pragma_update(None, "max_page_count", pages + 20)
        .unwrap();
    initialize_or_check(&mut conn, InitPermit::Denied).unwrap();
    assert!(check_database(&conn).unwrap() == SchemaState::Current);
    let s = Store::from_connection(conn);
    assert_eq!(s.get(9).unwrap().unwrap().text_full.as_deref(), Some("A"));
    assert_eq!(s.usage().unwrap().favorites, 1);
    assert_eq!(s.retention_policy().unwrap(), RetentionPolicy::default());
}

#[test]
fn double_copy_capture_favorites_atomically_without_replaying_user_changes() {
    let mut s = Store::open_in_memory().unwrap();
    let old = s.insert(&sample("old")).unwrap();
    enable(&mut s, limit(1));
    let replay = s.insert_capture(&sample("old"), true).unwrap();
    assert!(!replay.inserted);
    assert_eq!(replay.usage.favorites, 0);
    s.conn
        .execute_batch(
            "CREATE TRIGGER reject_favorite BEFORE INSERT ON favorites
        BEGIN SELECT RAISE(FAIL,'fixture'); END;",
        )
        .unwrap();
    let new = sample("double");
    assert_eq!(
        s.insert_capture(&new, true).unwrap_err().code,
        ErrorCode::StorageUnavailable
    );
    assert_eq!(s.usage().unwrap(), old.usage);
    assert_eq!(s.get(old.clip_id).unwrap().unwrap().snapshot, sample("old"));
    s.conn
        .execute_batch("DROP TRIGGER reject_favorite")
        .unwrap();
    let ack = s.insert_capture(&new, true).unwrap();
    assert!(ack.inserted);
    assert_eq!((ack.usage.items, ack.usage.favorites), (1, 1));
    let timestamp: i64 = s
        .conn
        .query_row(
            "SELECT favorited_at_ms FROM favorites WHERE clip_id=?1",
            [ack.clip_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(timestamp, new.captured_at_ms);
    assert_eq!(
        s.insert_capture(&sample("over"), true).unwrap_err().code,
        ErrorCode::CapacityExceeded
    );
    s.set_favorite(ack.clip_id, false, 456).unwrap();
    let replay = s.insert_capture(&new, true).unwrap();
    assert!(!replay.inserted);
    assert_eq!(replay.clip_id, ack.clip_id);
    assert_eq!(replay.usage.favorites, 0);
}

#[test]
#[cfg(windows)]
fn restore_publication_does_not_replace_a_concurrently_created_file() {
    let dir = std::env::temp_dir().join(format!("publish-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let staged = dir.join("restoring.sqlite3");
    let target = dir.join("history.sqlite3");
    drop(Store::open(&staged).unwrap());
    let bytes = std::fs::read(&staged).unwrap();
    std::fs::write(&target, b"concurrent").unwrap();
    let lease = transfer_backup::restore_lease(&staged).unwrap();
    assert!(transfer_backup::publish_restored(&staged, &target, lease, || {}).is_err());
    assert_eq!(std::fs::read(target).unwrap(), b"concurrent");
    assert_eq!(std::fs::read(staged).unwrap(), bytes);
}

#[test]
#[cfg(windows)]
fn restore_publication_refuses_a_substituted_database_after_validation() {
    let dir = std::env::temp_dir().join(format!("restore-swap-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let staged = dir.join("restoring.sqlite3");
    let saved = dir.join("validated.sqlite3");
    let target = dir.join("history.sqlite3");
    drop(Store::open(&staged).unwrap());
    let bytes = std::fs::read(&staged).unwrap();
    let lease = transfer_backup::restore_lease(&staged).unwrap();
    let result = transfer_backup::publish_restored(&staged, &target, lease, || {
        std::fs::rename(&staged, &saved).unwrap();
        std::fs::write(&staged, b"replacement").unwrap();
    });
    assert!(result.is_err());
    assert!(!target.exists());
    assert_eq!(std::fs::read(saved).unwrap(), bytes);
    assert_eq!(std::fs::read(staged).unwrap(), b"replacement");
}

#[test]
fn policy_and_tag_dtos_reject_extra_fields() {
    use serde_json::{from_value, json, to_value};
    let policy = RetentionPolicy::default();
    let mut value = to_value(policy).unwrap();
    assert_eq!(
        from_value::<RetentionPolicy>(value.clone()).unwrap(),
        policy
    );
    value["unknown"] = json!(true);
    assert!(from_value::<RetentionPolicy>(value).is_err());
    assert!(from_value::<TagCount>(json!({"name":"tag","count":1,"unknown":true})).is_err());
    assert!(from_value::<tags::ClipTags>(json!({"clip_id":"1","tags":[],"unknown":true})).is_err());
}

#[test]
fn cannot_arm_cleanup_on_a_corrupt_row_even_if_it_is_not_a_victim_yet() {
    let mut store = Store::open_in_memory().unwrap();
    store.insert(&sample("old")).unwrap();
    let review = store.preview_retention(limit(2)).unwrap();
    assert_eq!(review.remove_items, 0);
    store
        .conn
        .execute_batch("UPDATE clips SET omitted_formats_json='{'")
        .unwrap();
    assert_eq!(
        store.apply_retention(&review.token).unwrap_err().code,
        ErrorCode::StorageUnavailable
    );
    assert!(!store.retention_policy().unwrap().enabled);
    assert_eq!(store.usage().unwrap().items, 1);
}

#[test]
fn capture_cannot_evict_a_damaged_target_after_startup() {
    let mut store = Store::open_in_memory().unwrap();
    let old = store.insert(&sample("old")).unwrap();
    enable(&mut store, limit(1));
    store
        .conn
        .execute_batch("UPDATE payloads SET data=x'42000000'")
        .unwrap();
    assert_eq!(
        store.insert(&sample("new")).unwrap_err().code,
        ErrorCode::StorageUnavailable
    );
    assert_eq!(store.usage().unwrap(), old.usage);
    let value: String = store
        .conn
        .query_row("SELECT capture_id FROM clips", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "old");
}

#[test]
fn unbrowsable_capture_metadata_is_rejected_before_eviction() {
    let mut store = Store::open_in_memory().unwrap();
    let old = store.insert(&sample("old")).unwrap();
    enable(&mut store, limit(1));
    let mut bad = sample("bad");
    bad.source_confidence = SourceConfidence::Owner;
    bad.source_process = Some("x".repeat(1025));
    assert_eq!(
        store.insert(&bad).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    bad.source_process = Some("x".repeat(1024));
    bad.omitted_formats = vec!["x".repeat(257)];
    assert_eq!(
        store.insert(&bad).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        store.get(old.clip_id).unwrap().unwrap().snapshot,
        sample("old")
    );
    bad.omitted_formats = vec!["x".repeat(256)];
    assert!(store.insert(&bad).unwrap().inserted);
}

#[test]
fn non_text_payload_metadata_must_be_browsable_before_cleanup() {
    for damage in [
        "PRAGMA ignore_check_constraints=ON; UPDATE payloads SET format_name=x'ff'",
        "UPDATE payloads SET data='abcd'",
        "DELETE FROM payloads",
    ] {
        let mut store = Store::open_in_memory().unwrap();
        let mut clip = sample("html");
        clip.payloads[0] = Payload {
            format_name: "HTML Format".into(),
            data: b"html".to_vec(),
        };
        store.insert(&clip).unwrap();
        let preview = store.preview_retention(limit(1)).unwrap();
        store.conn.execute_batch(damage).unwrap();
        assert_eq!(
            store.apply_retention(&preview.token).unwrap_err().code,
            ErrorCode::StorageUnavailable
        );
        assert!(!store.retention_policy().unwrap().enabled, "{damage}");
    }
}
