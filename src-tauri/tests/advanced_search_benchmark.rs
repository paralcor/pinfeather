//! Store benchmarks and optional HostRuntime deadline probes (test-fixtures).
//! Set PINFEATHER_TEST_DATA_ROOT to an
//! existing absolute scratch directory with at least 5 GiB free for synthetic DBs.
//! cargo test --release --offline --locked --manifest-path src-tauri/Cargo.toml
//!   --test advanced_search_benchmark -- --ignored --exact release_matrix --nocapture --test-threads=1
//! For a correctness check use --exact smoke instead, with or without --release.
//! No UI, clipboard, concurrent writes or product capacity overrides.
use pinfeather_lib::{
    contracts::{
        parse_list_clips_request, ErrorCode, ListClipsRequest, ListClipsResult, MAX_HISTORY_ITEMS,
        MAX_HISTORY_PAYLOAD_BYTES, MAX_PREVIEW_SCALARS,
    },
    store::{
        search::{Filters, Kind, Mode},
        Store,
    },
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
const BASE: i64 = 1_700_000_000_000;
const PAGE: usize = 50;
const WARM: usize = 5;
const SAMPLES: usize = 30;
const SIXTEEN: &str = "w00 w01 w02 w03 w04 w05 w06 w07 w08 w09 w10 w11 w12 w13 w14 w15";

#[derive(Clone, Copy)]
struct Profile {
    name: &'static str,
    size: usize,
    dense: bool,
}

fn group(id: usize) -> usize {
    (17 * id + SEED) % 31
}

// Four ties per timestamp. Adjacent rows within each block of eight alternate
// between timestamps, so an incorrect id-only order cannot pass.
fn timestamp(id: usize) -> i64 {
    BASE + ((id - 1) / 8 * 2 + (id - 1) % 2) as i64
}

fn body(id: usize, dense: bool) -> String {
    let marker = match group(id) {
        0 => "剪贴板 MixedNeedleAlpha Long  Phrase",
        1 => "剪贴板 Long Phrase",
        2 => "MixedNeedleAlpha",
        3 => "项目定位",
        4 => "用于定位完整正文的长片段示例",
        5 => SIXTEEN,
        6 => "w00 w01 w02 w03 w04 w05 w06 w07 w08 w09 w10 w11 w12 w13 w14",
        7 => "w15",
        8 => r"100% a_b 'Quoted' \path 😀",
        9 => "fn test() { println!(42); }",
        10 => "?q=42",
        11 => "not a valid link",
        _ => "1000 axb",
    };
    let prefix = match group(id) {
        10 => "https://example.invalid/",
        11 => "https:// ",
        _ => "",
    };
    let tail = if id % 20 == 19 { "尾部" } else { "" };
    let suffix = format!("#{id:06}-{marker}{tail}");
    let pad = if dense {
        // Include the terminal UTF-16 NUL in the quota. All rows have this
        // exact byte length, including the supplementary character case.
        MAX_HISTORY_PAYLOAD_BYTES as usize / 10_000 / 2
            - 1
            - prefix.len()
            - suffix.encode_utf16().count()
    } else {
        match id % 20 {
            0..=13 => 128 - prefix.len() - suffix.chars().count(),
            14..=18 => 2048 - prefix.len() - suffix.len(),
            _ => 32768 - prefix.len() - suffix.len(),
        }
    };
    format!("{prefix}{}{suffix}", "x".repeat(pad))
}

// Bulk insert only into this run's newly created Store schema, as in the P3
// benchmark. The 100k reader must stay open. Production refuses to reopen it.
fn seed(path: &Path, profile: Profile) -> usize {
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
    db.pragma_update(None, "foreign_keys", true).unwrap();
    let tx = db.transaction().unwrap();
    let mut total = 0;
    {
        let mut clips = tx
            .prepare(
                "INSERT INTO clips(id,capture_id,captured_at_ms,text_full,preview,source_process,
              source_confidence,omitted_formats_json,payload_bytes)
             VALUES(?1,?2,?3,?4,?5,?6,'owner','[]',?7)",
            )
            .unwrap();
        let mut payloads = tx
            .prepare(
                "INSERT INTO payloads(clip_id,format_name,encoding_version,byte_size,data)
             VALUES(?1,'CF_UNICODETEXT',1,?2,?3)",
            )
            .unwrap();
        let mut favorites = tx.prepare("INSERT INTO favorites VALUES(?1,?2)").unwrap();
        let mut tags = tx
            .prepare("INSERT INTO clip_tags VALUES(?1,'资料')")
            .unwrap();
        for id in 1..=profile.size {
            let text = body(id, profile.dense);
            let preview: String = text.chars().take(MAX_PREVIEW_SCALARS).collect();
            let data: Vec<u8> = text
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            if profile.dense {
                assert_eq!(
                    data.len(),
                    MAX_HISTORY_PAYLOAD_BYTES as usize / 10_000 / 2 * 2
                );
            } else {
                match id % 20 {
                    0..=13 => assert_eq!(text.chars().count(), 128),
                    14..=18 => assert_eq!(text.len(), 2048),
                    _ => assert_eq!(text.len(), 32768),
                }
            }
            if id % 20 == 19 {
                assert!(text.ends_with("尾部") && !preview.contains("尾部"));
            }
            let source = if id % 2 == 0 {
                r"C:\Synthetic\Writer.exe"
            } else {
                r"C:\Synthetic\Notes.exe"
            };
            total += data.len();
            let at = timestamp(id);
            let key = id as i64;
            let bytes = data.len() as i64;
            clips
                .execute(params![
                    key,
                    format!("adv-{id}"),
                    at,
                    text,
                    preview,
                    source,
                    bytes
                ])
                .unwrap();
            payloads.execute(params![key, bytes, data]).unwrap();
            if id % 3 == 0 {
                tags.execute([key]).unwrap();
            }
            if id % 5 == 0 {
                favorites.execute([key, at]).unwrap();
            }
        }
    }
    tx.commit().unwrap();
    db.close().unwrap();
    total
}

