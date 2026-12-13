use super::*;
use library::{Collection, Item, Library, LibraryRequest};
use transfer_policy::{allow_clip, clip_allowed, collection_allowed};

fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[test]
fn secure_media_cancel_staged_backup_preserves_newcomers_and_never_publishes() {
    let db = Store::open_in_memory().unwrap();
    let root = root();
    let target = root.join("final.sqlite3");
    let unrelated = root.join("unrelated.pending");
    std::fs::write(&unrelated, b"preserve").unwrap();
    let seen = std::cell::Cell::new(false);
    let cancel = || {
        if std::fs::read_dir(&root).unwrap().count() > 1 {
            seen.set(true);
            return Err(ContractError::new(ErrorCode::Busy, "test cancelled"));
        }
        Ok(())
    };
    assert!(matches!(db.backup_while(&target, &cancel), Err(e) if e.code == ErrorCode::Busy));
    assert!(seen.get());
    assert!(!target.exists());
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    assert_eq!(std::fs::read(&unrelated).unwrap(), b"preserve");

    let race = || {
        if std::fs::read_dir(&root).unwrap().count() > 1 && !target.exists() {
            std::fs::write(&target, b"do not overwrite").unwrap();
        }
        Ok(())
    };
    assert!(db.backup_while(&target, &race).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"do not overwrite");
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
}

#[cfg(windows)]
#[test]
fn followup_backup_has_no_writable_interval_after_readback() {
    use std::cell::Cell;
    use std::io::Write;
    let db = Store::open_in_memory().unwrap();
    let root = root();
    let target = root.join("backup.sqlite3");
    let frozen = Cell::new(false);
    let attempts = Cell::new(0);
    let changed = Cell::new(false);
    let tamper = || {
        for entry in std::fs::read_dir(&root).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "pending") || entry.metadata().unwrap().len() == 0 {
                continue;
            }
            let writer = std::fs::OpenOptions::new().write(true).open(&path);
            if frozen.get() {
                attempts.set(attempts.get() + 1);
                if let Ok(mut writer) = writer {
                    let before = entry.metadata().unwrap().len();
                    writer.write_all(b"!").unwrap();
                    writer.sync_all().unwrap();
                    assert_eq!(writer.metadata().unwrap().len(), before);
                    changed.set(true);
                }
            } else if writer.is_err() {
                frozen.set(true);
            }
        }
        Ok(())
    };
    let result = db.backup_while(&target, &tamper);
    assert!(frozen.get() && attempts.get() > 0);
    if changed.get() {
        assert!(result.is_err(), "published an in-place edit after validation");
        assert!(!target.exists());
    } else {
        result.unwrap();
        assert!(Store::open(&target).is_ok());
    }
}

#[cfg(windows)]
#[test]
fn followup_backup_rejects_a_writer_opened_before_readback() {
    let db = Store::open_in_memory().unwrap();
    let root = root();
    let target = root.join("backup.sqlite3");
    let held = std::cell::RefCell::new(None);
    let writer = || {
        if held.borrow().is_none() {
            for entry in std::fs::read_dir(&root).unwrap().flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "pending") {
                    held.replace(Some(std::fs::OpenOptions::new().write(true).open(&path).unwrap()));
                    break;
                }
            }
        }
        Ok(())
    };
    let result = db.backup_while(&target, &writer);
    assert!(held.borrow().is_some());
    assert!(result.is_err());
    assert!(!target.exists());
}

#[cfg(windows)]
#[test]
fn secure_media_backup_refuses_a_replaced_stage_without_deleting_either_file() {
    let db = Store::open_in_memory().unwrap();
    let root = root();
    let target = root.join("final.sqlite3");
    let moved = root.join("moved");
    let swap = || {
        if !moved.exists() {
            for entry in std::fs::read_dir(&root).unwrap().flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "pending")
                    && std::fs::rename(&path, &moved).is_ok() {
                    std::fs::write(path, b"other file").unwrap();
                    break;
                }
            }
        }
        Ok(())
    };
    let err = db.backup_while(&target, &swap).unwrap_err();
    assert!(err.message.contains(".pending"));
    assert!(!target.exists());
    assert!(moved.exists());
    let other = std::fs::read_dir(&root).unwrap().flatten().map(|e| e.path()).find(|p| p != &moved).unwrap();
    assert_eq!(std::fs::read(other).unwrap(), b"other file");
}

fn text(value: &str) -> Item {
    Item { id: id(), text: value.into(), png: None }
}

fn collection(items: Vec<Item>) -> Collection {
    Collection { id: id(), name: "合成材料".into(), items }
}

fn save(db: &mut Store, library: Library) -> Library {
    db.library(LibraryRequest::Save { library }).unwrap()
}

