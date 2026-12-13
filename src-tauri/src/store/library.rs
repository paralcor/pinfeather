//! An ordered, versioned snapshot. Content is copied, never linked to history rows.
use super::transfer_policy::{self, Change};
use super::{sql_error, unavailable, ContractError, ContractResult, ErrorCode, Store};
use crate::png_clip::DecodeBudget;
use crate::contracts::{parse_positive_id_str, positive_id_as_i64, MAX_PNG_BYTES};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub(super) const PNG_SQL: &str = "CREATE TABLE library_png (
    id TEXT PRIMARY KEY NOT NULL CHECK(length(id)=36),
    crc32 INTEGER NOT NULL CHECK(crc32 BETWEEN 0 AND 4294967295),
    data BLOB NOT NULL CHECK(typeof(data)='blob' AND length(data) BETWEEN 1 AND 8388608)
)";

const MAX_COLLECTION_PNG: usize = 16 * 1024 * 1024;
const MAX_LIBRARY_PNG: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PngRef {
    pub id: String,
    pub bytes: usize,
    pub crc32: u32,
}

fn png_ref<'de, D: Deserializer<'de>>(d: D) -> Result<Option<PngRef>, D::Error> {
    Object::<PngRef>::deserialize(d).map(|o| Some(o.0))
}

fn checksum(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

pub(crate) fn insert_png(conn: &Connection, data: &[u8]) -> ContractResult<PngRef> {
    crate::png_clip::validate(data)?;
    let png = PngRef { id: Uuid::new_v4().to_string(), bytes: data.len(), crc32: checksum(data) };
    conn.execute("INSERT INTO library_png(id,crc32,data) VALUES(?1,?2,?3)",
        rusqlite::params![png.id, png.crc32, data]).map_err(sql_error)?;
    Ok(png)
}

pub(crate) fn read_png(conn: &Connection, png: &PngRef) -> ContractResult<Vec<u8>> {
    if !(1..=MAX_PNG_BYTES).contains(&png.bytes) { return Err(unavailable()); }
    let data: Vec<u8> = conn.query_row(
        "SELECT data FROM library_png WHERE id=?1 AND length(data)=?2 AND crc32=?3",
        rusqlite::params![png.id, png.bytes as i64, png.crc32], |row| row.get(0),
    ).map_err(sql_error)?;
    if checksum(&data) != png.crc32 { return Err(unavailable()); }
    Ok(data)
}

fn references(library: &Library) -> impl Iterator<Item = &PngRef> {
    library.collections.iter().flat_map(|c| &c.items).filter_map(|i| i.png.as_ref())
}

#[cfg(test)]
thread_local! {
    pub(crate) static BEFORE_DECODE: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

// Metadata checks never hydrate a collection. At database boundaries verify
// every distinct PNG independently, with at most one decoded image in memory.
fn check_images(
    conn: &Connection, library: &Library, prune: bool,
    verify: impl Fn(&PngRef) -> ContractResult<()>,
) -> ContractResult<()> {
    let mut images = HashMap::new();
    let mut bytes = 0;
    for png in references(library) {
        if let Some(previous) = images.insert(&png.id, png) {
            if previous != png { return Err(ContractError::invalid_input("conflicting image references")); }
        } else {
            bytes += png.bytes;
            if bytes > MAX_LIBRARY_PNG { return Err(capacity()); }
        }
    }
    let mut removed = Vec::new();
    let mut query = conn.prepare("SELECT id,length(data),crc32 FROM library_png").map_err(sql_error)?;
    let mut rows = query.query([]).map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        let id: String = row.get(0).map_err(sql_error)?;
        if let Some(png) = images.remove(&id) {
            if row.get::<_, i64>(1).map_err(sql_error)? != png.bytes as i64 ||
                row.get::<_, u32>(2).map_err(sql_error)? != png.crc32 { return Err(unavailable()); }
            verify(png)?;
        } else if prune {
            removed.push(id);
        } else { return Err(unavailable()); }
    }
    if !images.is_empty() { return Err(ContractError::invalid_input("unknown material image")); }
    for id in removed {
        conn.execute("DELETE FROM library_png WHERE id=?1", [id]).map_err(sql_error)?;
    }
    Ok(())
}

pub(super) const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_ITEMS: usize = 100;
const MAX_ITEM_BYTES: usize = 256 * 1024;

pub(super) const LIBRARY_SQL: &str = "CREATE TABLE library (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    snapshot TEXT NOT NULL CHECK(typeof(snapshot) = 'text' AND length(CAST(snapshot AS BLOB)) <= 4194304)
)";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Library {
    pub revision: String,
    #[serde(deserialize_with = "objects")]
    pub collections: Vec<Collection>,
    #[serde(deserialize_with = "objects")]
    pub templates: Vec<Template>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Collection {
    pub id: String,
    pub name: String,
    #[serde(deserialize_with = "objects")]
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "png_ref")]
    pub png: Option<PngRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub id: String,
    pub name: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", try_from = "RequestFields")]