struct Case {
    name: &'static str,
    query: &'static str,
    filters: Filters,
    favorites: bool,
    expected: Vec<usize>,
}

fn cases(size: usize) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut add = |name, query, mode, hit: fn(usize) -> bool| {
        let mut expected: Vec<_> = (1..=size).filter(|&id| hit(id)).collect();
        expected.sort_unstable_by_key(|&id| std::cmp::Reverse((timestamp(id), id)));
        assert_eq!(expected.is_empty(), name == "no-match");
        cases.push(Case {
            name,
            query,
            filters: Filters {
                mode,
                ..Default::default()
            },
            favorites: false,
            expected,
        });
    };
    // Membership comes from fixture groups, independent of SQL, tokenization
    // and pagination. Any includes the intersection once, not twice.
    add("one", "贴", Mode::Literal, |i| matches!(group(i), 0 | 1));
    add("two", "定位", Mode::Literal, |i| {
        matches!(group(i), 3 | 4)
    });
    add(
        "long",
        "  用于定位完整正文的长片段示例  ",
        Mode::Literal,
        |i| group(i) == 4,
    );
    add("all-mixed", "贴 mixedneedlealpha", Mode::All, |i| {
        group(i) == 0
    });
    add("any-mixed", "贴 mixedneedlealpha", Mode::Any, |i| {
        group(i) <= 2
    });
    add("phrase", "贴 \"long  phrase\"", Mode::All, |i| {
        group(i) == 0
    });
    add("all-16", SIXTEEN, Mode::All, |i| group(i) == 5);
    add("any-16", SIXTEEN, Mode::Any, |i| matches!(group(i), 5..=7));
    add("special", r"100% a_b 'quoted' \path 😀", Mode::All, |i| {
        group(i) == 8
    });
    add("code", "\"fn test()\" println!", Mode::All, |i| {
        group(i) == 9
    });
    add("tail", "尾部", Mode::Literal, |i| i % 20 == 19);
    add("no-match", "不存在 ADV_MISSING", Mode::Any, |_| false);
    add("url", "HTTPS://", Mode::Literal, |i| group(i) == 10);
    cases.last_mut().unwrap().filters.kind = Kind::Link;
    // Both boundaries have an otherwise matching row.
    let since = timestamp(size / 300 * 30);
    let until = timestamp(size * 9 / 10);
    let mut expected: Vec<_> = (1..=size)
        .filter(|&id| id % 30 == 0 && (since..until).contains(&timestamp(id)))
        .collect();
    assert!(!expected.is_empty());
    expected.sort_unstable_by_key(|&id| std::cmp::Reverse((timestamp(id), id)));
    cases.push(Case {
        name: "combined-filters",
        query: "#",
        favorites: true,
        expected,
        filters: Filters {
            mode: Mode::All,
            kind: Kind::Text,
            source: "writer.EXE".into(),
            tag: "资料".into(),
            since_ms: Some(since),
            until_ms: Some(until),
        },
    });
    cases
}