fn clip(db: &mut Store, value: &str, image: bool) -> i64 {
    let mut payloads = vec![Payload {
        format_name: "CF_UNICODETEXT".into(),
        data: value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect(),
    }];
    if image {
        payloads.push(Payload { format_name: "PNG".into(), data: crate::png_clip::sample_png(2, 2) });
    }
    db.insert(&Snapshot {
        capture_id: id(), captured_at_ms: 1, source_process: None,
        source_confidence: SourceConfidence::Unknown, omitted_formats: vec![],
        payloads,
    }).unwrap().clip_id
}

fn permissions(db: &Store, library: &Library) -> Vec<bool> {
    library.collections.iter().map(|c| collection_allowed(&db.conn, c).unwrap()).collect()
}

#[test]
fn transfer_policy_append_copy_edit_import_and_delete_are_bound_to_the_revision() {
    let mut db = Store::open_in_memory().unwrap();
    let local = clip(&mut db, "eligible", false);
    let denied = clip(&mut db, "restricted", false);
    let received = clip(&mut db, "remote", true);
    allow_clip(&db.conn, local).unwrap();
    db.conn.execute("INSERT INTO lan_received VALUES(?1)", [received]).unwrap();
    assert!(allow_clip(&db.conn, received).is_err());
    assert!(!clip_allowed(&db.conn, received).unwrap());
    assert!(clip_allowed(&db.conn, local).unwrap());
    assert!(!clip_allowed(&db.conn, denied).unwrap());
    let mut next = library::load(&db.conn).unwrap();
    next.collections = vec![collection(vec![text("written")]), collection(vec![]), collection(vec![])];
    let mut saved = save(&mut db, next);
    for (index, source) in [(0, local), (1, denied)] {
        saved = db.library(LibraryRequest::Append {
            revision: saved.revision,
            collection_id: saved.collections[index].id.clone(),
            clip_ids: vec![source.to_string()],
        }).unwrap();
    }
    let mut saved = db.library(LibraryRequest::AppendMixed {
        revision: saved.revision, collection_id: saved.collections[2].id.clone(),
        clip_ids: vec![received.to_string()], png_ids: vec![received.to_string()],
    }).unwrap();
    db.clear_history().unwrap();
    assert_eq!(permissions(&db, &saved), [true, false, false]);
    let mut forged = saved.collections[0].clone();
    forged.items[0].text = "not a snapshot".into();
    assert!(!collection_allowed(&db.conn, &forged).unwrap());
    let picture = saved.collections[2].items[0].clone();
    let mut moved = saved.collections[1].items.pop().unwrap();
    moved.text = "restricted after edit".into();
    saved.collections.push(collection(vec![moved]));
    saved.collections.push(collection(vec![text("restricted")]));
    saved.collections.push(collection(vec![text("restricted after edit")]));
    saved.collections.push(collection(vec![Item { id: id(), ..picture }]));
    saved.collections.push(collection(vec![text("eligible")]));
    saved.collections[0].items[0].text = "edited local".into();
    let saved = save(&mut db, saved);
    assert_eq!(permissions(&db, &saved), [true, false, false, false, false, false, false, true]);
    let tx = db.conn.transaction().unwrap();
    let mut imported = library::load(&tx).unwrap();
    imported.collections.push(collection(vec![text("remote import")]));
    let mut imported = library::replace(&tx, imported).unwrap();
    tx.commit().unwrap();
    assert_eq!(permissions(&db, &imported), [true, false, false, false, false, false, false, true, false]);
    assert!(db.library(LibraryRequest::Save { library: saved }).is_err());
    let original = imported.collections.last().unwrap().items[0].clone();
    imported.collections.push(collection(vec![Item { id: id(), ..original }]));
    let mut copied = save(&mut db, imported);
    assert!(!collection_allowed(&db.conn, copied.collections.last().unwrap()).unwrap());
    copied.collections.clear();
    save(&mut db, copied);
    for table in ["lan_allowed_clip", "lan_allowed_item", "lan_received", "library_png"] {
        assert!(!db.conn.prepare(&format!("SELECT 1 FROM {table}")).unwrap().exists([]).unwrap());
    }
}

