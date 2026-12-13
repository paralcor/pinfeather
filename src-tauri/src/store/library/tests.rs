use super::*;
use crate::store::{Payload, Snapshot, SourceConfidence};
use serde_json::json;

fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[test]
fn damaged_live_history_cannot_be_copied_or_appended() {
    let mut store = Store::open_in_memory().unwrap();
    let first = history(&mut store, Some("第一条"));
    let source = history(&mut store, Some("原始内容"));
    let saved = save(&mut store, sample()).unwrap();
    let id = source.parse().unwrap();
    for damage in [
        "UPDATE clips SET preview='预览不同' WHERE id=?1",
        "UPDATE clips SET preview='不同正文',text_full='不同正文' WHERE id=?1",
    ] {
        store.conn.execute(damage, [id]).unwrap();
        assert_eq!(
            store.get(id).unwrap_err().code,
            ErrorCode::StorageUnavailable
        );
        assert!(store.editor_paste_text(id).is_err());
        assert!(store
            .get_merged_utf16_text(&[first.parse().unwrap(), id])
            .is_err());
        let error = append(&mut store, &saved, vec![first.clone(), source.clone()]).unwrap_err();
        assert_eq!(error.code, ErrorCode::StorageUnavailable);
        assert_eq!(store.library(LibraryRequest::Load).unwrap(), saved);
    }
}

#[test]
fn mixed_materials_append_independent_png_between_text_and_link() {
    let mut store = Store::open_in_memory().unwrap();
    let saved = save(&mut store, sample()).unwrap();
    let png = crate::png_clip::sample_png(2, 3);
    let clip = image(&mut store, &png, false);
    let last = history(&mut store, Some("末尾"));
    let mixed = append(&mut store, &saved, vec![clip, last]).unwrap();
    let json = serde_json::to_value(&mixed).unwrap();
    assert_eq!(json["collections"][0]["items"][1]["png"]["bytes"], png.len());
    assert_eq!(mixed.collections[0].items[2].text, "末尾");
    store.clear_history().unwrap();
    assert_eq!(store.library(LibraryRequest::Load).unwrap(), mixed);
    let blob: Vec<u8> = store.conn.query_row("SELECT data FROM library_png", [], |r| r.get(0)).unwrap();
    assert_eq!(blob, png);
}

fn image(store: &mut Store, data: &[u8], dual: bool) -> String {
    let mut payloads = vec![Payload { format_name: "PNG".into(), data: data.to_vec() }];
    if dual {
        payloads.push(Payload { format_name: "CF_UNICODETEXT".into(), data: vec![65, 0, 0, 0] });
    }
    store.insert(&Snapshot {
        capture_id: id(), captured_at_ms: 123, source_process: None,
        source_confidence: SourceConfidence::Unknown, omitted_formats: vec![],
        payloads,
    }).unwrap().clip_id.to_string()
}