pub enum LibraryRequest {
    Load,
    Save {
        library: Library,
    },
    AppendMixed {
        revision: String,
        collection_id: String,
        clip_ids: Vec<String>,
        png_ids: Vec<String>,
    },
    Append {
        revision: String,
        collection_id: String,
        clip_ids: Vec<String>,
    },
}

// Internally tagged unit variants discard unknown fields. Untagged struct
// variants require maps, so neither extra fields nor positional arrays pass.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum RequestFields {
    Load {
        op: String,
    },
    Save {
        op: String,
        library: Object<Library>,
    },
    AppendMixed {
        op: String,
        revision: String,
        collection_id: String,
        clip_ids: Vec<String>,
        png_ids: Vec<String>,
    },
    Append {
        op: String,
        revision: String,
        collection_id: String,
        clip_ids: Vec<String>,
    },
}

impl TryFrom<RequestFields> for LibraryRequest {
    type Error = &'static str;
    fn try_from(request: RequestFields) -> Result<Self, Self::Error> {
        match request {
            RequestFields::Load { op } if op == "load" => Ok(Self::Load),
            RequestFields::Save { op, library } if op == "save" => {
                Ok(Self::Save { library: library.0 })
            }
            RequestFields::AppendMixed { op, revision, collection_id, clip_ids, png_ids }
            if op == "append_mixed" => Ok(Self::AppendMixed { revision, collection_id, clip_ids, png_ids }),
            RequestFields::Append {
                op,
                revision,
                collection_id,
                clip_ids,
            } if op == "append" => Ok(Self::Append {
                revision,
                collection_id,
                clip_ids,
            }),
            _ => Err("invalid library operation"),
        }
    }
}

// Derived structs also accept positional arrays. Both the wire format and
// saved snapshots require named fields all the way down.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct MapOnly<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for MapOnly<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a library object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        d.deserialize_map(MapOnly(std::marker::PhantomData))
    }
}

fn objects<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Vec::<Object<T>>::deserialize(d).map(|v| v.into_iter().map(|o| o.0).collect())
}

fn capacity() -> ContractError {
    ContractError::new(ErrorCode::CapacityExceeded, "library capacity exceeded")
}

fn check_name(name: &str) -> ContractResult<()> {
    if name.trim().is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(ContractError::invalid_input("invalid library name"));
    }
    Ok(())
}

fn parse_revision(revision: &str) -> ContractResult<u64> {
    revision
        .parse::<u64>()
        .ok()
        .filter(|r| r.to_string() == revision)
        .ok_or_else(|| ContractError::invalid_input("invalid library revision"))
}

