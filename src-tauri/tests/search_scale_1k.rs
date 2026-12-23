//! M02 R6 1,000-row multi-page search correctness through the public Store API.
//! Fresh in-memory stores only: no file database is opened by this suite.
use pinfeather_lib::{
    contracts::*,
    store::{Payload, Snapshot, SourceConfidence, Store},
};
use serde_json::json;

const TOTAL: i64 = 1000;
const BASE_MS: i64 = 1_700_000_000_000;
const ABSENT: &str = "M02-ABSENT-NEVER";

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

fn body_for(ordinal: i64) -> String {
    let token = format!("#ORD{ordinal:04}");
    match ordinal % 4 {
        0 => format!("今天讨论剪贴板项目定位 {token}"),
        1 => format!("100% foo_bar 'quoted' {token}"),
        2 => format!("https://example.invalid/a_b?q=100%25 {token}"),
        3 => format!("{}深层定位 PinFeather {token}", "前".repeat(200)),
        _ => unreachable!(),
    }
}

fn snapshot_for(ordinal: i64) -> Snapshot {
    Snapshot {
        capture_id: format!("M02-{ordinal:04}"),
        captured_at_ms: BASE_MS + (ordinal - 1) / 4,
        source_process: None,
        source_confidence: SourceConfidence::Unknown,
        omitted_formats: vec![],
        payloads: vec![Payload { format_name: "CF_UNICODETEXT".into(), data: utf16(&body_for(ordinal)) }],
    }
}

struct Row {
    ordinal: i64,
    clip_id: i64,
    captured_at_ms: i64,
}

fn seed(store: &mut Store) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for ordinal in 1..=TOTAL {
        let saved = store.insert(&snapshot_for(ordinal)).unwrap();
        assert!(saved.inserted, "fresh insert must land: {ordinal}");
        if let Some(prev) = rows.last() {
            assert!(saved.clip_id > prev.clip_id, "fresh clip ids increase with insertion order");
        }
        rows.push(Row { ordinal, clip_id: saved.clip_id, captured_at_ms: BASE_MS + (ordinal - 1) / 4 });
    }
    rows
}

/// Group membership from the specified bodies only, never from a re-run of search.
fn matches_group(ordinal: i64, query: &str) -> bool {
    match query {
        "" => true,
        "贴" => ordinal % 4 == 0,
        "定位" => matches!(ordinal % 4, 0 | 3),
        "深层定位" => ordinal % 4 == 3,
        "100%" => matches!(ordinal % 4, 1 | 2),
        "foo_bar" => ordinal % 4 == 1,
        "pinfeather" => ordinal % 4 == 3,
        ABSENT => false,
        other => panic!("unlisted query {other}"),
    }
}

fn expected_ids(rows: &[Row], query: &str) -> Vec<String> {
    let mut picked: Vec<&Row> = rows.iter().filter(|r| matches_group(r.ordinal, query)).collect();
    picked.sort_by(|a, b| (b.captured_at_ms, b.clip_id).cmp(&(a.captured_at_ms, a.clip_id)));
    picked.iter().map(|r| r.clip_id.to_string()).collect()
}

fn request(query: &str, limit: u32, cursor: Option<ListCursor>) -> ListClipsRequest {
    parse_list_clips_request(&json!({"request_id": "m02", "query": query, "limit": limit, "cursor": cursor}))
        .unwrap()
}

struct Walk {
    ids: Vec<String>,
    calls: usize,
    page_sizes: Vec<usize>,
    upper_ids: Vec<String>,
}

fn walk_from(store: &Store, query: &str, limit: u32, start: Option<ListCursor>) -> Walk {
    let mut walk = Walk { ids: vec![], calls: 0, page_sizes: vec![], upper_ids: vec![] };
    let mut cursor = start;
    loop {
        assert!(walk.calls < 25, "pagination must terminate within 25 list calls; a cursor was still live");
        walk.calls += 1;
        let page = store.list_recent(&request(query, limit, cursor)).unwrap();
        assert_eq!(page.request_id, "m02");
        assert_eq!(page.normalized_query, query);
        walk.page_sizes.push(page.summaries.len());
        walk.ids.extend(page.summaries.iter().map(|s| s.id.clone()));
        match page.next_cursor {
            None => break,
            Some(next) => {
                assert_eq!(next.normalized_query, query);
                walk.upper_ids.push(next.upper_id.clone());
                cursor = Some(next);
            }
        }
    }
    walk
}

#[test]
fn empty_query_pages_1000_rows_in_twenty_pages_with_one_stable_upper_id() {
    let mut store = Store::open_in_memory().unwrap();
    let rows = seed(&mut store);
    let expected = expected_ids(&rows, "");
    assert_eq!(expected.len(), 1000);
    let walk = walk_from(&store, "", 50, None);
    assert_eq!(walk.calls, 20);
    assert_eq!(walk.page_sizes, vec![50usize; 20], "1000 rows at limit 50 are twenty full pages, then terminal");
    assert_eq!(walk.ids.len(), 1000);
    assert_eq!(walk.ids.iter().collect::<std::collections::BTreeSet<_>>().len(), 1000, "no duplicate ids");
    assert_eq!(walk.ids, expected, "timestamp-desc/ID-desc order without loss or duplication");
    assert_eq!(walk.upper_ids.len(), 19, "one cursor per non-terminal page");
    let max_id = rows.last().unwrap().clip_id.to_string();
    assert!(walk.upper_ids.iter().all(|u| u == &max_id), "upper_id stays at the first page's max id: {:?}", walk.upper_ids);
}