#[test]
fn mixed_materials_dual_format_atomicity_board_copy_and_last_reference() {
    let mut db = Store::open_in_memory().unwrap();
    let original = save(&mut db, sample()).unwrap();
    let png = crate::png_clip::sample_png(3, 2);
    let dual = image(&mut db, &png, true);
    let text = append(&mut db, &original, vec![dual.clone()]).unwrap();
    assert_eq!(text.collections[0].items[1].text, "A");
    let clip = image(&mut db, &png, false);
    let broken = image(&mut db, &crate::png_clip::adler_test_png(true), false);
    assert!(append(&mut db, &text, vec![clip, broken]).is_err());
    assert_eq!(db.library(LibraryRequest::Load).unwrap(), text);
    assert!(!db.conn.prepare("SELECT 1 FROM library_png").unwrap().exists([]).unwrap());
    let mut saved = db.library(LibraryRequest::AppendMixed {
        revision: text.revision.clone(),
        collection_id: text.collections[0].id.clone(),
        clip_ids: vec![dual.clone()], png_ids: vec![dual],
    }).unwrap();
    let item = saved.collections[0].items.last().unwrap().clone();
    let mut oversized = saved.clone();
    let image = oversized.collections[0].items.last_mut().unwrap();
    image.png.as_mut().unwrap().bytes = MAX_PNG_BYTES;
    let image = image.clone();
    oversized.collections[0].items.push(Item { id: id(), ..image.clone() });
    assert!(validate_contents(&oversized).is_ok());
    oversized.collections[0].items.push(Item { id: id(), ..image });
    assert_eq!(validate_contents(&oversized).unwrap_err().code, ErrorCode::CapacityExceeded);
    assert!(item.png.is_some());
    assert_eq!(db.material_png(&text.revision, &item.id).unwrap_err().code, ErrorCode::TargetChanged);
    assert!(db.material_png(&saved.revision, &saved.collections[0].items[0].id).is_err());
    for key in ["id", "bytes", "crc32"] {
        let mut forged = saved.clone();
        let reference = forged.collections[0].items.last_mut().unwrap().png.as_mut().unwrap();
        match key {
            "id" => reference.id = id(),
            "bytes" => reference.bytes += 1,
            _ => reference.crc32 ^= 1,
        }
        assert!(save(&mut db, forged).is_err());
        assert_eq!(db.library(LibraryRequest::Load).unwrap(), saved);
    }
    let copy = Item { id: id(), ..item.clone() };
    saved.collections.push(Collection { id: id(), name: "复制位置".into(), items: vec![copy.clone()] });
    let mut saved = save(&mut db, saved).unwrap();
    saved.collections.remove(0);
    let mut one = save(&mut db, saved).unwrap();
    assert!(db.material_png(&one.revision, &item.id).is_err());
    assert_eq!(db.material_png(&one.revision, &copy.id).unwrap(), png);
    one.collections.clear();
    save(&mut db, one).unwrap();
    assert!(!db.conn.prepare("SELECT 1 FROM library_png").unwrap().exists([]).unwrap());
}

#[test]
fn mixed_materials_v4_upgrade_backup_restore_and_corrupt_rejection() {
    let root = std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap()).join(id());
    std::fs::create_dir(&root).unwrap();
    let path = root.join("old.sqlite3");
    let mut db = Store::open(&path).unwrap();
    let old = save(&mut db, sample()).unwrap();
    transfer_policy::remove_schema_for_fixture(&db.conn);
    db.conn.execute_batch("DROP TABLE library_png; PRAGMA user_version=4;").unwrap();
    drop(db);
    let before = std::fs::read(&path).unwrap();
    let restored = root.join("restored-v4");
    Store::restore_to_new_directory(&path, &restored).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let mut copy = Store::open(&restored.join("history.sqlite3")).unwrap();
    assert_eq!(copy.library(LibraryRequest::Load).unwrap(), old);
    let mut db = Store::open(&path).unwrap();
    assert_eq!(db.library(LibraryRequest::Load).unwrap(), old);
    let png = crate::png_clip::sample_png(3, 2);
    let clip = image(&mut db, &png, false);
    let mixed = append(&mut db, &old, vec![clip]).unwrap();
    db.clear_history().unwrap();
    drop(db);
    let db = Store::open(&path).unwrap();
    let backup = root.join("backup.sqlite3");
    db.backup_to(&backup).unwrap();
    let restored = root.join("restored");
    Store::restore_to_new_directory(&backup, &restored).unwrap();
    let mut restored = Store::open(&restored.join("history.sqlite3")).unwrap();
    assert_eq!(restored.library(LibraryRequest::Load).unwrap(), mixed);
    let id = &mixed.collections[0].items[1].id;
    assert_eq!(restored.material_png(&mixed.revision, id).unwrap(), png);
    for sql in [
        "UPDATE library_png SET data=zeroblob(length(data))",
        "DELETE FROM library_png",
        "INSERT INTO library_png SELECT '00000000-0000-4000-8000-000000000001',crc32,data FROM library_png",
    ] {
        let corrupt = root.join(self::id());
        std::fs::copy(&backup, &corrupt).unwrap();
        Connection::open(&corrupt).unwrap().execute_batch(sql).unwrap();
        let before = std::fs::read(&corrupt).unwrap();
        let dest = root.join("denied");
        assert!(Store::restore_to_new_directory(&corrupt, &dest).is_err());
        assert!(!dest.exists());
        assert!(Store::open(&corrupt).is_err());
        assert_eq!(std::fs::read(&corrupt).unwrap(), before);
    }
    db.conn.execute_batch("UPDATE library_png SET data=zeroblob(length(data))").unwrap();
    assert!(db.material_png(&mixed.revision, id).is_err());
    assert!(db.backup_to(&root.join("denied.sqlite3")).is_err());
    assert!(!root.join("denied.sqlite3").exists());
}

