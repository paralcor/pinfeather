use super::*;
use crate::store::library::LibraryRequest;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn snapshot(text: &str) -> Snapshot {
    Snapshot {
        capture_id: uuid::Uuid::new_v4().to_string(), captured_at_ms: 42,
        source_process: Some("example.exe".into()), source_confidence: SourceConfidence::Owner,
        omitted_formats: vec!["private/format".into()],
        payloads: vec![Payload { format_name: "CF_UNICODETEXT".into(),
            data: text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect() }],
    }
}

fn paired() -> Store {
    let db = Store::open_in_memory().unwrap();
    db.conn.execute("INSERT INTO lan_peer VALUES(1,?1,0,0,1,0,0,0)", [A]).unwrap();
    db
}

#[test]
fn admitted_local_capture_and_its_delivery_reference_commit_together() {
    let mut db = paired();
    let clip = snapshot("to send");
    db.conn.execute_batch("CREATE TRIGGER fail_queue BEFORE INSERT ON lan_outbox
        BEGIN SELECT RAISE(ABORT, 'simulated failure'); END;").unwrap();
    assert!(db.insert_local(&clip, false, true, Some(A)).is_err());
    assert_eq!(db.usage().unwrap().items, 0);
    db.conn.execute_batch("DROP TRIGGER fail_queue").unwrap();
    let id = db.insert_local(&clip, false, true, Some(A)).unwrap().clip_id;
    let retry = db.insert_local(&clip, false, true, Some(A)).unwrap();
    assert!(!retry.inserted);
    assert_eq!(retry.clip_id, id);
    assert!(transfer_policy::clip_allowed(&db.conn, id).unwrap());
    let row: (i64, i64) = db.conn.query_row("SELECT seq, clip_id FROM lan_outbox",
        [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    assert_eq!(row, (1, id));
}

fn next(db: &mut Store) -> Envelope {
    db.next_transfer(A, |_| true).unwrap().unwrap()
}

fn copy(msg: &Envelope) -> Envelope {
    Envelope { seq: msg.seq, body: msg.body.clone() }
}

#[test]
fn new_only_and_privacy_skips_do_not_block_ordinary_local_history() {
    let mut db = paired();
    for (body, allowed, pair) in [
        ("offline", true, None),
        ("private", false, Some(A)),
        ("grant 0123456789ab4def8123456789abcdef.0123456789ab4defa123456789abcdef", true, Some(A)),
    ] {
        db.insert_local(&snapshot(body), false, allowed, pair).unwrap();
    }
    let mut html = snapshot("not transmitted");
    html.payloads[0] = Payload { format_name: "HTML Format".into(), data: b"<p>only</p>".to_vec() };
    db.insert_local(&html, false, true, Some(A)).unwrap();
    db.insert_local(&snapshot("now excluded"), false, true, Some(A)).unwrap();
    assert!(db.next_transfer(A, |owner| owner != Some("example.exe")).unwrap().is_none());
    assert_eq!(db.device_queue(A).unwrap(), Queue { skipped: 4, ..Queue::default() });
    assert_eq!(db.usage().unwrap().items, 5);
    assert!(!transfer_policy::clip_allowed(&db.conn, 2).unwrap());
    assert!(!transfer_policy::clip_allowed(&db.conn, 3).unwrap());
}

#[test]
fn a_deleted_local_clip_cannot_be_read_again_and_an_in_flight_ack_cannot_skip_a_live_entry() {
    let mut db = paired();
    let first = db.insert_local(&snapshot("1"), false, true, Some(A)).unwrap();
    let second = db.insert_local(&snapshot("2"), false, true, Some(A)).unwrap();
    let in_flight = next(&mut db);
    assert!(db.acknowledge(A, 2).is_err());
    assert!(db.acknowledge(B, 1).is_err());
    assert!(db.acknowledge(A, 3).is_err());
    assert!(db.delete(first.clip_id).unwrap());
    assert_eq!(next(&mut db).seq, 2);
    db.acknowledge(A, in_flight.seq).unwrap();
    assert!(db.acknowledge(A, in_flight.seq).is_err());
    db.delete(second.clip_id).unwrap();
    assert!(db.next_transfer(A, |_| true).unwrap().is_none());
    assert_eq!(db.device_queue(A).unwrap().sent, 1);
}

#[test]
fn only_visible_text_and_image_cross_the_wire_and_lost_ack_cannot_resurrect_deleted_history() {
    let (mut sender, mut receiver) = (paired(), paired());
    let mut clip = snapshot("https://example.invalid/示例?a=1😀");
    clip.payloads.push(Payload { format_name: "HTML Format".into(), data: b"<i>private</i>".to_vec() });
    clip.payloads.push(Payload { format_name: "PNG".into(), data: crate::png_clip::sample_png(2,3) });
    sender.insert_local(&clip, true, true, Some(A)).unwrap();
    let msg = next(&mut sender);
    assert!(!String::from_utf8_lossy(&msg.body).contains("private"));
    assert!(!String::from_utf8_lossy(&msg.body).contains("example.exe"));
    let Received::History(result) = receiver.receive_transfer(A, copy(&msg), 99).unwrap() else { panic!() };
    let received = receiver.get(result.clip_id).unwrap().unwrap();
    assert_eq!(received.snapshot.source_process, None);
    assert_eq!(received.snapshot.captured_at_ms, 99);
    assert_eq!(received.text_full.as_deref(), Some("https://example.invalid/示例?a=1😀"));
    assert_eq!(received.snapshot.payloads.len(), 2);
    assert!(receiver.next_transfer(A, |_| true).unwrap().is_none());
    assert!(!transfer_policy::clip_allowed(&receiver.conn, result.clip_id).unwrap());
    receiver.delete(result.clip_id).unwrap();
    assert!(matches!(receiver.receive_transfer(A, msg, 100).unwrap(), Received::Duplicate));
    assert_eq!(receiver.usage().unwrap().items, 0);
    assert_eq!(receiver.device_queue(A).unwrap().received, 1);
}

fn collection(db: &mut Store) -> library::Library {
    let mut list = library::load(&db.conn).unwrap();
    list.collections.push(library::Collection {
        id: uuid::Uuid::new_v4().to_string(), name: "待发送".into(),
        items: vec![library::Item {
            id: uuid::Uuid::new_v4().to_string(), text: "原文".into(), png: None,
        }],
    });
    db.library(LibraryRequest::Save { library: list }).unwrap()
}

#[test]
fn a_confirmed_mixed_snapshot_is_immutable_and_imported_once_without_grants() {
    let (mut sender, mut receiver) = (paired(), paired());
    let mut only = snapshot("alternate");
    only.payloads.push(Payload { format_name: "PNG".into(), data: crate::png_clip::sample_png(3,2) });
    let clip_id = sender.insert_local(&only, false, true, None).unwrap().clip_id.to_string();
    let list = collection(&mut sender);
    let id = list.collections[0].id.clone();
    let mut mixed = sender.library(LibraryRequest::AppendMixed {
        revision: list.revision.clone(), collection_id: id.clone(),
        clip_ids: vec![clip_id.clone()], png_ids: vec![clip_id],
    }).unwrap();
    assert_eq!(sender.send_collection(A, &list.revision, &id).unwrap_err().code, ErrorCode::TargetChanged);
    sender.send_collection(A, &mixed.revision, &id).unwrap();
    mixed.collections[0].items[0].text = "改稿".into();
    sender.library(LibraryRequest::Save { library: mixed }).unwrap();
    let msg = next(&mut sender);
    let original = collection(&mut receiver);
    assert!(matches!(receiver.receive_transfer(A, copy(&msg), 90).unwrap(), Received::Collection));
    assert!(matches!(receiver.receive_transfer(A, msg, 91).unwrap(), Received::Duplicate));
    let after = library::load(&receiver.conn).unwrap();
    assert_eq!(after.collections.len(), 2);
    assert_eq!(after.collections[0], original.collections[0]);
    let incoming = &after.collections[1];
    assert_ne!(incoming.id, id);
    assert_eq!(incoming.name, "收到 · 待发送");
    assert_eq!(incoming.items[0].text, "原文");
    assert!(incoming.items[1].png.is_some());
    assert_eq!(receiver.send_collection(A, &after.revision, &incoming.id).unwrap_err().code, ErrorCode::PermissionUnknown);
    assert_eq!(receiver.device_queue(A).unwrap(), Queue { received: 1, ..Queue::default() });
}

#[test]
fn malformed_packets_unknown_types_oversized_counts_and_bad_png_never_advance_the_ack() {
    let mut db = paired();
    let mut wire = wire::Builder::new(None).unwrap();
    wire.text("plain").unwrap();
    let valid = wire.finish().unwrap();
    for mut body in [vec![], valid[..valid.len()-1].to_vec(), b"PF1C\x02\x01\0\0\0\x01A\x01\0\0\0\x01B".to_vec(),
            b"PF1C\x01\x03\0\0\0\x01A".to_vec(), b"PF1C\x01\x01\xff\xff\xff\xff".to_vec(),
            b"PF1C\x01\x02\0\0\0\x01B".to_vec(), b"PF1M\0\0\0\x01x\xff".to_vec(), valid.clone()] {
        if body == valid { body.push(0); }
        assert!(db.receive_transfer(A, Envelope { seq: 1, body }, 100).is_err());
    }
    for seq in [0,u64::MAX] {
        assert!(db.receive_transfer(A, Envelope { seq, body: valid.clone() }, 100).is_err());
    }
    assert!(db.receive_transfer(B, Envelope { seq: 1, body: valid.clone() }, 100).is_err());
    db.conn.execute_batch("CREATE TRIGGER fail_receipt BEFORE UPDATE ON lan_peer
        BEGIN SELECT RAISE(ABORT, 'simulated failure'); END;").unwrap();
    assert!(db.receive_transfer(A, Envelope { seq: 1, body: valid.clone() }, 100).is_err());
    assert_eq!(db.usage().unwrap().items, 0);
    assert_eq!(db.device_queue(A).unwrap(), Queue::default());
    db.conn.execute_batch("DROP TRIGGER fail_receipt").unwrap();
    assert!(matches!(db.receive_transfer(A, Envelope { seq: 1, body: valid }, 100).unwrap(), Received::History(_)));
}

#[test]
fn fresh_pair_has_no_access_to_previous_queue_and_revoke_retains_history() {
    let mut db = paired();
    db.insert_local(&snapshot("a"), false, true, Some(A)).unwrap();
    let list = collection(&mut db);
    for _ in 0..MAX_PENDING_COLLECTIONS {
        db.send_collection(A, &list.revision, &list.collections[0].id).unwrap();
    }
    assert_eq!(db.send_collection(A, &list.revision, &list.collections[0].id).unwrap_err().code, ErrorCode::CapacityExceeded);
    assert!(db.device_queue(B).is_err());
    assert!(db.next_transfer(B, |_| true).is_err());
    assert!(db.bind_device("bad").is_err());
    assert_eq!(db.device_queue(A).unwrap().collections, MAX_PENDING_COLLECTIONS);
    assert!(db.bind_device(B).is_err());
    db.bind_device(A).unwrap();
    assert_eq!(db.device_queue(A).unwrap().collections, MAX_PENDING_COLLECTIONS);
    db.revoke_device(A).unwrap();
    db.revoke_device(A).unwrap();
    db.bind_device(B).unwrap();
    assert_eq!(db.device_queue(B).unwrap(), Queue::default());
    assert!(db.revoke_device(A).is_err());
    db.insert_local(&snapshot("b"), false, true, Some(B)).unwrap();
    db.revoke_device(B).unwrap();
    assert!(db.device_queue(B).is_err());
    assert_eq!(db.usage().unwrap().items, 2);
    assert_eq!(library::load(&db.conn).unwrap(), list);
}
