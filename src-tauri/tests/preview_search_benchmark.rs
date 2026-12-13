//! P3. Set PINFEATHER_TEST_DATA_ROOT to a dedicated existing absolute directory.
//! cargo test --release --offline --locked --manifest-path src-tauri/Cargo.toml
//!   --test preview_search_benchmark -- --ignored --nocapture
//! No desktop, clipboard, settings, user history or external corpus access.
use pinfeather_lib::{
    contracts::{
        parse_list_clips_request, ErrorCode, ListClipsResult, MAX_HISTORY_ITEMS,
        MAX_HISTORY_PAYLOAD_BYTES,
    },
    store::Store,
};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::json;
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::Instant,
};

const SEED: usize = 20261104;
const PAGE: usize = 50;
const WARM: usize = 5;
const SAMPLES: usize = 30;
// Each positive marker has its own group. Use different case and padding
// in the query, so a failure to normalize cannot pass by construction.
const CASES: [(&str, &str); 20] = [
    ("", ""),
    ("贴", "剪贴板"),
    ("定位", "项目定位"),
    ("  中文  ", "中文样本"),
    ("pinfeather", "PinFeather"),
    ("HTTP", "https://example.invalid"),
    ("?q=42", "example.org/?q=42"),
    ("100%", "100%25"),
    ("a_b", "a_b"),
    ("'quoted'", "'quoted'"),
    ("\\path", "\\path"),
    ("alpha  beta", "alpha  beta"),
    ("fn test()", "fn test() {}"),
    ("println!", "println!(42)"),
    ("😀", "😀"),
    ("`code`", "`code`"),
    ("École", "École"),
    ("line\nbreak", "line\nbreak"),
    ("尾部", "尾部"),
    ("ABSENT_P3", ""),
];

fn group(id: usize) -> usize {
    // 127 and the 20-row size cycle are coprime.
    (17 * id + SEED) % 127
}

fn body(id: usize) -> String {
    let marker = CASES.get(group(id)).map_or("axb", |case| case.1);
    let suffix = format!(" #{id:06} {marker}");
    let padding = match id % 20 {
        0..=13 => 128 - suffix.chars().count(),
        14..=18 => 2048 - suffix.len(),
        _ => 32768 - suffix.len(),
    };
    "x".repeat(padding) + &suffix
}