#[test]
fn transfer_policy_v5_permissions_start_closed_and_upgrade_rolls_back() {
    let path = root().join("old.sqlite3");
    let mut db = Store::open(&path).unwrap();
    let source = clip(&mut db, "legacy", true);
    let mut lib = library::load(&db.conn).unwrap();
    lib.collections.push(collection(vec![text("old")]));
    let old = save(&mut db, lib);
    transfer_policy::remove_schema_for_fixture(&db.conn);
    db.conn.pragma_update(None, "user_version", 5).unwrap();
    drop(db);
    let old_bytes = std::fs::read(&path).unwrap();
    let calls = std::cell::Cell::new(0);
    assert!(Store::open_controlled(&path, || Ok(()), &|| {
        calls.set(calls.get()+1);
        calls.get() < 2
    }).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), old_bytes);
    let dest = path.parent().unwrap().join("restore-v5");
    Store::restore_to_new_directory(&path, &dest).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), old_bytes);
    for path in [path, dest.join("history.sqlite3")] {
        let db = Store::open(&path).unwrap();
        assert_eq!(library::load(&db.conn).unwrap(), old);
        assert!(!clip_allowed(&db.conn, source).unwrap());
        assert_eq!(permissions(&db, &old), [false]);
    }
}

#[test]
fn transfer_policy_raw_restore_and_backup_keep_grants_and_received_markers_but_no_peer() {
    let root = root();
    let live = root.join("live.sqlite3");
    let mut db = Store::open(&live).unwrap();
    let allowed = clip(&mut db, "eligible", true);
    let received = clip(&mut db, "received", false);
    let gone = clip(&mut db, "removed", false);
    allow_clip(&db.conn, allowed).unwrap();
    allow_clip(&db.conn, gone).unwrap();
    db.conn.execute("INSERT INTO lan_received VALUES(?1)", [received]).unwrap();
    db.conn.execute_batch("INSERT INTO lan_peer VALUES(1,'12345678123412341234123412341234',0,2,4,1,0,2)").unwrap();
    db.conn.execute("INSERT INTO lan_outbox(seq,clip_id) VALUES(1,?1)", [gone]).unwrap();
    db.conn.execute("INSERT INTO lan_outbox(seq,clip_id) VALUES(3,?1)", [allowed]).unwrap();
    db.delete(gone).unwrap();
    let mut lib = library::load(&db.conn).unwrap();
    lib.collections.push(collection(vec![text("created")]));
    let lib = save(&mut db, lib);
    let saved = db.library(LibraryRequest::AppendMixed {
        revision: lib.revision, collection_id: lib.collections[0].id.clone(),
        clip_ids: vec![allowed.to_string()], png_ids: vec![allowed.to_string()],
    }).unwrap();
    assert!(check_database(&db.conn).is_ok());
    let backup = root.join("backup.sqlite3");
    db.backup_to(&backup).unwrap();
    drop(db);
    let db = Store::open(&live).unwrap();
    let seq: i64 = db.conn.query_row("SELECT seq FROM lan_outbox", [], |r| r.get(0)).unwrap();
    assert_eq!(seq, 3);
    drop(db);
    for src in [&live, &backup] {
        let before = std::fs::read(src).unwrap();
        let target = root.join(id());
        Store::restore_to_new_directory(src, &target).unwrap();
        assert_eq!(std::fs::read(src).unwrap(), before);
        let mut copy = Store::open(&target.join("history.sqlite3")).unwrap();
        assert_eq!(permissions(&copy, &saved), [true]);
        assert!(clip_allowed(&copy.conn, allowed).unwrap());
        assert!(!clip_allowed(&copy.conn, received).unwrap());
        assert!(!clip_allowed(&copy.conn, gone).unwrap());
        assert_eq!(copy.conn.query_row("SELECT clip_id FROM lan_received", [], |r| r.get::<_, i64>(0)).unwrap(), received);
        assert!(clip(&mut copy, "after restore", false) > gone);
        for table in ["lan_peer", "lan_outbox"] {
            assert!(!copy.conn.prepare(&format!("SELECT 1 FROM {table}")).unwrap().exists([]).unwrap());
        }
    }
}

