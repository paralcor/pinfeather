//! Local outbound permission is a positive grant, never a renderer field.
//! A schema upgrade and a received collection start without any grants.
use super::{
    library::{Collection, Item, Library},
    sql_error, unavailable, ContractResult,
};
use rusqlite::{params, Connection, Transaction};
use std::collections::{HashMap, HashSet};

// Kept as exact strings because the store fingerprints the full SQLite schema.
pub(super) const TABLES: [(&str, &str); 5] = [
    ("lan_allowed_clip", "CREATE TABLE lan_allowed_clip (
    clip_id INTEGER PRIMARY KEY REFERENCES clips(id) ON DELETE CASCADE
)"),
    ("lan_allowed_item", "CREATE TABLE lan_allowed_item (
    item_id TEXT PRIMARY KEY NOT NULL CHECK(typeof(item_id)='text' AND length(CAST(item_id AS BLOB))=36),
    fingerprint INTEGER NOT NULL CHECK(typeof(fingerprint)='integer' AND fingerprint BETWEEN 0 AND 4294967295)
)"),
    ("lan_peer", "CREATE TABLE lan_peer (
    id INTEGER PRIMARY KEY CHECK(id=1),
    pair TEXT NOT NULL CHECK(typeof(pair)='text' AND length(pair)=32 AND length(CAST(pair AS BLOB))=32 AND pair NOT GLOB '*[^0-9a-f]*'),
    last_sent INTEGER NOT NULL CHECK(typeof(last_sent)='integer' AND last_sent>=0),
    last_received INTEGER NOT NULL CHECK(typeof(last_received)='integer' AND last_received>=0),
    next_seq INTEGER NOT NULL CHECK(typeof(next_seq)='integer' AND next_seq>last_sent),
    skipped INTEGER NOT NULL CHECK(typeof(skipped)='integer' AND skipped>=0),
    sent INTEGER NOT NULL CHECK(typeof(sent)='integer' AND sent>=0),
    received INTEGER NOT NULL CHECK(typeof(received)='integer' AND received>=0)
)"),
    ("lan_outbox", "CREATE TABLE lan_outbox (
    seq INTEGER PRIMARY KEY CHECK(seq>0),
    clip_id INTEGER REFERENCES clips(id) ON DELETE CASCADE,
    body BLOB,
    CHECK((clip_id IS NOT NULL AND body IS NULL) OR
          (clip_id IS NULL AND typeof(body)='blob' AND length(body) BETWEEN 1 AND 33554423))
)"),
    ("lan_received", "CREATE TABLE lan_received (
    clip_id INTEGER PRIMARY KEY REFERENCES clips(id) ON DELETE CASCADE
)"),
];

#[cfg(test)]
pub(super) fn remove_schema_for_fixture(conn: &Connection) {
    for (name, _) in TABLES {
        conn.execute_batch(&format!("DROP TABLE {name}")).unwrap();
    }
}

pub(crate) fn allow_clip(conn: &Connection, clip_id: i64) -> ContractResult<()> {
    let changed = conn.execute(
        "INSERT INTO lan_allowed_clip(clip_id)
         SELECT id FROM clips WHERE id=?1
         AND NOT EXISTS(SELECT 1 FROM lan_received WHERE clip_id=?1)",
        [clip_id],
    ).map_err(sql_error)?;
    if changed != 1 { return Err(unavailable()); }
    Ok(())
}

pub(crate) fn clip_allowed(conn: &Connection, clip_id: i64) -> ContractResult<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM lan_allowed_clip a JOIN clips c ON c.id=a.clip_id
         WHERE a.clip_id=?1 AND NOT EXISTS(SELECT 1 FROM lan_received WHERE clip_id=?1))",
        [clip_id], |row| row.get(0),
    ).map_err(sql_error)
}

fn items(library: &Library) -> impl Iterator<Item = &Item> {
    library.collections.iter().flat_map(|c| &c.items)
}

// Detect accidental corruption or stale grants. The CRC is not authorization:
// grants can only be issued by the host inside the same revision transaction.
fn fingerprint(item: &Item) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(item.id.as_bytes());
    if let Some(png) = &item.png {
        crc.update(b"png");
        crc.update(png.id.as_bytes());
        crc.update(&png.crc32.to_le_bytes());
    } else {
        crc.update(b"text");
        crc.update(item.text.as_bytes());
    }
    crc.sum()
}