pub(super) fn validate_contents(library: &Library) -> ContractResult<()> {
    if library.collections.len() > 64 || library.templates.len() > 64 {
        return Err(capacity());
    }
    let mut ids = HashSet::new();
    let mut check_id = |id: &str| {
        let uuid = Uuid::parse_str(id)
            .ok()
            .filter(|u| !u.is_nil() && u.to_string() == id);
        if !uuid.is_some_and(|u| ids.insert(u)) {
            return Err(ContractError::invalid_input(
                "invalid or duplicate library id",
            ));
        }
        Ok(())
    };
    // Bound the raw text before allocating an escaped JSON representation.
    let mut bytes = 0;
    for collection in &library.collections {
        check_id(&collection.id)?;
        check_name(&collection.name)?;
        if collection.items.len() > MAX_ITEMS {
            return Err(capacity());
        }
        let mut images = 0;
        for item in &collection.items {
            check_id(&item.id)?;
            if let Some(png) = &item.png {
                if !item.text.is_empty() || !(1..=MAX_PNG_BYTES).contains(&png.bytes)
                    || !Uuid::parse_str(&png.id).is_ok_and(|id| id.get_version_num()==4 && id.to_string()==png.id
                        && id.get_variant() == uuid::Variant::RFC4122) {
                    return Err(ContractError::invalid_input("invalid PNG material"));
                }
                images += png.bytes;
                if images > MAX_COLLECTION_PNG { return Err(capacity()); }
                continue;
            }
            bytes += item.text.len();
            if item.text.len() > MAX_ITEM_BYTES || bytes > MAX_BYTES {
                return Err(capacity());
            }
            if item.text.trim().is_empty() || item.text.contains('\0') {
                return Err(ContractError::invalid_input("invalid library text"));
            }
        }
    }
    for template in &library.templates {
        check_id(&template.id)?;
        check_name(&template.name)?;
        crate::render::validate_template(&template.body)?;
    }
    Ok(())
}

pub(super) fn initialize(conn: &Connection) -> ContractResult<()> {
    conn.execute_batch(LIBRARY_SQL).map_err(sql_error)?;
    let empty = Library {
        revision: "0".into(),
        collections: Vec::new(),
        templates: Vec::new(),
    };
    let json = serde_json::to_string(&empty).map_err(|_| unavailable())?;
    conn.execute("INSERT INTO library(id, snapshot) VALUES(1, ?1)", [json])
        .map_err(sql_error)?;
    Ok(())
}

pub(super) fn check_snapshot(
    conn: &Connection, supports_images: bool, checkpoint: &dyn Fn() -> ContractResult<()>,
    verified_source: Option<&Connection>,
) -> ContractResult<Library> {
    let library = snapshot(conn)?;
    if supports_images {
        check_images(conn, &library, false, |png| {
            checkpoint()?;
            let data = read_png(conn, png)?;
            if let Some(source) = verified_source {
                // Readback only: every source row was fully decoded in this
                // still-pinned snapshot. Compare actual bytes, never only CRC.
                if read_png(source, png)? != data { return Err(unavailable()); }
            } else {
                #[cfg(test)]
                if let Some(hook) = BEFORE_DECODE.take() { hook(); }
                checkpoint()?;
                crate::png_clip::validate(&data).map_err(|_| unavailable())?;
            }
            checkpoint()
        }).map_err(|err| match err.code {
            ErrorCode::Busy | ErrorCode::Timeout => err,
            _ => unavailable(),
        })?;
    } else if references(&library).next().is_some() {
        return Err(unavailable());
    }
    Ok(library)
}

pub(crate) fn load(conn: &Connection) -> ContractResult<Library> {
    let library = snapshot(conn)?;
    check_images(conn, &library, false, |_| Ok(())).map_err(|_| unavailable())?;
    Ok(library)
}

fn snapshot(conn: &Connection) -> ContractResult<Library> {
    let json: String = conn
        .query_row("SELECT snapshot FROM library WHERE id = 1", [], |r| {
            r.get(0)
        })
        .map_err(sql_error)?;
    if json.len() > MAX_BYTES {
        return Err(unavailable());
    }
    let Object(library) =
        serde_json::from_str::<Object<Library>>(&json).map_err(|_| unavailable())?;
    parse_revision(&library.revision).map_err(|_| unavailable())?;
    validate_contents(&library).map_err(|_| unavailable())?;
    Ok(library)
}

