//! Opt-in search syntax must never reinterpret ordinary literal queries.
use pinfeather_lib::{
    contracts::{
        parse_list_clips_request, ErrorCode, ListClipsRequest, ListClipsResult, ListCursor,
    },
    store::{
        search::{Filters, Kind, Mode},
        Payload, Snapshot, SourceConfidence, Store,
    },
};
use serde_json::json;

fn save(store: &mut Store, id: &str, text: &str, time: i64) -> i64 {
    store
        .insert(&Snapshot {
            capture_id: id.into(),
            captured_at_ms: time,
            source_process: Some(r"C:\Apps\Editor.EXE".into()),
            source_confidence: SourceConfidence::Owner,
            omitted_formats: Vec::new(),
            payloads: vec![Payload {
                format_name: "CF_UNICODETEXT".into(),
                data: text
                    .encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect(),
            }],
        })
        .unwrap()
        .clip_id
}

fn request(query: &str, cursor: Option<ListCursor>) -> ListClipsRequest {
    parse_list_clips_request(&json!({"request_id":"q","query":query,"limit":2,"cursor":cursor}))
        .unwrap()
}

fn ids(page: &ListClipsResult) -> Vec<&str> {
    page.summaries.iter().map(|s| s.id.as_str()).collect()
}

#[test]
fn only_advanced_mode_parses_words_and_phrases_in_the_full_body() {
    let mut db = Store::open_in_memory().unwrap();
    let long = "未".repeat(600) + r#" '%_ "例" 中 tEsT foo bar"#;
    save(&mut db, "a", &long, 1);
    save(&mut db, "b", "test 中 foo how bar", 2);
    save(&mut db, "c", "foo bar", 3);
    save(&mut db, "d", r#"foo "bar"#, 4);
    let all = Filters {
        mode: Mode::All,
        ..Default::default()
    };
    let any = Filters {
        mode: Mode::Any,
        ..Default::default()
    };
    let literal = request(r#"foo "bar"#, None);
    assert_eq!(ids(&db.list_recent(&literal).unwrap()), ["4"]);
    assert_eq!(
        ids(&db
            .search_recent(&request(r#"中 test "foo bar" '%_ "\"例\"""#, None), &all)
            .unwrap()),
        ["1"]
    );
    assert_eq!(
        ids(&db.search_recent(&request("中 TEST", None), &all).unwrap()),
        ["2", "1"]
    );
    assert_eq!(
        ids(&db
            .search_recent(&request(r#"how "foo bar""#, None), &any)
            .unwrap()),
        ["3", "2"]
    );
    for invalid in [
        "\"未闭合",
        "\"\"",
        "1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17",
    ] {
        assert_eq!(
            db.search_recent(&request(invalid, None), &all)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }
}

#[test]
fn filters_use_one_ordering_and_probe_only_matching_rows_beyond_the_page() {
    let mut db = Store::open_in_memory().unwrap();
    save(&mut db, "old", "foo", 1);
    for id in 2..=8 {
        save(&mut db, &id.to_string(), "foo", 4);
    }
    save(&mut db, "link", "https://example.org/?foo", 5);
    save(&mut db, "broken", "https:// example.org/?foo", 5);
    let mut filter = Filters {
        kind: Kind::Link,
        source: "editor".into(),
        ..Default::default()
    };
    let links = db.search_recent(&request("foo", None), &filter).unwrap();
    assert_eq!(ids(&links), ["9"]);
    assert!(links.next_cursor.is_none());
    filter.kind = Kind::Text;
    filter.since_ms = Some(4);
    filter.until_ms = Some(5);
    let p1 = db.search_recent(&request("", None), &filter).unwrap();
    assert_eq!(ids(&p1), ["8", "7"]);
    save(&mut db, "new", "foo", 4);
    let mut next = p1.next_cursor;
    for expected in [vec!["6", "5"], vec!["4", "3"], vec!["2"]] {
        let page = db
            .search_recent(&request("", Some(next.unwrap())), &filter)
            .unwrap();
        assert_eq!(ids(&page), expected);
        next = page.next_cursor;
    }
    assert!(next.is_none());
    filter.until_ms = Some(4);
    assert!(db.search_recent(&request("", None), &filter).is_err());
}

#[test]
fn a_mixed_snapshot_can_be_found_by_either_payload_type() {
    let mut db = Store::open_in_memory().unwrap();
    let image = Payload {
        format_name: "PNG".into(),
        data: b"\x89PNG\r\n\x1a\n".to_vec(),
    };
    let mut snapshot = Snapshot {
        capture_id: "1".into(),
        captured_at_ms: 1,
        source_process: None,
        source_confidence: SourceConfidence::Unknown,
        omitted_formats: vec![],
        payloads: vec![image],
    };
    db.insert(&snapshot).unwrap();
    snapshot.capture_id = "2".into();
    snapshot.payloads.push(Payload {
        format_name: "CF_UNICODETEXT".into(),
        data: vec![65, 0, 0, 0],
    });
    db.insert(&snapshot).unwrap();
    let matches = |kind| {
        db.search_recent(
            &request("", None),
            &Filters {
                kind,
                ..Default::default()
            },
        )
        .unwrap()
    };
    assert_eq!(ids(&matches(Kind::Text)), ["2"]);
    assert_eq!(ids(&matches(Kind::Png)), ["2", "1"]);
}

#[test]
fn search_treats_values_as_data_not_like_patterns_or_sql() {
    let mut db = Store::open_in_memory().unwrap();
    save(&mut db, "one", r#"abc\def "plain" ' OR 1=1 --"#, 1);
    save(&mut db, "two", "untouched", 2);
    let filters = Filters {
        source: "%".into(),
        ..Default::default()
    };
    assert!(db
        .search_recent(&request("", None), &filters)
        .unwrap()
        .summaries
        .is_empty());
    let filters = Filters {
        mode: Mode::All,
        ..Default::default()
    };
    assert_eq!(
        ids(&db
            .search_recent(&request(r#"abc\def "' OR 1=1 --""#, None), &filters)
            .unwrap()),
        ["1"]
    );
    assert!(db
        .search_recent(
            &request("", None),
            &Filters {
                source: "\0".into(),
                ..Default::default()
            }
        )
        .is_err());
}
