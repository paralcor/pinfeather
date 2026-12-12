//! An ordered, versioned snapshot. Text is copied, never linked to history rows.
use super::{sql_error, unavailable, ContractError, ContractResult, ErrorCode, Store};
use crate::contracts::{parse_positive_id_str, positive_id_as_i64};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashSet;
use uuid::Uuid;

const MAX_BYTES: usize = 4 * 1024 * 1024;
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

fn validate_contents(library: &Library) -> ContractResult<()> {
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
        for item in &collection.items {
            check_id(&item.id)?;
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

pub(super) fn load(conn: &Connection) -> ContractResult<Library> {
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
) -> ContractResult<()> {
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
    let mut statement = conn
        .prepare(
            "SELECT c.text_full, p.data FROM clips c LEFT JOIN payloads p
                  ON c.id=p.clip_id AND p.format_name='CF_UNICODETEXT' WHERE c.id = ?1",
        )
        .map_err(sql_error)?;
    let mut bytes = 0;
    for id in clip_ids {
        let id = positive_id_as_i64(&parse_positive_id_str(&id)?);
        let (text, payload) = statement
            .query_row([id], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<Vec<u8>>>(1)?,
                ))
            })
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| ContractError::new(ErrorCode::NotFound, "clip not found"))?;
        let text = text.ok_or_else(|| ContractError::invalid_input("clip has no Unicode text"))?;
        bytes += text.len();
        if text.len() > MAX_ITEM_BYTES || bytes > MAX_BYTES {
            return Err(capacity());
        }
        // A restored database may have a valid schema but a stale search projection.
        // Compare through the first UTF-16 terminator, ignoring allocation padding.
        let payload = payload.ok_or_else(unavailable)?;
        if payload.len() > crate::contracts::MAX_TEXT_FORMAT_BYTES
            || payload.len() % 2 != 0
            || !payload.starts_with(
                &text
                    .encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
        {
            return Err(unavailable());
        }
        collection.items.push(Item {
            id: Uuid::new_v4().to_string(),
            text,
        });
    }
    Ok(())
}

impl Store {
    pub fn library(&mut self, request: LibraryRequest) -> ContractResult<Library> {
        let expected = match &request {
            LibraryRequest::Load => return load(&self.conn),
            LibraryRequest::Save { library } => &library.revision,
            LibraryRequest::Append { revision, .. } => revision,
        };
        let revision = parse_revision(expected)?;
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
        match request {
            LibraryRequest::Save { library } => current = library,
            LibraryRequest::Append {
                collection_id,
                clip_ids,
                ..
            } => append_items(&tx, &mut current, &collection_id, clip_ids)?,
            LibraryRequest::Load => unreachable!(),
        }
        validate_contents(&current)?;
        current.revision = revision.checked_add(1).ok_or_else(capacity)?.to_string();
        let json = serde_json::to_string(&current).map_err(|_| unavailable())?;
        if json.len() > MAX_BYTES {
            return Err(capacity());
        }
        if tx
            .execute("UPDATE library SET snapshot = ?1 WHERE id = 1", [json])
            .map_err(sql_error)?
            != 1
        {
            return Err(unavailable());
        }
        tx.commit().map_err(sql_error)?;
        Ok(current)
    }
}

#[cfg(test)]
mod tests;