fn request(case: &Case) -> ListClipsRequest {
    parse_list_clips_request(&json!({
        "request_id": "advanced", "query": case.query, "limit": PAGE, "favorites_only": case.favorites,
    })).unwrap()
}

fn check_page(case: &Case, page: &ListClipsResult, size: usize, seen: usize) {
    let rest = &case.expected[seen..];
    assert_eq!(page.request_id, "advanced");
    assert_eq!(page.normalized_query, case.query.trim());
    assert_eq!(page.summaries.len(), PAGE.min(rest.len()), "{}", case.name);
    for (summary, &id) in page.summaries.iter().zip(rest) {
        assert_eq!(summary.id, id.to_string(), "{}", case.name);
        assert_eq!(summary.captured_at_ms, timestamp(id));
        assert_eq!(summary.favorited, id % 5 == 0);
        assert_eq!(summary.kind == "link", group(id) == 10);
    }
    assert_eq!(page.next_cursor.is_some(), rest.len() > PAGE);
    if let Some(cursor) = &page.next_cursor {
        assert_eq!(cursor.normalized_query, case.query.trim());
        assert_eq!(cursor.favorites_only, case.favorites);
        assert_eq!(cursor.upper_id, size.to_string());
        assert_eq!(cursor.last_id, rest[PAGE - 1].to_string());
        assert_eq!(cursor.last_captured_at_ms, timestamp(rest[PAGE - 1]));
    }
}

fn walk(
    db: &Store,
    restored: Option<&Store>,
    case: &Case,
    profile: Profile,
    log: &mut BufWriter<File>,
) -> usize {
    let mut req = request(case);
    let mut seen = 0;
    let mut pages = 0;
    loop {
        let page = db.search_recent(&req, &case.filters).unwrap();
        check_page(case, &page, profile.size, seen);
        if let Some(other) = restored {
            assert_eq!(page, other.search_recent(&req, &case.filters).unwrap());
        }
        seen += page.summaries.len();
        pages += 1;
        writeln!(
            log,
            "{}",
            json!({
                "case": case.name, "page": pages, "restored_equal": restored.map(|_| true),
                "ids": page.summaries.iter().map(|s| &s.id).collect::<Vec<_>>(),
            })
        )
        .unwrap();
        req.cursor = page.next_cursor;
        if req.cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen, case.expected.len());
    assert_eq!(pages, seen.div_ceil(PAGE).max(1));
    pages
}

fn schema(path: &Path) -> Vec<(String, String, Option<String>)> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut stmt = db
        .prepare("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name")
        .unwrap();
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    rows.collect::<Result<_, _>>().unwrap()
}