// Test-only bulk import into the schema initialized by Store. Keeping the
// reader open is necessary at 100k because production rejects oversized files.
fn seed(path: &Path, size: usize) -> usize {
    let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    let tx = conn.transaction().unwrap();
    let mut bytes = 0;
    {
        let mut clips = tx.prepare("INSERT INTO clips(id,capture_id,captured_at_ms,text_full,preview,source_confidence,omitted_formats_json,payload_bytes)
            VALUES (?1,?2,?3,?4,?5,'unknown','[]',?6)").unwrap();
        let mut payloads = tx
            .prepare(
                "INSERT INTO payloads(clip_id,format_name,encoding_version,byte_size,data)
            VALUES (?1,'CF_UNICODETEXT',1,?2,?3)",
            )
            .unwrap();
        for id in 1..=size {
            let text = body(id);
            let preview: String = text.chars().take(200).collect();
            let payload: Vec<u8> = text
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            bytes += payload.len();
            let id = id as i64;
            let byte_size = payload.len() as i64;
            let at = 1_700_000_000_000_i64 + id / 4;
            assert_eq!(
                clips
                    .execute(params![
                        id,
                        format!("p3-{id}"),
                        at,
                        text,
                        preview,
                        byte_size
                    ])
                    .unwrap(),
                1
            );
            assert_eq!(
                payloads.execute(params![id, byte_size, payload]).unwrap(),
                1
            );
        }
    }
    tx.commit().unwrap();
    conn.close().unwrap();
    bytes
}

fn check_page(page: &ListClipsResult, query: &str, size: usize, remaining: &[usize]) {
    assert_eq!(page.request_id, "p3");
    assert_eq!(page.normalized_query, query.trim());
    assert_eq!(page.summaries.len(), remaining.len().min(PAGE));
    for (row, expected) in page.summaries.iter().zip(remaining) {
        assert_eq!(row.id, expected.to_string());
    }
    assert_eq!(page.next_cursor.is_some(), remaining.len() > PAGE);
    if let Some(next) = &page.next_cursor {
        assert_eq!(next.normalized_query, query.trim());
        assert_eq!(next.upper_id, size.to_string());
        assert_eq!(next.last_id, remaining[PAGE - 1].to_string());
    }
}

fn measure(root: &Path, size: usize) {
    let path = root.join(format!("p3-{size}.sqlite3"));
    assert!(!path.exists());
    let mut store = Store::open(&path).unwrap();
    let bytes = seed(&path, size);
    let usage = store.usage().unwrap();
    assert_eq!(
        (usage.items, usage.payload_bytes),
        (size as i64, bytes as i64)
    );
    let mut raw =
        BufWriter::new(File::create_new(root.join(format!("samples-{size}.jsonl"))).unwrap());
    let mut cases =
        BufWriter::new(File::create_new(root.join(format!("cases-{size}.jsonl"))).unwrap());
    for (index, &(query, _)) in CASES.iter().enumerate() {
        // Stable insertion ordinals are the fixture IDs. Expected membership
        // comes from generator groups, not the database query.
        let expected: Vec<usize> = (1..=size)
            .rev()
            .filter(|&id| index == 0 || (index != CASES.len() - 1 && group(id) == index))
            .collect();
        assert_eq!(expected.is_empty(), index == CASES.len() - 1);
        let reopen = size <= MAX_HISTORY_ITEMS as usize;
        if reopen {
            drop(store);
            store = Store::open(&path).unwrap();
        }
        let mut request =
            parse_list_clips_request(&json!({"request_id":"p3","query":query,"limit":PAGE}))
                .unwrap();
        let mut timed = Vec::new();
        let mut summary_bytes = None;
        let mut first_ns = 0;
        for i in 0..=WARM + SAMPLES {
            let start = Instant::now();
            let result = store.list_recent(&request);
            let ns = start.elapsed().as_nanos() as u64;
            let page = result.unwrap();
            check_page(&page, query, size, &expected);
            let length = serde_json::to_vec(&page.summaries).unwrap().len();
            assert_eq!(*summary_bytes.get_or_insert(length), length);
            let phase = if i == 0 {
                first_ns = ns;
                "first"
            } else if i <= WARM {
                "warmup"
            } else {
                timed.push(ns);
                "measured"
            };
            writeln!(
                raw,
                "{}",
                json!({"case":index, "phase":phase, "iteration":i,
                "store_list_ns":ns, "summary_bytes":length,
                "ids":page.summaries.iter().map(|s| &s.id).collect::<Vec<_>>()})
            )
            .unwrap();
        }
        let mut seen = 0;
        let mut pages = 0;
        loop {
            let page = store.list_recent(&request).unwrap();
            check_page(&page, query, size, &expected[seen..]);
            pages += 1;
            seen += page.summaries.len();
            request.cursor = page.next_cursor;
            if request.cursor.is_none() {
                break;
            }
        }
        assert_eq!(seen, expected.len());
        assert_eq!(pages, expected.len().div_ceil(PAGE).max(1));
        timed.sort_unstable();
        assert_eq!(timed.len(), SAMPLES);
        let p50 = (timed[14] + timed[15]) as f64 / 2.;
        let p95 = timed[28];
        writeln!(
            cases,
            "{}",
            json!({"case":index, "query":query, "size":size, "seed":SEED,
            "payload_bytes":bytes, "fresh_connection":reopen, "first_ns":first_ns, "p50_ns":p50,
            "p95_ns":p95, "max_ns":timed[29], "summary_bytes":summary_bytes, "pages":pages,
            "expected_fixture_ids":expected})
        )
        .unwrap();
        raw.flush().unwrap();
        cases.flush().unwrap();
        println!(
            "{size} case {index} {query:?} matches={seen} pages={pages} p50={p50}ns p95={p95}ns"
        );
    }
    drop(store);
    if size == 100_000 {
        assert!(bytes > MAX_HISTORY_PAYLOAD_BYTES as usize);
        assert_eq!(
            Store::open(&path).err().unwrap().code,
            ErrorCode::StorageUnavailable
        );
    }
}

#[test]
fn fixed_corpus_lengths_and_membership() {
    let mut counts = [0; 3];
    for id in 1..=1000 {
        let text = body(id);
        let slot = match text.len() {
            2048 => 1,
            32768 => 2,
            _ => {
                assert_eq!(text.chars().count(), 128);
                0
            }
        };
        counts[slot] += 1;
        let folded = text.to_ascii_lowercase();
        for (index, &(query, _)) in CASES.iter().enumerate() {
            let hit = folded.contains(&query.trim().to_ascii_lowercase());
            assert_eq!(
                hit,
                index == 0 || (index != CASES.len() - 1 && group(id) == index)
            );
        }
    }
    assert_eq!(counts, [700, 250, 50]);
}

#[test]
#[ignore = "P3 Release benchmark, requires isolated PINFEATHER_TEST_DATA_ROOT and approximately 2 GiB free"]
fn first_page_and_complete_pagination() {
    assert!(!cfg!(debug_assertions), "run this benchmark with --release");
    assert_eq!(MAX_HISTORY_ITEMS, 10_000);
    assert_eq!(MAX_HISTORY_PAYLOAD_BYTES, 256 * 1024 * 1024);
    fixed_corpus_lengths_and_membership();
    let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").expect("isolated root"));
    assert!(root.is_absolute() && root.is_dir());
    let run = root.join(format!("preview-p3-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&run).unwrap();
    println!("P3 output: {}", run.display());
    for size in [1000, 10_000, 100_000] {
        measure(&run, size);
    }
}