fn append_items(
    conn: &Connection,
    library: &mut Library,
    collection_id: &str,
    clip_ids: Vec<String>,
    png_ids: Option<Vec<String>>,
    checkpoint: &dyn Fn() -> ContractResult<()>,
) -> ContractResult<Change> {
    if clip_ids.is_empty() {
        return Err(ContractError::invalid_input("no history ids selected"));
    }
    let collection = library
        .collections
        .iter_mut()
        .find(|c| c.id == collection_id)
        .ok_or_else(|| ContractError::new(ErrorCode::NotFound, "collection not found"))?;
    if clip_ids.len() > MAX_ITEMS - collection.items.len() {
        return Err(capacity());
    }
    if let Some(ids) = &png_ids {
        // Some([]) is an explicit text-only selection. Only the panel's
        // automatic choice may fall back to a picture.
        if ids.len() > clip_ids.len() || ids.iter().any(|id| !clip_ids.contains(id)) {
            return Err(ContractError::invalid_input("invalid PNG selection"));
        }
    }
    let mut image_bytes: usize = collection.items.iter().filter_map(|item| item.png.as_ref()).map(|png| png.bytes).sum();
    let mut granted = HashSet::new();
    let mut budget = DecodeBudget::default();
    let mut appended = HashMap::<i64, PngRef>::new();
    let mut statement = super::text_statement(conn, true)?;
    let mut bytes = 0;
    for id in clip_ids {
        checkpoint()?;
        let selected = png_ids.as_ref().map(|ids| ids.contains(&id));
        let id = positive_id_as_i64(&parse_positive_id_str(&id)?);
        let item_id = Uuid::new_v4().to_string();
        if transfer_policy::clip_allowed(conn, id)? {
            granted.insert(item_id.clone());
        }
        let mut rows = statement.query([id]).map_err(sql_error)?;
        let row = rows
            .next()
            .map_err(sql_error)?
            .ok_or_else(|| ContractError::new(ErrorCode::NotFound, "clip not found"))?;
        let part = super::checked_row(row)?;
        // Automatic append prefers a usable body. Explicit mixed selections
        // keep the caller's per-item choice even when both formats exist.
        if selected.unwrap_or_else(|| part.as_ref().is_none_or(|p| p.text.trim().is_empty())) {
            if let Some(png) = appended.get(&id) {
                image_bytes += png.bytes;
                if image_bytes > MAX_COLLECTION_PNG { return Err(capacity()); }
                collection.items.push(Item { id: item_id, text: String::new(), png: Some(png.clone()) });
                continue;
            }
            let data: Vec<u8> = conn.query_row(
                "SELECT data FROM payloads WHERE clip_id=?1 AND format_name='PNG'
                 AND encoding_version=1 AND byte_size=length(data) AND byte_size<=?2",
                rusqlite::params![id, MAX_PNG_BYTES as i64], |r| r.get(0),
            ).optional().map_err(sql_error)?
                .ok_or_else(|| ContractError::invalid_input(if selected.is_some() {
                    "clip has no valid PNG"
                } else {
                    "clip has neither nonblank Unicode text nor a valid PNG"
                }))?;
            image_bytes += data.len();
            if image_bytes > MAX_COLLECTION_PNG { return Err(capacity()); }
            budget.charge(&data)?;
            let png = insert_png(conn, &data)?;
            appended.insert(id, png.clone());
            collection.items.push(Item {
                id: item_id, text: String::new(), png: Some(png),
            });
            continue;
        }
        let part = part.ok_or_else(|| ContractError::invalid_input("clip has no Unicode text"))?;
        bytes += part.text.len();
        if part.text.len() > MAX_ITEM_BYTES || bytes > MAX_BYTES {
            return Err(capacity());
        }
        collection.items.push(Item {
            id: item_id,
            text: part.text.to_owned(),
            png: None,
        });
    }
    Ok(Change::Append(granted))
}

// The caller owns the transaction. Only generated, validated image rows can
// be referenced. Board copies share immutable bytes until the last removal.
pub(crate) fn replace(tx: &Transaction<'_>, current: Library) -> ContractResult<Library> {
    replace_with(tx, current, Change::Import, &|| Ok(()))
}