fn measure(root: &Path, profile: Profile, smoke: bool) {
    let Profile { name, size, dense } = profile;
    let path = root.join(format!("{name}.sqlite3"));
    assert!(!path.exists());
    let mut db = Store::open(&path).unwrap();
    let original_schema = schema(&path);
    let bytes = seed(&path, profile);
    let usage = db.usage().unwrap();
    assert_eq!(
        (usage.items, usage.payload_bytes),
        (size as i64, bytes as i64)
    );
    let reopen = size <= MAX_HISTORY_ITEMS as usize;
    let limit = MAX_HISTORY_PAYLOAD_BYTES as usize;
    if dense && !smoke {
        assert!((limit - 20_000..=limit).contains(&bytes));
    }
    let restore = smoke || size == MAX_HISTORY_ITEMS as usize;
    let restored = if restore {
        let backup = root.join(format!("{name}-backup.sqlite3"));
        let dir = root.join(format!("{name}-restore"));
        db.backup_to(&backup).unwrap();
        Store::restore_to_new_directory(&backup, &dir).unwrap();
        let copy = dir.join("history.sqlite3");
        let other = Store::open(&copy).unwrap();
        assert_eq!(usage, other.usage().unwrap());
        assert_eq!(original_schema, schema(&backup));
        assert_eq!(original_schema, schema(&copy));
        Some(other)
    } else {
        None
    };

    let output = |label| {
        BufWriter::new(File::create_new(root.join(format!("{name}-{label}.jsonl"))).unwrap())
    };
    let mut pages = output("pages");
    let mut raw = output("samples");
    let mut stats = output("cases");
    for case in cases(size) {
        if reopen {
            drop(db);
            db = Store::open(&path).unwrap();
        }
        let req = request(&case);
        let mut measured = Vec::new();
        let mut first = 0;
        let mut summary_bytes = None;
        for i in 0..=if smoke { 0 } else { WARM + SAMPLES } {
            let start = Instant::now();
            let result = db.search_recent(&req, &case.filters);
            let elapsed = start.elapsed().as_nanos() as u64;
            let page = result.unwrap();
            check_page(&case, &page, size, 0);
            let len = serde_json::to_vec(&page.summaries).unwrap().len();
            assert_eq!(*summary_bytes.get_or_insert(len), len);
            let phase = if i == 0 {
                first = elapsed;
                "first"
            } else if i <= WARM {
                "warmup"
            } else {
                measured.push(elapsed);
                "measured"
            };
            writeln!(raw, "{}", json!({
                "case": case.name, "phase": phase, "iteration": i, "store_search_ns": elapsed,
                "summary_bytes": len, "ids": page.summaries.iter().map(|s| &s.id).collect::<Vec<_>>(),
            })).unwrap();
        }
        let count = walk(&db, restored.as_ref(), &case, profile, &mut pages);
        if !smoke {
            measured.sort_unstable();
            assert_eq!(measured.len(), SAMPLES);
            let p50 = (measured[14] + measured[15]) as f64 / 2.;
            let p95 = measured[28];
            writeln!(
                stats,
                "{}",
                json!({
                    "profile": name, "size": size, "seed": SEED, "payload_bytes": bytes,
                    "case": case.name, "query": case.query, "filters": case.filters,
                    "favorites_only": case.favorites, "fresh_connection": reopen,
                    "first_ns": first, "p50_ns": p50, "p95_ns": p95, "max_ns": measured[29],
                    "summary_bytes": summary_bytes, "pages": count, "restore_checked": restore,
                    "expected_fixture_ids": case.expected,
                })
            )
            .unwrap();
            println!(
                "{name} {} hits={} pages={count} p50={p50}ns p95={p95}ns",
                case.name,
                case.expected.len()
            );
        }
        raw.flush().unwrap();
        pages.flush().unwrap();
        stats.flush().unwrap();
    }
    assert_eq!(original_schema, schema(&path));
    drop(db);
    if !reopen {
        assert!(bytes > limit);
        assert_eq!(
            Store::open(&path).err().unwrap().code,
            ErrorCode::StorageUnavailable
        );
    }
}

