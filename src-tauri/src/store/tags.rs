//! A tag belongs to a history row. Removing its last reference frees its name.
use super::{sql_error, unavailable, ContractError, ContractResult, ErrorCode, Store};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

const PER_CLIP: usize = 16;
const DISTINCT_NAMES: usize = 256;
pub(super) const TAGS_SQL: &str = "CREATE TABLE clip_tags (
    clip_id INTEGER NOT NULL REFERENCES clips(id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK(typeof(name)='text' AND length(CAST(name AS BLOB)) BETWEEN 1 AND 128),
    PRIMARY KEY(clip_id,name)
)";
pub(super) const INDEX_SQL: &str = "CREATE INDEX clip_tags_name ON clip_tags(name,clip_id)";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipTags {
    pub clip_id: String,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagCount {
    pub name: String,
    pub count: i64,
}

pub fn validate_name(name: &str) -> ContractResult<()> {
    if name.is_empty()
        || name.len() > 128
        || name.trim() != name
        || name.chars().count() > 32
        || name.chars().any(char::is_control)
    {
        return Err(ContractError::invalid_input("invalid tag name"));
    }
    Ok(())
}

fn canonical(names: &[String]) -> ContractResult<Vec<String>> {
    if names.len() > PER_CLIP {
        return Err(ContractError::new(
            ErrorCode::CapacityExceeded,
            "too many tags on clip",
        ));
    }
    for name in names {
        validate_name(name)?;
    }
    let mut sorted = names.to_vec();
    sorted.sort_unstable();
    if sorted.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(ContractError::invalid_input("duplicate tag"));
    }
    Ok(sorted)
}

fn counts(conn: &Connection) -> ContractResult<Vec<TagCount>> {
    let mut stmt = conn
        .prepare("SELECT name,count(*) FROM clip_tags GROUP BY name ORDER BY name LIMIT ?1")
        .map_err(sql_error)?;
    let rows = stmt
        .query_map([DISTINCT_NAMES as i64 + 1], |row| {
            Ok(TagCount {
                name: row.get(0)?,
                count: row.get(1)?,
            })
        })
        .map_err(sql_error)?;
    let tags = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_error)?;
    if tags.len() > DISTINCT_NAMES {
        return Err(ContractError::new(
            ErrorCode::CapacityExceeded,
            "too many distinct tags",
        ));
    }
    for tag in &tags {
        validate_name(&tag.name).map_err(|_| unavailable())?;
    }
    Ok(tags)
}

pub(super) fn check(conn: &Connection) -> ContractResult<()> {
    counts(conn).map_err(|error| {
        if error.code == ErrorCode::CapacityExceeded {
            unavailable()
        } else {
            error
        }
    })?;
    let too_many: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM clip_tags GROUP BY clip_id HAVING count(*) > ?1)",
            [PER_CLIP as i64],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    if too_many {
        return Err(unavailable());
    }
    Ok(())
}

fn read(conn: &Connection, id: i64) -> ContractResult<ClipTags> {
    if id <= 0 {
        return Err(ContractError::invalid_input("invalid history id"));
    }
    let mut stmt = conn
        .prepare(
            "SELECT t.name FROM clips c LEFT JOIN clip_tags t ON t.clip_id=c.id
         WHERE c.id=?1 ORDER BY t.name",
        )
        .map_err(sql_error)?;
    let mut rows = stmt.query([id]).map_err(sql_error)?;
    let mut tags = Vec::new();
    // An untagged clip has one NULL result, a missing clip has no row.
    let mut row = rows
        .next()
        .map_err(sql_error)?
        .ok_or_else(|| ContractError::new(ErrorCode::NotFound, "clip not found"))?;
    while let Some(name) = row.get::<_, Option<String>>(0).map_err(sql_error)? {
        tags.push(name);
        let Some(next) = rows.next().map_err(sql_error)? else {
            break;
        };
        row = next;
    }
    Ok(ClipTags {
        clip_id: id.to_string(),
        tags,
    })
}

fn changed() -> ContractError {
    ContractError::new(
        ErrorCode::TargetChanged,
        "tags changed, reload before saving",
    )
}

impl Store {
    pub fn list_tags(&self) -> ContractResult<Vec<TagCount>> {
        counts(&self.conn)
    }

    pub fn clip_tags(&self, clip_id: i64) -> ContractResult<ClipTags> {
        read(&self.conn, clip_id)
    }

    pub fn replace_clip_tags(
        &mut self,
        clip_id: i64,
        expected: &[String],
        tags: &[String],
    ) -> ContractResult<ClipTags> {
        let expected = canonical(expected)?;
        let tags = canonical(tags)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let current = read(&tx, clip_id)?;
        if current.tags != expected {
            return Err(changed());
        }
        if current.tags != tags {
            tx.execute("DELETE FROM clip_tags WHERE clip_id=?1", [clip_id])
                .map_err(sql_error)?;
            for name in &tags {
                tx.execute(
                    "INSERT INTO clip_tags(clip_id,name) VALUES(?1,?2)",
                    params![clip_id, name],
                )
                .map_err(sql_error)?;
            }
            // Count after replacement so an edit may reuse the last free slot.
            counts(&tx)?;
        }
        tx.commit().map_err(sql_error)?;
        Ok(ClipTags {
            clip_id: current.clip_id,
            tags,
        })
    }

    pub fn rename_tag(
        &mut self,
        name: &str,
        expected_count: i64,
        replacement: Option<&str>,
    ) -> ContractResult<Vec<TagCount>> {
        validate_name(name)?;
        if expected_count < 1 {
            return Err(ContractError::invalid_input("invalid tag count"));
        }
        if let Some(new_name) = replacement {
            validate_name(new_name)?;
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let affected = if let Some(new_name) = replacement {
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM clip_tags WHERE name=?1)",
                    [new_name],
                    |row| row.get(0),
                )
                .map_err(sql_error)?;
            if exists {
                return Err(changed());
            }
            tx.execute(
                "UPDATE clip_tags SET name=?1 WHERE name=?2",
                params![new_name, name],
            )
        } else {
            tx.execute("DELETE FROM clip_tags WHERE name=?1", [name])
        }
        .map_err(sql_error)?;
        if affected as i64 != expected_count {
            return Err(changed());
        }
        let result = counts(&tx)?;
        tx.commit().map_err(sql_error)?;
        Ok(result)
    }
}