#[test]
fn secure_media_batch_rejects_compressed_pixel_or_frame_work_before_commit() {
    let mut db = Store::open_in_memory().unwrap();
    let original = save(&mut db, sample()).unwrap();
    for (png, count) in [(crate::png_clip::sample_png(2048, 2048), 9),
                         (crate::png_clip::private_animation(128), 3)] {
        assert!(png.len() * count < MAX_COLLECTION_PNG);
        let ids = (0..count).map(|_| image(&mut db, &png, false)).collect();
        let result = append(&mut db, &original, ids);
        assert!(matches!(result, Err(e) if e.code == ErrorCode::CapacityExceeded));
        assert_eq!(load(&db.conn).unwrap(), original);
        assert!(!db.conn.prepare("SELECT 1 FROM library_png").unwrap().exists([]).unwrap());
    }
}

#[test]
fn secure_media_library_caps_new_work_but_keeps_existing_rows_readable() {
    let mut db = Store::open_in_memory().unwrap();
    let mut current = save(&mut db, sample()).unwrap();
    let png = crate::png_clip::private_animation(128);
    let source = image(&mut db, &png, false);
    for _ in 0..8 {
        current = append(&mut db, &current, vec![source.clone()]).unwrap();
    }
    let duplicate = current.collections[0].items[1].clone();
    current.collections[0].items.push(Item { id: id(), ..duplicate });
    current = save(&mut db, current).unwrap();
    assert!(matches!(append(&mut db, &current, vec![source]), Err(e) if e.code == ErrorCode::CapacityExceeded));
    let old = current.clone();
    let extra = insert_png(&db.conn, &png).unwrap();
    current.collections[0].items.push(Item { id: id(), text: String::new(), png: Some(extra) });
    db.conn.execute("UPDATE library SET snapshot=?1", [serde_json::to_string(&current).unwrap()]).unwrap();
    let backup = std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap()).join(id());
    db.backup_to(&backup).unwrap();
    assert_eq!(Store::open(&backup).unwrap().library(LibraryRequest::Load).unwrap(), current);
    assert_eq!(save(&mut db, old.clone()).unwrap().collections, old.collections);
}

#[test]
fn secure_media_backup_decodes_only_once_across_duplicate_references_and_readback() {
    let mut store = Store::open_in_memory().unwrap();
    let original = save(&mut store, sample()).unwrap();
    let png = crate::png_clip::private_animation(2);
    let source = image(&mut store, &png, false);
    let saved = append(&mut store, &original, vec![source.clone(), source]).unwrap();
    let refs: Vec<_> = references(&saved).collect();
    assert_eq!(refs[0], refs[1]);
    let decoded = std::rc::Rc::new(std::cell::Cell::new(0));
    let value = decoded.clone();
    BEFORE_DECODE.set(Some(Box::new(move || {
        value.set(1);
        BEFORE_DECODE.set(Some(Box::new(move || value.set(2))));
    })));
    let backup = std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap()).join(id());
    store.backup_to(&backup).unwrap();
    BEFORE_DECODE.take();
    assert_eq!(decoded.get(), 1, "readback must compare exact bytes against the checked snapshot");
    let before = std::fs::read(&backup).unwrap();
    let stopping = std::rc::Rc::new(std::cell::Cell::new(false));
    let signal = stopping.clone();
    BEFORE_DECODE.set(Some(Box::new(move || signal.set(true))));
    let opening = Store::open_while(&backup, || Ok(()), &|| panic!("late writable open"), &|| {
        if stopping.get() { return Err(unavailable()); }
        Ok(())
    });
    assert!(stopping.get() && opening.is_err());
    assert_eq!(std::fs::read(&backup).unwrap(), before);
    let loaded = Store::open(&backup).unwrap();
    assert_eq!(loaded.material_png(&saved.revision, &saved.collections[0].items[1].id).unwrap(), png);
}