fn replace_with(
    tx: &Transaction<'_>, mut current: Library, change: Change, checkpoint: &dyn Fn() -> ContractResult<()>,
) -> ContractResult<Library> {
    let revision = parse_revision(&current.revision)?;
    let old = snapshot(tx)?;
    if old.revision != current.revision {
        return Err(ContractError::new(ErrorCode::TargetChanged, "library revision changed"));
    }
    validate_contents(&current)?;
    current.revision = revision.checked_add(1).ok_or_else(capacity)?.to_string();
    let json = serde_json::to_string(&current).map_err(|_| unavailable())?;
    if json.len() > MAX_BYTES { return Err(capacity()); }
    check_images(tx, &current, true, |_| Ok(()))?;
    // Refuse growth beyond today's decode limits. Older snapshots above
    // those limits must still open, back up, restore and allow removals.
    let original: HashSet<_> = references(&old).map(|p| &p.id).collect();
    if references(&current).any(|p| !original.contains(&p.id)) {
        let mut budget = DecodeBudget::library();
        let mut seen = HashSet::new();
        for png in references(&current).filter(|p| seen.insert(&p.id)) {
            checkpoint()?;
            budget.charge(&read_png(tx, png)?)?;
        }
    }
    transfer_policy::update(tx, &old, &current, change)?;
    if tx.execute("UPDATE library SET snapshot=?1 WHERE id=1", [json]).map_err(sql_error)? != 1 {
        return Err(unavailable());
    }
    Ok(current)
}

impl Store {
    pub(crate) fn material_png(&self, revision: &str, item_id: &str) -> ContractResult<Vec<u8>> {
        self.material_images(revision, &[item_id.to_string()])?.remove(item_id).ok_or_else(unavailable)
    }

    pub(crate) fn material_images(&self, revision: &str, ids: &[String]) -> ContractResult<HashMap<String, Vec<u8>>> {
        if ids.is_empty() || ids.len() > MAX_ITEMS { return Err(capacity()); }
        let library = load(&self.conn)?;
        if revision != library.revision {
            return Err(ContractError::new(ErrorCode::TargetChanged, "library revision changed"));
        }
        let mut images = HashMap::new();
        let mut total = 0;
        for id in ids {
            if images.contains_key(id) { continue; }
            let png = library.collections.iter().flat_map(|c| &c.items).find(|item| &item.id == id)
                .and_then(|item| item.png.as_ref())
                .ok_or_else(|| ContractError::new(ErrorCode::NotFound, "material image not found"))?;
            total += png.bytes;
            if total > MAX_COLLECTION_PNG { return Err(capacity()); }
            images.insert(id.clone(), read_png(&self.conn, png)?);
        }
        Ok(images)
    }

    pub fn library(&mut self, request: LibraryRequest) -> ContractResult<Library> {
        self.library_while(request, &|| Ok(()))
    }

    pub(crate) fn library_while(
        &mut self, request: LibraryRequest, checkpoint: &dyn Fn() -> ContractResult<()>,
    ) -> ContractResult<Library> {
        let expected = match &request {
            LibraryRequest::Load => return load(&self.conn),
            LibraryRequest::Save { library } => &library.revision,
            LibraryRequest::Append { revision, .. } | LibraryRequest::AppendMixed {revision, ..} => revision,
        };
        parse_revision(expected)?;
        // Lock before comparing revisions. No writer can change the snapshot or
        // delete clips between the check and the final atomic replacement.
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let mut current = load(&tx)?;
        if expected != &current.revision {
            return Err(ContractError::new(
                ErrorCode::TargetChanged,
                "library revision changed, reload before saving",
            ));
        }
        let change = match request {
            LibraryRequest::Save { library } => {
                current = library;
                Change::Edit
            }
            LibraryRequest::Append {
                collection_id,
                clip_ids,
                ..
            } => append_items(&tx, &mut current, &collection_id, clip_ids, None, checkpoint)?,
            LibraryRequest::AppendMixed { collection_id, clip_ids, png_ids, .. } =>
                append_items(&tx, &mut current, &collection_id, clip_ids, Some(png_ids), checkpoint)?,
            LibraryRequest::Load => unreachable!(),
        };
        let current = replace_with(&tx, current, change, checkpoint)?;
        checkpoint()?;
        tx.commit().map_err(sql_error)?;
        Ok(current)
    }
}

#[cfg(test)]
mod tests;
