use super::*;

const LIMIT: usize = 4 * 1024 * 1024;
const EXAMPLE: usize = 261_130;
const EXACT: usize = EXAMPLE - 25;

fn large_collection(last: usize) -> library::Collection {
    library::Collection {
        id: uuid::Uuid::new_v4().to_string(), name: "x".into(),
        items: (0..16).map(|i| library::Item {
            id: uuid::Uuid::new_v4().to_string(),
            text: "x".repeat(if i == 15 { last } else { 262_144 }), png: None,
        }).collect(),
    }
}

fn set_revision(db: &Store, revision: u64) {
    let mut empty = library::load(&db.conn).unwrap();
    empty.revision = revision.to_string();
    db.conn.execute("UPDATE library SET snapshot=?1", [serde_json::to_string(&empty).unwrap()]).unwrap();
}

fn save(db: &mut Store, item: library::Collection) -> library::Library {
    let mut current = library::load(&db.conn).unwrap();
    current.collections.push(item);
    db.library(LibraryRequest::Save { library: current }).unwrap()
}

fn legacy_body(last: usize) -> Vec<u8> {
    let mut message = wire::Builder::new(Some("x")).unwrap();
    for item in large_collection(last).items { message.text(&item.text).unwrap(); }
    message.finish().unwrap()
}

fn queue(db: &Store, body: &[u8]) -> u64 {
    let seq = reserve(&db.conn).unwrap();
    db.conn.execute("INSERT INTO lan_outbox(seq,body) VALUES(?1,?2)", params![seq, body]).unwrap();
    seq as u64
}

#[test]
fn queue_capacity_review_example_fails_empty_import_and_must_not_reserve_a_sequence() {
    let (mut sender, mut receiver) = (paired(), paired());
    set_revision(&sender, 16);
    let list = save(&mut sender, large_collection(EXAMPLE));
    assert_eq!(list.revision, "17");
    assert_eq!(serde_json::to_vec(&list).unwrap().len(), 4_194_301);
    let body = legacy_body(EXAMPLE);
    let result = receiver.receive_transfer(A, Envelope { seq: 1, body }, 42);
    assert!(matches!(result, Err(e) if e.code == ErrorCode::CapacityExceeded));
    assert_eq!(receiver.device_queue(A).unwrap(), Queue::default());
    assert!(library::load(&receiver.conn).unwrap().collections.is_empty());
    let result = sender.send_collection(A, &list.revision, &list.collections[0].id);
    assert!(matches!(result, Err(e) if e.code == ErrorCode::CapacityExceeded));
    assert_eq!(sender.device_queue(A).unwrap(), Queue::default());
    sender.insert_local(&snapshot("next"), false, true, Some(A)).unwrap();
    assert_eq!(next(&mut sender).seq, 1);
}

#[test]
fn queue_capacity_includes_the_widest_revision_and_allows_the_exact_limit() {
    let (mut sender, mut receiver) = (paired(), paired());
    set_revision(&receiver, u64::MAX - 1);
    let mut saved = save(&mut sender, large_collection(EXACT));
    let id = saved.collections[0].id.clone();
    sender.send_collection(A, &saved.revision, &id).unwrap();
    let message = next(&mut sender);
    assert!(matches!(receiver.receive_transfer(A, message, 55), Ok(Received::Collection(_))));
    let imported = library::load(&receiver.conn).unwrap();
    assert_eq!(imported.revision, u64::MAX.to_string());
    assert_eq!(serde_json::to_vec(&imported).unwrap().len(), LIMIT);
    saved.collections[0].items.last_mut().unwrap().text.push('x');
    let saved = sender.library(LibraryRequest::Save { library: saved }).unwrap();
    let result = sender.send_collection(A, &saved.revision, &id);
    assert!(matches!(result, Err(e) if e.code == ErrorCode::CapacityExceeded));
    assert_eq!(sender.device_queue(A).unwrap().collections, 1);
}

#[test]
fn queue_capacity_old_permanent_heads_stop_before_transport_without_being_removed() {
    for (body, expected) in [
        (legacy_body(EXAMPLE), ErrorCode::CapacityExceeded),
        (b"PF1M\0\0\0\x01x\x01\x02\0\0\0\x04oops".to_vec(), ErrorCode::InvalidInput),
        (b"PF1C\x01\x01\0\0\0\x04body".to_vec(), ErrorCode::InvalidInput),
    ] {
        let mut sender = paired();
        queue(&sender, &body);
        let result = sender.next_transfer(A, |_| true);
        assert!(matches!(result, Err(e) if e.code == expected));
        assert_eq!(sender.device_queue(A).unwrap().collections, 1);
        let blocked = sender.blocked_collection(A).unwrap().unwrap();
        assert_eq!(blocked.reason, if expected == ErrorCode::CapacityExceeded { "too_large" } else { "invalid" });
    }
}