fn sample() -> Library {
    Library {
        revision: "0".into(),
        collections: vec![Collection {
            id: id(),
            name: "链接".into(),
            items: vec![Item {
                png: None,
                id: id(),
                text: "https://example.org".into(),
            }],
        }],
        templates: vec![Template {
            id: id(),
            name: "笔记".into(),
            body: "{{标题}}\n{{材料}}".into(),
        }],
    }
}

fn save(store: &mut Store, library: Library) -> ContractResult<Library> {
    store.library(LibraryRequest::Save { library })
}

fn append(store: &mut Store, library: &Library, clip_ids: Vec<String>) -> ContractResult<Library> {
    store.library(LibraryRequest::Append {
        revision: library.revision.clone(),
        collection_id: library.collections[0].id.clone(),
        clip_ids,
    })
}

fn history(store: &mut Store, text: Option<&str>) -> String {
    let payload = match text {
        Some(text) => Payload {
            format_name: "CF_UNICODETEXT".into(),
            data: text
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect(),
        },
        None => Payload {
            format_name: "PNG".into(),
            data: b"\x89PNG\r\n\x1a\n".to_vec(),
        },
    };
    store
        .insert(&Snapshot {
            capture_id: id(),
            captured_at_ms: 123,
            source_process: None,
            source_confidence: SourceConfidence::Unknown,
            omitted_formats: vec![],
            payloads: vec![payload],
        })
        .unwrap()
        .clip_id
        .to_string()
}

