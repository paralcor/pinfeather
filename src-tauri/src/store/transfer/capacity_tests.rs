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
    assert!(matches!(result, Ok(Received::EmptyLibraryOverflow)));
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
    // Even a matching claim must not make a widest-revision-safe body disposable.
    let fingerprint = collection_fingerprint(A, message.seq, &message.body).unwrap();
    let rejected = Some(fingerprint.as_str());
    assert!(sender.blocked_collection(A, rejected).unwrap().is_none());
    assert_eq!(sender.discard_blocked_collection(A, message.seq, &fingerprint, rejected, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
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
        let blocked = sender.blocked_collection(A, None).unwrap().unwrap();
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
    let head = db.blocked_collection(A, None).unwrap().unwrap();
    assert_eq!(head.reason, "invalid");
    assert_eq!(head.seq, "1");
    assert_eq!(head.fingerprint.len(), 64);
    assert_eq!(db.blocked_collection(B, None).unwrap_err().code, ErrorCode::PermissionUnknown);
    assert_eq!(db.discard_blocked_collection(B, first, &head.fingerprint, None, || Ok(())).unwrap_err().code,
        ErrorCode::PermissionUnknown);
    assert_eq!(db.discard_blocked_collection(A, 0, &head.fingerprint, None, || Ok(())).unwrap_err().code,
        ErrorCode::InvalidInput);
    assert_eq!(db.discard_blocked_collection(A, second, &head.fingerprint, None, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);

    assert!(db.discard_blocked_collection(A, first, &head.fingerprint, None, || Err(unavailable())).is_err());
    assert_eq!(db.blocked_collection(A, None).unwrap().as_ref(), Some(&head));
    assert_eq!(db.device_queue(A).unwrap().skipped, 0);

    // A second defect at the same sequence must require its own confirmation.
    db.conn.execute("UPDATE lan_outbox SET body=x'5046' WHERE seq=1", []).unwrap();
    assert_eq!(db.discard_blocked_collection(A, first, &head.fingerprint, None, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    let changed = db.blocked_collection(A, None).unwrap().unwrap();
    assert_ne!(head, changed);
    db.conn.execute_batch("CREATE TRIGGER abort_count BEFORE UPDATE ON lan_peer
        BEGIN SELECT RAISE(ABORT, 'counter failure'); END;").unwrap();
    assert!(db.discard_blocked_collection(A, first, &changed.fingerprint, None, || Ok(())).is_err());
    assert_eq!(db.blocked_collection(A, None).unwrap().as_ref(), Some(&changed));
    db.conn.execute_batch("DROP TRIGGER abort_count").unwrap();
    db.discard_blocked_collection(A, first, &changed.fingerprint, None, || Ok(())).unwrap();
    assert_eq!(db.device_queue(A).unwrap(), Queue {
        collections: 1, clips: 1, skipped: 1, ..Queue::default()
    });
    assert_eq!(db.discard_blocked_collection(A, first, &changed.fingerprint, None, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    assert_eq!(db.discard_blocked_collection(A, second, &head.fingerprint, None, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    let new_head = db.blocked_collection(A, None).unwrap().unwrap();
    assert_eq!(new_head.seq, "2");
    db.discard_blocked_collection(A, second, &new_head.fingerprint, None, || Ok(())).unwrap();
    queue(&db, bad);
    assert!(db.blocked_collection(A, None).unwrap().is_none());
    assert_eq!(db.discard_blocked_collection(A, 3, &new_head.fingerprint, None, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    assert_eq!(next(&mut db).seq, 3);
    assert_eq!(db.conn.query_row("SELECT last_sent FROM lan_peer", [], |r| r.get::<_,i64>(0)).unwrap(), 0);
    db.acknowledge(A, 3).unwrap();
    assert_eq!(db.blocked_collection(A, None).unwrap().unwrap().seq, "4");
}

#[test]
fn queue_capacity_legacy_revision_carry_cannot_strand_the_following_history() {
    // This snapshot was legal to enqueue before the sender began reserving
    // space for the receiver's widest possible revision.
    let mut sender = paired();
    set_revision(&sender, 16);
    let original = save(&mut sender, large_collection(261_124));
    assert_eq!(original.revision, "17");
    assert_eq!(serde_json::to_vec(&original).unwrap().len(), LIMIT - 9);
    let body = legacy_body(261_124);
    let first = queue(&sender, &body);
    sender.insert_local(&snapshot("next"), false, true, Some(A)).unwrap();
    let message = next(&mut sender);
    assert_eq!(message.seq, first);
    assert_eq!(message.body, body);

    let mut fresh = paired();
    assert!(matches!(fresh.receive_transfer(A, copy(&message), 40), Ok(Received::Collection(_))));
    let mut projected = library::load(&fresh.conn).unwrap();
    assert_eq!(projected.revision, "1");
    assert_eq!(serde_json::to_vec(&projected).unwrap().len(), LIMIT);
    projected.revision = "10".into();
    assert_eq!(serde_json::to_vec(&projected).unwrap().len(), LIMIT + 1);

    let mut receiver = paired();
    set_revision(&receiver, 9);
    let empty = library::load(&receiver.conn).unwrap();
    assert!(empty.collections.is_empty() && empty.templates.is_empty());
    let result = receiver.receive_transfer(A, message, 41);
    assert!(matches!(result, Ok(Received::EmptyLibraryOverflow)));
    assert_eq!(library::load(&receiver.conn).unwrap(), empty);
    assert_eq!(check_pair(&receiver.conn, A).unwrap(), 0);
    assert_eq!(receiver.device_queue(A).unwrap(), Queue::default());

    // No ACK was returned. Retrying must keep the complete old snapshot.
    let retry = next(&mut sender);
    assert_eq!(retry.seq, first);
    assert_eq!(retry.body, body);
    assert_eq!(sender.device_queue(A).unwrap(), Queue {
        clips: 1, collections: 1, ..Queue::default()
    });
    let fingerprint = collection_fingerprint(A, first, &body).unwrap();
    let rejected = Some(fingerprint.as_str());
    let blocked = sender.blocked_collection(A, rejected).unwrap().unwrap();
    assert_eq!(blocked.reason, "peer_limit");
    assert_eq!(blocked.seq, first.to_string());
    assert_eq!(blocked.fingerprint, fingerprint);
    // Neither an old UI confirmation nor a mismatched receipt can authorize disposal.
    let for_other = collection_fingerprint(B, first, &body).unwrap();
    for stale in [None, Some(for_other.as_str())] {
        assert!(sender.blocked_collection(A, stale).unwrap().is_none());
        assert_eq!(sender.discard_blocked_collection(A, first, &fingerprint, stale, || Ok(())).unwrap_err().code,
            ErrorCode::TargetChanged);
    }
    for (seq, token) in [(first + 1, &fingerprint), (first, &for_other)] {
        assert_eq!(sender.discard_blocked_collection(A, seq, token, rejected, || Ok(())).unwrap_err().code,
            ErrorCode::TargetChanged);
    }
    assert!(sender.discard_blocked_collection(A, first, &fingerprint, rejected, || Err(unavailable())).is_err());
    assert_eq!(sender.blocked_collection(A, rejected).unwrap(), Some(blocked));
    sender.discard_blocked_collection(A, first, &fingerprint, rejected, || Ok(())).unwrap();
    assert_eq!(library::load(&sender.conn).unwrap(), original);
    assert_eq!(sender.device_queue(A).unwrap(), Queue { clips: 1, skipped: 1, ..Queue::default() });
    let history = next(&mut sender);
    assert_eq!(history.seq, first + 1);
    assert!(matches!(receiver.receive_transfer(A, history, 42), Ok(Received::History(_))));
    sender.acknowledge(A, first + 1).unwrap();
    assert_eq!(sender.device_queue(A).unwrap(), Queue { skipped: 1, sent: 1, ..Queue::default() });
}

#[test]
fn queue_capacity_peer_limit_receipt_cannot_follow_a_replacement_or_another_sequence() {
    let mut db = paired();
    let body = legacy_body(EXACT + 1);
    let first = queue(&db, &body);
    let second = queue(&db, &body);
    let fingerprint = collection_fingerprint(A, first, &body).unwrap();
    let rejected = Some(fingerprint.as_str());
    let head = db.blocked_collection(A, rejected).unwrap().unwrap();
    assert_eq!(head.reason, "peer_limit");
    db.conn.execute("UPDATE lan_outbox SET body=?1 WHERE seq=1", [legacy_body(EXACT + 2)]).unwrap();
    assert!(db.blocked_collection(A, rejected).unwrap().is_none());
    assert_eq!(db.discard_blocked_collection(A, first, &fingerprint, rejected, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    db.acknowledge(A, first).unwrap();
    let current = collection_fingerprint(A, second, &body).unwrap();
    assert!(db.blocked_collection(A, rejected).unwrap().is_none());
    assert_eq!(db.discard_blocked_collection(A, second, &current, rejected, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    assert_eq!(next(&mut db).body, body);
    assert_eq!(db.device_queue(A).unwrap(), Queue { collections: 1, sent: 1, ..Queue::default() });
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
    assert!(sender.blocked_collection(A, None).unwrap().is_none());
    let fingerprint = collection_fingerprint(A, 1, &body).unwrap();
    assert_eq!(sender.discard_blocked_collection(A, 1, &fingerprint, None, || Ok(())).unwrap_err().code,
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
    let head = db.blocked_collection(A, None).unwrap().unwrap();
    assert_eq!(head.reason, "too_large");
    db.discard_blocked_collection(A, seq, &head.fingerprint, None, || Ok(())).unwrap();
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
    let old: BlockedCollection = db.blocked_collection(A, None).unwrap().unwrap();

    // Another SQLite writer holds the head change uncommitted. The prior
    // inspection cannot become permission to drop whichever row comes next.
    let mut competing = Connection::open(&path).unwrap();
    let tx = competing.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
    tx.execute("DELETE FROM lan_outbox WHERE seq=?1", [checked(first).unwrap()]).unwrap();
    assert_eq!(db.discard_blocked_collection(A, first, &old.fingerprint, None, || Ok(())).unwrap_err().code, ErrorCode::Busy);
    tx.commit().unwrap();
    assert_eq!(db.discard_blocked_collection(A, first, &old.fingerprint, None, || Ok(())).unwrap_err().code,
        ErrorCode::TargetChanged);
    let current = db.blocked_collection(A, None).unwrap().unwrap();
    assert_eq!(current.seq, second.to_string());
    assert_ne!(current.fingerprint, old.fingerprint);
    assert_eq!(db.device_queue(A).unwrap(), Queue { collections: 1, ..Queue::default() });
}

#[test]
fn queue_capacity_rebinding_cannot_reuse_a_previous_confirmation() {
    let mut db = paired();
    let seq = queue(&db, b"PF1M");
    let head = db.blocked_collection(A, None).unwrap().unwrap();
    db.revoke_device(A).unwrap();
    db.bind_device(B).unwrap();
    assert_eq!(queue(&db, b"PF1M"), seq);
    assert_eq!(db.discard_blocked_collection(B, seq, &head.fingerprint, None, || Ok(())).unwrap_err().code,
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
        assert!(matches!(db.receive_transfer(A, Envelope { seq: 1, body }, 101)?, Received::Collection(_)));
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
    let mut db = paired();
    set_revision(&db, u64::MAX - 1);
    let packet = Envelope { seq: 1, body: overflow };
    let before = library::load(&db.conn).unwrap();
    assert!(matches!(db.receive_transfer(A, copy(&packet), 101), Ok(Received::EmptyLibraryOverflow)));
    assert_eq!(library::load(&db.conn).unwrap(), before);
    assert_eq!(db.conn.query_row("SELECT count(*) FROM library_png", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(check_pair(&db.conn, A).unwrap(), 0);
    assert_eq!(db.device_queue(A).unwrap(), Queue::default());

    // At u64::MAX there is no next revision to project. Never infer JSON overflow.
    set_revision(&db, u64::MAX);
    assert!(matches!(db.receive_transfer(A, packet, 102), Err(e) if e.code == ErrorCode::CapacityExceeded));
}