fn grants(conn: &Connection, library: &Library) -> ContractResult<HashMap<String, u32>> {
    let index: HashMap<_, _> = items(library).map(|item| (item.id.as_str(), item)).collect();
    let mut allowed = HashMap::new();
    let mut query = conn.prepare("SELECT item_id,fingerprint FROM lan_allowed_item").map_err(sql_error)?;
    let mut rows = query.query([]).map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        let id: String = row.get(0).map_err(sql_error)?;
        let code: u32 = row.get(1).map_err(sql_error)?;
        if index.get(id.as_str()).is_none_or(|item| fingerprint(item) != code) {
            return Err(unavailable());
        }
        allowed.insert(id, code);
    }
    Ok(allowed)
}

pub(crate) fn collection_allowed(conn: &Connection, collection: &Collection) -> ContractResult<bool> {
    let library = super::library::load(conn)?;
    if collection.items.is_empty() || !library.collections.contains(collection) {
        return Ok(false);
    }
    let allowed = grants(conn, &library)?;
    Ok(collection.items.iter().all(|item| allowed.contains_key(&item.id)))
}

pub(super) enum Change {
    // A local editor may create text, but cannot grant a history item or image.
    Edit,
    Append(HashSet<String>),
    Import,
}

pub(super) fn update(
    tx: &Transaction<'_>,
    old: &Library,
    next: &Library,
    change: Change,
) -> ContractResult<()> {
    let mut previous = grants(tx, old)?;
    let old_items: HashMap<_, _> = items(old).map(|i| (i.id.as_str(), i)).collect();
    let restricted = |item: &Item| old_items.contains_key(item.id.as_str()) && !previous.contains_key(&item.id);
    // Include both sides of an edit so changing a restricted row and adding
    // a new copy in one renderer request cannot launder either value.
    let mut blocked_text = HashSet::new();
    let mut blocked_png = HashSet::new();
    if matches!(change, Change::Edit) {
        for item in items(old).chain(items(next)).filter(|i| restricted(i)) {
            if let Some(png) = &item.png {
                blocked_png.insert(png.id.as_str());
            } else {
                blocked_text.insert(item.text.as_str());
            }
        }
    }
    let mut insert = tx.prepare(
        "INSERT INTO lan_allowed_item(item_id,fingerprint) VALUES(?1,?2)
         ON CONFLICT(item_id) DO UPDATE SET fingerprint=excluded.fingerprint",
    ).map_err(sql_error)?;
    for item in items(next) {
        let prior = old_items.get(item.id.as_str());
        let had_grant = previous.contains_key(&item.id);
        let allowed = match &change {
            Change::Edit => {
                let content_allowed = match &item.png {
                    Some(png) => !blocked_png.contains(png.id.as_str()),
                    None => !blocked_text.contains(item.text.as_str()),
                };
                (had_grant && prior == Some(&item)) || ((prior.is_none() || had_grant) && content_allowed)
            }
            Change::Append(new_grants) => had_grant || new_grants.contains(&item.id),
            Change::Import => had_grant && prior == Some(&item),
        };
        if allowed {
            let code = fingerprint(item);
            if previous.remove(&item.id) != Some(code) {
                insert.execute(params![item.id, code]).map_err(sql_error)?;
            }
        }
    }
    for id in previous.keys() {
        tx.execute("DELETE FROM lan_allowed_item WHERE item_id=?1", [id]).map_err(sql_error)?;
    }
    Ok(())
}

pub(super) fn check(conn: &Connection, library: &Library) -> ContractResult<()> {
    grants(conn, library)?;
    // History deletion may leave gaps. Only live queue rows must fall within
    // the peer's open sequence interval. Never fetch entire message bodies here.
    let invalid: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM lan_allowed_clip JOIN lan_received USING(clip_id))
         OR EXISTS(SELECT 1 FROM lan_peer WHERE id!=1 OR typeof(pair)!='text'
             OR length(CAST(pair AS BLOB))!=32 OR length(pair)!=32 OR pair GLOB '*[^0-9a-f]*'
             OR last_sent<0 OR last_received<0 OR next_seq<=last_sent
             OR skipped<0 OR sent<0 OR received<0)
         OR EXISTS(SELECT 1 FROM lan_outbox q LEFT JOIN lan_peer p ON p.id=1
             LEFT JOIN lan_allowed_clip a ON a.clip_id=q.clip_id
             WHERE p.id IS NULL OR q.seq<=p.last_sent OR q.seq>=p.next_seq
             OR (q.clip_id IS NOT NULL AND (a.clip_id IS NULL OR q.body IS NOT NULL))
             OR (q.clip_id IS NULL AND (typeof(q.body)!='blob' OR length(q.body) NOT BETWEEN 1 AND 33554423)))",
        [], |row| row.get(0),
    ).map_err(sql_error)?;
    if invalid { return Err(unavailable()); }
    Ok(())
}