fn output_root(label: &str) -> PathBuf {
    assert_eq!(MAX_HISTORY_ITEMS, 10_000);
    assert_eq!(MAX_HISTORY_PAYLOAD_BYTES, 256 * 1024 * 1024);
    let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").expect("isolated root"));
    assert!(root.is_absolute() && root.is_dir());
    let dir = root.join(format!("advanced-{label}-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    println!("advanced output {}", dir.display());
    dir
}

#[test]
#[ignore = "isolated SQLite smoke test, no performance claims"]
fn smoke() {
    let root = output_root("smoke");
    for dense in [false, true] {
        let name = if dense { "dense" } else { "standard" };
        measure(
            &root,
            Profile {
                name,
                size: 1_000,
                dense,
            },
            true,
        );
    }
}

fn require_release() {
    #[cfg(debug_assertions)]
    panic!("use cargo test --release");
}

/// Repetitive text used to force sixteen complete SQLite lower/instr passes
/// through every row. Keep this opt-in because it asserts a time budget.
#[test]
#[ignore = "Release only, compare with the five-second host search deadline"]
fn common_prefix_deadline() {
    require_release();
    let path = output_root("deadline").join("repeated.sqlite3");
    let store = Store::open(&path).unwrap();
    let bytes = seed(
        &path,
        Profile {
            name: "near-limit",
            size: 10_000,
            dense: true,
        },
    );
    let query = (0..16)
        .map(|n| format!("XXXXXXXXXXXXX{n:02}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(query.len(), 255);
    let request =
        parse_list_clips_request(&json!({"request_id":"deadline","query":query,"limit":50}))
            .unwrap();
    let filters = Filters {
        mode: Mode::Any,
        ..Default::default()
    };
    time_prefix("prefix", bytes, || {
        store.search_recent(&request, &filters).unwrap()
    });
    #[cfg(feature = "test-fixtures")]
    {
        drop(store);
        let host =
            pinfeather_lib::host::HostRuntime::for_test_file(path, std::sync::Arc::new(|_, _| {}))
                .unwrap();
        assert_eq!(host.status().history.items, 10_000);
        time_prefix("host-prefix", bytes, || {
            host.search(request.clone(), filters.clone()).unwrap()
        });
        host.shutdown(std::time::Duration::from_secs(5)).unwrap();
    }
}

fn time_prefix(label: &str, bytes: usize, mut query: impl FnMut() -> ListClipsResult) {
    let mut measurements = Vec::new();
    for sample in 0..=WARM + SAMPLES {
        let start = Instant::now();
        let page = query();
        let elapsed = start.elapsed();
        println!(
            "{label} sample={sample} payload_bytes={bytes} elapsed_ns={}",
            elapsed.as_nanos()
        );
        assert!(page.summaries.is_empty() && page.next_cursor.is_none());
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "{label} exceeded the five-second budget: {elapsed:?}"
        );
        if sample > WARM {
            measurements.push(elapsed.as_nanos());
        }
    }
    measurements.sort_unstable();
    println!(
        "255-char {label} miss p95_ns={} max_ns={}",
        measurements[28], measurements[29]
    );
}

/// Reopen a full synthetic library. The timestamps already predate the test.
#[cfg(feature = "test-fixtures")]
fn retention_startup(name: &'static str, enabled: bool, max_days: i64, expected: i64) {
    use pinfeather_lib::{host::HostRuntime, store::retention::RetentionPolicy};
    use std::{sync::Arc, time::Duration};
    require_release();
    let path = output_root(name).join("history.sqlite3");
    let mut store = Store::open(&path).unwrap();
    let preview = store
        .preview_retention(RetentionPolicy {
            enabled,
            max_days,
            ..Default::default()
        })
        .unwrap();
    assert!(preview.can_apply);
    store.apply_retention(&preview.token).unwrap();
    drop(store);
    let bytes = seed(
        &path,
        Profile {
            name,
            size: 10_000,
            dense: true,
        },
    );
    let started = Instant::now();
    let opened = HostRuntime::for_test_file(path.clone(), Arc::new(|_, _| {}));
    let returned = started.elapsed();
    let host = opened.unwrap();
    let mut status = host.status();
    let initial = status.services.storage.clone();
    while status.services.storage == "starting" {
        assert!(!status.capture.user_enabled && !status.capture.admission_open);
        assert!(started.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(5));
        status = host.status();
    }
    println!("retention startup={name} payload_bytes={bytes} initial={initial} returned_ns={} ready_ns={}",
            returned.as_nanos(), started.elapsed().as_nanos());
    assert!(!status.capture.user_enabled && !status.capture.admission_open);
    assert_eq!(status.services.storage, "ready");
    assert_eq!(status.history.items, expected);
    assert_eq!(status.history.favorites, 2_000);
    host.shutdown(Duration::from_secs(5)).unwrap();
    let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT count(*) FROM clips"), expected);
    assert_eq!(count("SELECT count(*) FROM clips JOIN favorites ON clips.id=favorites.clip_id WHERE clips.id%5=0"), 2_000);
    assert_eq!(count("SELECT count(*) FROM payloads"), expected);
    assert_eq!(count("SELECT count(*) FROM clip_tags"), expected / 3);
    assert_eq!(count("SELECT count(*) FROM pragma_foreign_key_check"), 0);
}

#[cfg(feature = "test-fixtures")]
#[test]
#[ignore = "Release only, near-limit synthetic library"]
fn retention_startup_deadline_off() {
    retention_startup("off", false, 0, 10_000);
}

#[cfg(feature = "test-fixtures")]
#[test]
#[ignore = "Release only, near-limit synthetic library"]
fn retention_startup_deadline_keep() {
    retention_startup("keep", true, 0, 10_000);
}

#[cfg(feature = "test-fixtures")]
#[test]
#[ignore = "Release only, near-limit synthetic library"]
fn retention_startup_deadline_expire() {
    retention_startup("expire", true, 1, 2_000);
}

#[test]
#[ignore = "Release only, requires a dedicated PINFEATHER_TEST_DATA_ROOT and 5 GiB free"]
fn release_matrix() {
    require_release();
    let root = output_root("release");
    for (name, size, dense) in [
        ("1k", 1_000, false),
        ("10k", 10_000, false),
        ("near-limit", 10_000, true),
        ("100k", 100_000, false),
    ] {
        measure(&root, Profile { name, size, dense }, false);
    }
}