#[test]
fn query_matrix_returns_every_matching_id_in_order_across_pages() {
    let mut store = Store::open_in_memory().unwrap();
    let rows = seed(&mut store);
    let matrix = [
        ("贴", 250usize),
        ("定位", 500),
        ("深层定位", 250),
        ("100%", 500),
        ("foo_bar", 250),
        ("pinfeather", 250),
        (ABSENT, 0),
    ];
    for (query, count) in matrix {
        let expected = expected_ids(&rows, query);
        assert_eq!(expected.len(), count, "{query} group count");
        let walk = walk_from(&store, query, 50, None);
        assert_eq!(walk.ids, expected, "{query} complete ordered ids across every page");
        assert_eq!(walk.ids.len(), count, "{query} result count");
        let expected_calls = if count == 0 { 1 } else { (count + 49) / 50 };
        assert_eq!(walk.calls, expected_calls, "{query} page count");
        if count == 0 {
            assert_eq!(walk.page_sizes, vec![0], "{query} the empty result page is terminal");
        } else {
            assert!(walk.page_sizes.iter().all(|n| *n > 0), "{query} no empty page before terminal");
        }
    }
    let deep = store.list_recent(&request("深层定位", 50, None)).unwrap();
    assert_eq!(deep.summaries.len(), 50);
    for summary in &deep.summaries {
        assert_eq!(summary.preview, "前".repeat(200));
        assert!(!summary.preview.contains("深层定位"), "200-scalar preview must not contain the deep tail");
    }
}

#[test]
fn insert_mid_pagination_keeps_original_upper_id_and_excludes_new_row() {
    let mut store = Store::open_in_memory().unwrap();
    let rows = seed(&mut store);
    let expected = expected_ids(&rows, "定位");
    assert_eq!(expected.len(), 500);
    let first = store.list_recent(&request("定位", 50, None)).unwrap();
    assert_eq!(first.summaries.len(), 50);
    let cursor = first.next_cursor.clone().unwrap();
    assert_eq!(cursor.normalized_query, "定位");
    let max_id = rows.last().unwrap().clip_id.to_string();
    assert_eq!(cursor.upper_id, max_id);
    assert_eq!(cursor.last_id, expected[49]);
    assert_eq!(cursor.last_captured_at_ms, first.summaries[49].captured_at_ms);

    let new_row = Snapshot {
        capture_id: "M02-1001".into(),
        captured_at_ms: BASE_MS + 250,
        source_process: None,
        source_confidence: SourceConfidence::Unknown,
        omitted_formats: vec![],
        payloads: vec![Payload { format_name: "CF_UNICODETEXT".into(), data: utf16("今天讨论剪贴板项目定位 #NEW1001") }],
    };
    let saved = store.insert(&new_row).unwrap();
    assert!(saved.inserted);
    let new_id = saved.clip_id.to_string();
    assert!(saved.clip_id > rows.last().unwrap().clip_id, "fresh id sorts after the original rows");

    let resumed = walk_from(&store, "定位", 50, Some(cursor.clone()));
    assert_eq!(resumed.calls, 9);
    assert!(resumed.upper_ids.iter().all(|u| u == &max_id), "resumed cursors keep the original upper_id");
    let mut combined: Vec<String> = first.summaries.iter().map(|s| s.id.clone()).collect();
    combined.extend(resumed.ids.iter().cloned());
    assert_eq!(combined, expected, "existing pagination keeps the exact original sequence");
    assert!(!combined.contains(&new_id), "the inserted id never leaks into resumed pages");

    let fresh = walk_from(&store, "定位", 50, None);
    let mut fresh_expected = vec![new_id.clone()];
    fresh_expected.extend(expected.iter().cloned());
    assert_eq!(fresh.ids, fresh_expected, "a fresh query lists the new row first, then the originals");
    assert_eq!(fresh.ids.len(), 501);

    let crossed = parse_list_clips_request(
        &json!({"request_id": "m02", "query": "贴", "limit": 50, "cursor": cursor}),
    );
    assert!(crossed.is_err(), "a cursor from 定位 must not parse for 贴");
    let crossed_empty =
        parse_list_clips_request(&json!({"request_id": "m02", "query": "", "limit": 50, "cursor": cursor}));
    assert!(crossed_empty.is_err(), "a cursor from 定位 must not parse for the empty query");
    let direct = ListClipsRequest { request_id: "m02".into(), query: "贴".into(), limit: 50, cursor: Some(cursor) };
    assert_eq!(store.list_recent(&direct).unwrap_err().code, ErrorCode::InvalidInput);
}