#[test]
fn transfer_policy_corrupt_grants_or_queue_block_open_restore_and_backup() {
    for damage in [
        "DROP TABLE lan_received",
        "INSERT INTO lan_received VALUES(1)",
        "UPDATE lan_allowed_item SET item_id='00000000-0000-4000-8000-000000000001'",
        "UPDATE lan_allowed_item SET fingerprint=(fingerprint+1)%4294967296",
        "INSERT INTO lan_outbox VALUES(4,1,NULL)",
        "INSERT INTO lan_outbox VALUES(2,2,NULL)",
        "INSERT INTO lan_outbox VALUES(2,1,NULL); DELETE FROM lan_peer",
        "PRAGMA ignore_check_constraints=ON; UPDATE lan_peer SET pair='INVALID'",
        "PRAGMA ignore_check_constraints=ON; INSERT INTO lan_outbox VALUES(2,1,x'01')",
    ] {
        let root = root();
        let path = root.join("damaged.sqlite3");
        let mut db = Store::open(&path).unwrap();
        let allowed = clip(&mut db, "allowed", false);
        clip(&mut db, "blocked", false);
        allow_clip(&db.conn, allowed).unwrap();
        let mut library = library::load(&db.conn).unwrap();
        library.collections.push(collection(vec![text("allowed")]));
        save(&mut db, library);
        db.conn.execute_batch("INSERT INTO lan_peer VALUES(1,'12345678123412341234123412341234',0,0,4,0,0,0)").unwrap();
        db.conn.execute_batch(damage).unwrap();
        db.conn.execute_batch("PRAGMA ignore_check_constraints=OFF").unwrap();
        let backup = root.join("backup.sqlite3");
        assert!(db.backup_to(&backup).is_err(), "{damage}");
        assert!(!backup.exists());
        drop(db);
        let before = std::fs::read(&path).unwrap();
        assert!(Store::open(&path).is_err(), "{damage}");
        let dest = root.join("restored");
        assert!(Store::restore_to_new_directory(&path, &dest).is_err(), "{damage}");
        assert!(!dest.exists());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

fn root() -> std::path::PathBuf {
    let path = std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap())
        .join(format!("transfer-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&path).unwrap();
    path
}

#[cfg(windows)]
#[test]
fn transfer_policy_backup_rejects_redirected_output_directory() {
    use std::os::windows::process::CommandExt;
    let dir = root();
    let redirect = dir.join("backups");
    let other = dir.join("unrelated");
    std::fs::create_dir(&other).unwrap();
    let made = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&redirect)
        .arg(&other)
        .creation_flags(0x08000000)
        .output()
        .unwrap();
    assert!(made.status.success());
    let db = Store::open_in_memory().unwrap();
    assert!(db.backup_to(&redirect.join("copy.sqlite3")).is_err());
    assert!(std::fs::read_dir(other).unwrap().next().is_none());
}

#[test]
fn transfer_policy_backup_omits_pair_and_queue_even_in_unused_pages() {
    let db = Store::open_in_memory().unwrap();
    let exists = db.conn.table_exists(None, "lan_outbox").unwrap();
    assert!(exists, "expected a versioned local outbox");
    let pair = "feef765412344321801189abcdef1234";
    let secret = b"DELETED_COLLECTION_NEVER_IN_BACKUP";
    db.conn.execute("INSERT INTO lan_peer VALUES(1,?1,0,0,2,0,0,0)", [pair]).unwrap();
    db.conn.execute("INSERT INTO lan_outbox(seq,body) VALUES(1,?1)", [secret.as_slice()]).unwrap();
    let root = root();
    let file = root.join("copy.sqlite3");
    db.backup_to(&file).unwrap();
    let raw = std::fs::read(&file).unwrap();
    for bytes in [pair.as_bytes(), secret.as_slice()] {
        assert!(!raw.windows(bytes.len()).any(|window| window == bytes));
    }
    assert_eq!(db.conn.query_row("SELECT pair FROM lan_peer", [], |r| r.get::<_, String>(0)).unwrap(), pair);
    assert_eq!(db.conn.query_row("SELECT body FROM lan_outbox", [], |r| r.get::<_, Vec<u8>>(0)).unwrap(), secret);
    assert!(db.backup_to(&file).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), raw);
    let restored = root.join("restored");
    Store::restore_to_new_directory(&file, &restored).unwrap();
    let restored = Store::open(&restored.join("history.sqlite3")).unwrap();
    for table in ["lan_peer", "lan_outbox"] {
        assert!(!restored.conn.prepare(&format!("SELECT 1 FROM {table}")).unwrap().exists([]).unwrap());
    }
}

#[test]
fn unrelated_edits_preserve_independent_grants_for_the_same_text() {
    let mut db = Store::open_in_memory().unwrap();
    let restricted = clip(&mut db, "same", false);
    let mut list = library::load(&db.conn).unwrap();
    list.collections = vec![collection(vec![text("same")]), collection(vec![])];
    let list = save(&mut db, list);
    let mut appended = db.library(LibraryRequest::Append {
        revision: list.revision, collection_id: list.collections[1].id.clone(),
        clip_ids: vec![restricted.to_string()],
    }).unwrap();
    assert_eq!(permissions(&db, &appended), [true, false]);
    appended.collections[0].name = "仅改名称".into();
    appended.collections.push(collection(vec![text("same")]));
    let mut renamed = save(&mut db, appended);
    assert_eq!(permissions(&db, &renamed), [true, false, false]);
    renamed.collections.truncate(1);
    let retained = save(&mut db, renamed);
    assert_eq!(permissions(&db, &retained), [true]);
}