#[test]
fn strict_wire_shape_and_round_trip() {
    for request in [
        LibraryRequest::Load,
        LibraryRequest::Save { library: sample() },
        LibraryRequest::AppendMixed {
            revision: "0".into(), collection_id: id(), clip_ids: vec!["1".into()], png_ids: vec!["1".into()],
        },
        LibraryRequest::Append {
            revision: "0".into(),
            collection_id: id(),
            clip_ids: vec!["7".into()],
        },
    ] {
        let mut wire = serde_json::to_value(&request).unwrap();
        assert_eq!(
            serde_json::from_value::<LibraryRequest>(wire.clone()).unwrap(),
            request
        );
        wire["extra"] = json!(false);
        assert!(serde_json::from_value::<LibraryRequest>(wire).is_err());
    }
    for invalid_ref in [
        json!(null),
        json!([id(), 12, 34]),
        json!({"id":id(),"bytes":12,"crc32":34,"data":"arbitrary"}),
    ] {
        let mut wire = json!({"op":"save","library":sample()});
        wire["library"]["collections"][0]["items"][0]["png"] = invalid_ref;
        assert!(serde_json::from_value::<LibraryRequest>(wire).is_err());
    }
    for invalid in [
        json!(["load"]),
        json!(["save", sample()]),
        json!(["append", "0", id(), ["1"]]),
        json!({"op":0}),
        json!({"op":"load","library":null}),
        json!({"op":"save","library":["0",[],[]]}),
        json!({"op":"save","library":{"revision":"0","collections":[[id(),"a",[]]],"templates":[]}}),
        json!({"op":"save","library":{"revision":"0","collections":[],"templates":[],"secret":true}}),
        json!({"op":"append","revision":0,"collection_id":id(),"clip_ids":["1"]}),
        json!({"op":"append","revision":"0","collection_id":id(),"clip_ids":[1]}),
    ] {
        assert!(
            serde_json::from_value::<LibraryRequest>(invalid.clone()).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn copy_preserves_unicode_and_order_survives_deletion_and_rejects_stale_writers() {
    let mut store = Store::open_in_memory().unwrap();
    assert_eq!(store.library(LibraryRequest::Load).unwrap().revision, "0");
    let saved = save(&mut store, sample()).unwrap();
    assert_eq!(saved.revision, "1");
    let full = "中文😀\r\n".repeat(5000);
    let a = history(&mut store, Some(&full));
    let b = history(&mut store, Some("  code\n"));
    let updated = append(&mut store, &saved, vec![b.clone(), a.clone(), b]).unwrap();
    assert_eq!(updated.revision, "2");
    let items = &updated.collections[0].items;
    assert_eq!(items.len(), 4);
    assert_eq!(items[1].text, "  code\n");
    assert_eq!(items[2].text, full);
    assert_ne!(items[1].id, items[2].id);
    assert_eq!(items[1].text, items[3].text);
    assert_ne!(items[1].id, items[3].id);
    assert_eq!(
        append(&mut store, &saved, vec![a.clone()])
            .unwrap_err()
            .code,
        ErrorCode::TargetChanged
    );
    assert_eq!(
        save(&mut store, saved).unwrap_err().code,
        ErrorCode::TargetChanged
    );
    assert!(store.delete(a.parse().unwrap()).unwrap());
    assert_eq!(store.clear_history().unwrap().0, 1);
    assert_eq!(store.library(LibraryRequest::Load).unwrap(), updated);
}

#[test]
fn append_failures_leave_the_whole_library_unchanged() {
    let mut store = Store::open_in_memory().unwrap();
    let saved = save(&mut store, sample()).unwrap();
    let a = history(&mut store, Some("keep"));
    let png = history(&mut store, None);
    let large = history(&mut store, Some(&"x".repeat(256 * 1024 + 1)));
    for (bad, code) in [
        (png, ErrorCode::InvalidInput),
        ("009".into(), ErrorCode::InvalidInput),
        ("999".into(), ErrorCode::NotFound),
        (large, ErrorCode::CapacityExceeded),
    ] {
        assert_eq!(
            append(&mut store, &saved, vec![a.clone(), bad])
                .unwrap_err()
                .code,
            code
        );
    }
    assert!(append(&mut store, &saved, vec![]).is_err());
    assert_eq!(
        append(&mut store, &saved, vec![a; 100]).unwrap_err().code,
        ErrorCode::CapacityExceeded
    );
    store.conn.execute_batch("CREATE TRIGGER fail_write AFTER UPDATE ON library BEGIN SELECT RAISE(FAIL, 'secret'); END;").unwrap();
    let error = save(&mut store, saved.clone()).unwrap_err();
    assert_eq!(error.code, ErrorCode::StorageUnavailable);
    assert!(!error.message.contains("secret"));
    assert_eq!(store.library(LibraryRequest::Load).unwrap(), saved);
}

#[test]
fn rejects_invalid_ids_names_templates_and_capacity_without_writing() {
    let mut store = Store::open_in_memory().unwrap();
    let before = store.library(LibraryRequest::Load).unwrap();
    let bad_inputs: &[fn(&mut Library)] = &[
        |l| l.revision = "00".into(),
        |l| l.collections[0].id = "not-uuid".into(),
        |l| l.collections[0].items[0].id = l.templates[0].id.clone(),
        |l| l.collections[0].items[0].text = "x\0y".into(),
        |l| l.collections[0].items[0].text = "\n".into(),
        |l| l.collections[0].items[0].text = "x".repeat(256 * 1024 + 1),
        |l| l.collections[0].name = " ".into(),
        |l| l.templates[0].name = "字".repeat(81),
        |l| l.templates[0].body = "{{参数}}".into(),
        |l| l.templates[0].body = format!("{}{{{{材料}}}}", "x".repeat(32 * 1024)),
        |l| l.collections = (0..65).map(|_| sample().collections.remove(0)).collect(),
        |l| l.templates = (0..65).map(|_| sample().templates.remove(0)).collect(),
        |l| {
            l.collections[0].items = (0..101)
                .map(|_| Item {
                    png: None,
                    id: id(),
                    text: "x".into(),
                })
                .collect()
        },
    ];
    for (index, invalidate) in bad_inputs.iter().enumerate() {
        let mut library = sample();
        invalidate(&mut library);
        assert!(save(&mut store, library).is_err(), "case {index}");
    }
    assert_eq!(store.library(LibraryRequest::Load).unwrap(), before);
}

#[test]
fn malformed_revisions_are_not_conflicts_and_maximum_does_not_wrap() {
    let mut store = Store::open_in_memory().unwrap();
    let mut library = sample();
    for bad in ["00", "+0", " 0", "-1", "18446744073709551616"] {
        library.revision = bad.into();
        assert_eq!(
            save(&mut store, library.clone()).unwrap_err().code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            append(&mut store, &library, vec!["1".into()])
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }
    library.revision = u64::MAX.to_string();
    store
        .conn
        .execute(
            "UPDATE library SET snapshot = ?1",
            [serde_json::to_string(&library).unwrap()],
        )
        .unwrap();
    assert_eq!(
        save(&mut store, library.clone()).unwrap_err().code,
        ErrorCode::CapacityExceeded
    );
    assert_eq!(store.library(LibraryRequest::Load).unwrap(), library);
}

#[test]
fn total_budget_counts_exact_utf8_json_including_escaping_and_new_revision() {
    let mut store = Store::open_in_memory().unwrap();
    let mut library = sample();
    library.templates[0].name = "字".repeat(80);
    library.templates[0].body = format!("{}{{{{材料}}}}", "x".repeat(32 * 1024 - "{{材料}}".len()));
    let items = &mut library.collections[0].items;
    items[0].text = "\\".repeat(256 * 1024);
    items.extend((0..14).map(|_| Item {
        png: None,
        id: id(),
        text: "a".repeat(256 * 1024),
    }));
    let excess = serde_json::to_vec(&library).unwrap().len() - 4 * 1024 * 1024;
    library.collections[0].items[1]
        .text
        .truncate(256 * 1024 - excess);
    let mut saved = save(&mut store, library).unwrap();
    assert_eq!(serde_json::to_vec(&saved).unwrap().len(), 4 * 1024 * 1024);
    saved.collections[0].items[1].text.push('a');
    assert_eq!(
        save(&mut store, saved).unwrap_err().code,
        ErrorCode::CapacityExceeded
    );
    assert_eq!(store.library(LibraryRequest::Load).unwrap().revision, "1");
}

#[test]
fn migration_out_of_space_rolls_back_and_can_retry() {
    use crate::store::{check_database, initialize_or_check, InitPermit, SchemaState};
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        &include_str!("../../../../tests/fixtures/history-schema-v1.sql").replace("\r\n", "\n"),
    )
    .unwrap();
    conn.execute_batch(
        "INSERT INTO clips VALUES (8,'old',123,'A','A',NULL,'unknown','[]',4);
                        INSERT INTO payloads VALUES (8,'CF_UNICODETEXT',1,4,x'41000000');",
    )
    .unwrap();
    let pages: i64 = conn
        .pragma_query_value(None, "page_count", |r| r.get(0))
        .unwrap();
    // Allow space for favorites, but not the library table.
    conn.pragma_update(None, "max_page_count", pages + 1)
        .unwrap();
    assert_eq!(
        initialize_or_check(&mut conn, InitPermit::Denied)
            .unwrap_err()
            .code,
        ErrorCode::StorageUnavailable
    );
    assert!(check_database(&conn).unwrap() == SchemaState::V1);
    assert!(!conn.table_exists(None, "favorites").unwrap());
    assert!(!conn.table_exists(None, "library").unwrap());
    conn.pragma_update(None, "max_page_count", pages + 20)
        .unwrap();
    initialize_or_check(&mut conn, InitPermit::Denied).unwrap();
    assert!(check_database(&conn).unwrap() == SchemaState::Current);
    let mut store = Store::from_connection(conn);
    assert_eq!(
        store.get(8).unwrap().unwrap().snapshot.payloads[0].data,
        [65, 0, 0, 0]
    );
    assert_eq!(store.library(LibraryRequest::Load).unwrap().revision, "0");
}