#[test]
fn queue_capacity_only_discards_the_confirmed_snapshot_of_the_current_owner_and_head() {
    let mut db = paired();
    let bad = b"PF1M";
    let first = queue(&db, bad);
    let second = queue(&db, bad);
    db.insert_local(&snapshot("next"), false, true, Some(A)).unwrap();
    let head = db.blocked_collection(A).unwrap().unwrap();
    assert_eq!(head.reason, "invalid");
    assert_eq!(head.seq, "1");
    assert_eq!(head.fingerprint.len(), 64);
    assert_eq!(db.blocked_collection(B).unwrap_err().code, ErrorCode::PermissionUnknown);
    assert_eq!(db.discard_blocked_collection(B, first, &head.fingerprint, || Ok(())).unwrap_err().code,
        ErrorCode::PermissionUnknown);
    assert_eq!(db.discard_blocked_collection(A, 0, &head.fingerprint, || Ok(())).unwrap_err().code,
        ErrorCode::InvalidInput);
    assert_eq!(db.discard_blocked_collection(A, second, &head.fingerprint, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);

    assert!(db.discard_blocked_collection(A, first, &head.fingerprint, || Err(unavailable())).is_err());
    assert_eq!(db.blocked_collection(A).unwrap().as_ref(), Some(&head));
    assert_eq!(db.device_queue(A).unwrap().skipped, 0);

    // A second defect at the same sequence must require its own confirmation.
    db.conn.execute("UPDATE lan_outbox SET body=x'5046' WHERE seq=1", []).unwrap();
    assert_eq!(db.discard_blocked_collection(A, first, &head.fingerprint, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    let changed = db.blocked_collection(A).unwrap().unwrap();
    assert_ne!(head, changed);
    db.conn.execute_batch("CREATE TRIGGER abort_count BEFORE UPDATE ON lan_peer
        BEGIN SELECT RAISE(ABORT, 'counter failure'); END;").unwrap();
    assert!(db.discard_blocked_collection(A, first, &changed.fingerprint, || Ok(())).is_err());
    assert_eq!(db.blocked_collection(A).unwrap().as_ref(), Some(&changed));
    db.conn.execute_batch("DROP TRIGGER abort_count").unwrap();
    db.discard_blocked_collection(A, first, &changed.fingerprint, || Ok(())).unwrap();
    assert_eq!(db.device_queue(A).unwrap(), Queue {
        collections: 1, clips: 1, skipped: 1, ..Queue::default()
    });
    assert_eq!(db.discard_blocked_collection(A, first, &changed.fingerprint, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    assert_eq!(db.discard_blocked_collection(A, second, &head.fingerprint, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    let new_head = db.blocked_collection(A).unwrap().unwrap();
    assert_eq!(new_head.seq, "2");
    db.discard_blocked_collection(A, second, &new_head.fingerprint, || Ok(())).unwrap();
    queue(&db, bad);
    assert!(db.blocked_collection(A).unwrap().is_none());
    assert_eq!(db.discard_blocked_collection(A, 3, &new_head.fingerprint, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    assert_eq!(next(&mut db).seq, 3);
    assert_eq!(db.conn.query_row("SELECT last_sent FROM lan_peer", [], |r| r.get::<_,i64>(0)).unwrap(), 0);
    db.acknowledge(A, 3).unwrap();
    assert_eq!(db.blocked_collection(A).unwrap().unwrap().seq, "4");
}

#[test]
fn queue_capacity_legacy_payload_that_fits_an_empty_library_survives_remote_rejection() {
    let (mut sender, mut receiver) = (paired(), paired());
    let body = legacy_body(EXACT + 1);
    queue(&sender, &body);
    collection(&mut receiver);
    let msg = next(&mut sender);
    assert!(matches!(receiver.receive_transfer(A, copy(&msg), 99),
        Err(e) if e.code == ErrorCode::CapacityExceeded));
    assert_eq!(receiver.device_queue(A).unwrap().received, 0);
    assert_eq!(library::load(&receiver.conn).unwrap().collections.len(), 1);
    assert!(sender.blocked_collection(A).unwrap().is_none());
    assert_eq!(sender.discard_blocked_collection(A, 1, &"0".repeat(64), || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    assert_eq!(sender.device_queue(A).unwrap(), Queue { collections: 1, ..Queue::default() });
    assert_eq!(next(&mut sender).body, body);
    let mut current = library::load(&receiver.conn).unwrap();
    current.collections.clear();
    receiver.library(LibraryRequest::Save { library: current }).unwrap();
    assert!(matches!(receiver.receive_transfer(A, msg, 100), Ok(Received::Collection(_))));
}

#[test]
fn queue_capacity_old_oversize_can_be_discarded_without_affecting_the_following_clip() {
    let mut db = paired();
    let seq = queue(&db, &legacy_body(EXAMPLE));
    db.insert_local(&snapshot("queued"), false, true, Some(A)).unwrap();
    let head = db.blocked_collection(A).unwrap().unwrap();
    assert_eq!(head.reason, "too_large");
    db.discard_blocked_collection(A, seq, &head.fingerprint, || Ok(())).unwrap();
    assert_eq!(next(&mut db).seq, 2);
    assert_eq!(db.device_queue(A).unwrap(), Queue { clips: 1, skipped: 1, ..Queue::default() });
}

#[test]
fn queue_capacity_locked_writer_and_changed_head_never_authorize_a_stale_discard() {
    let path = receive_root().join("queue.sqlite3");
    let mut db = Store::open(&path).unwrap();
    db.bind_device(A).unwrap();
    let first = queue(&db, b"PF1M");
    let second = queue(&db, b"PF1M");
    let old: BlockedCollection = db.blocked_collection(A).unwrap().unwrap();

    // Another SQLite writer holds the head change uncommitted. The prior
    // inspection cannot become permission to drop whichever row comes next.
    let mut competing = Connection::open(&path).unwrap();
    let tx = competing.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
    tx.execute("DELETE FROM lan_outbox WHERE seq=?1", [checked(first).unwrap()]).unwrap();
    assert_eq!(db.discard_blocked_collection(A, first, &old.fingerprint, || Ok(())).unwrap_err().code, ErrorCode::Busy);
    tx.commit().unwrap();
    assert_eq!(db.discard_blocked_collection(A, first, &old.fingerprint, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    let current = db.blocked_collection(A).unwrap().unwrap();
    assert_eq!(current.seq, second.to_string());
    assert_ne!(current.fingerprint, old.fingerprint);
    assert_eq!(db.device_queue(A).unwrap(), Queue { collections: 1, ..Queue::default() });
}

#[test]
fn queue_capacity_rebinding_cannot_reuse_a_previous_confirmation() {
    let mut db = paired();
    let seq = queue(&db, b"PF1M");
    let head = db.blocked_collection(A).unwrap().unwrap();
    db.revoke_device(A).unwrap();
    db.bind_device(B).unwrap();
    assert_eq!(queue(&db, b"PF1M"), seq);
    assert_eq!(db.discard_blocked_collection(B, seq, &head.fingerprint, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    assert_eq!(db.device_queue(B).unwrap().collections, 1);
}

#[test]
fn queue_capacity_projection_matches_real_png_reference_escaping_and_truncated_title() {
    let name = "😀".repeat(80);
    let message = |length: usize| {
        let mut builder = wire::Builder::new(Some(&name)).unwrap();
        builder.image(&crate::png_clip::private_animation(2)).unwrap();
        for _ in 0..15 { builder.text(&"x".repeat(262_144)).unwrap(); }
        builder.text(&format!("{}\n\"\\\u{1}", "x".repeat(length))).unwrap();
        builder.finish().unwrap()
    };
    let import = |body| {
        let mut db = paired();
        set_revision(&db, u64::MAX - 1);
        db.receive_transfer(A, Envelope { seq: 1, body }, 101)?;
        let current = library::load(&db.conn)?;
        assert_eq!(current.collections[0].name.chars().count(), 80);
        assert!(current.collections[0].items[0].png.is_some());
        Ok::<_,ContractError>(serde_json::to_vec(&current).unwrap().len())
    };
    let exact = LIMIT - import(message(0)).unwrap();
    let fits = message(exact);
    super::super::queue::check(&fits, u64::MAX).unwrap();
    assert_eq!(import(fits).unwrap(), LIMIT);
    let overflow = message(exact + 1);
    assert_eq!(super::super::queue::check(&overflow, u64::MAX).unwrap_err().code,
        ErrorCode::CapacityExceeded);
    assert_eq!(import(overflow).unwrap_err().code, ErrorCode::CapacityExceeded);
}
