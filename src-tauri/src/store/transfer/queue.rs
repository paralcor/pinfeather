//! Project saved wire bytes into the exact collection shape that import
//! uses. Ordinary rejections and local I/O failures are always retryable.
//! Only an authenticated empty-library overflow can narrow the revision range.
use super::{capacity, check_pair, checked, denied, invalid, library, sql_error, unavailable,
    wire, Connection, ContractError, ContractResult, ErrorCode, OptionalExtension, Serialize,
    Store, TransactionBehavior};
use rusqlite::params;
use std::io::{self, Read};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct BlockedCollection {
    pub seq: String,
    pub reason: &'static str,
    pub fingerprint: String,
}

pub(super) fn collection(
    name: &str, parts: Vec<wire::Part<'_>>,
    mut image: impl FnMut(&[u8]) -> ContractResult<library::PngRef>,
) -> ContractResult<library::Collection> {
    let mut items = Vec::with_capacity(parts.len());
    let mut budget = crate::png_clip::DecodeBudget::default();
    let id = || uuid::Uuid::new_v4().to_string();
    for part in parts {
        let (text, png) = match part {
            wire::Part::Text(value) => (value.to_owned(), None),
            wire::Part::Png(data) => {
                budget.charge(data)?;
                (String::new(), Some(image(data)?))
            }
        };
        items.push(library::Item { id: id(), text, png });
    }
    Ok(library::Collection {
        id: id(), name: format!("收到 · {name}").chars().take(80).collect(), items,
    })
}

// Limit serialized UTF-8 bytes, including escaped control characters, without
// allocating a second JSON buffer that could be six times the text size.
struct JsonSize(usize);

impl io::Write for JsonSize {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

pub(super) fn projected_bytes(body: &[u8], revision: u64) -> ContractResult<usize> {
    let packet = wire::decode(body).map_err(|err| {
        if err.code == ErrorCode::PermissionUnknown { invalid() } else { err }
    })?;
    let name = packet.name.ok_or_else(invalid)?;
    let incoming = collection(name, packet.parts, |data| {
        crate::png_clip::validate(data)?;
        let mut crc = flate2::Crc::new();
        crc.update(data);
        Ok(library::PngRef {
            id: uuid::Uuid::new_v4().to_string(), bytes: data.len(), crc32: crc.sum(),
        })
    })?;
    let empty = library::Library {
        revision: revision.to_string(), collections: vec![incoming], templates: vec![],
    };
    library::validate_contents(&empty)?;
    let mut size = JsonSize(0);
    serde_json::to_writer(&mut size, &empty).map_err(|_| unavailable())?;
    Ok(size.0)
}

pub(super) fn check(body: &[u8], revision: u64) -> ContractResult<()> {
    if projected_bytes(body, revision)? > library::MAX_BYTES { return Err(capacity()); }
    Ok(())
}

pub(crate) fn collection_fingerprint(pair: &str, seq: u64, body: &[u8]) -> ContractResult<String> {
    let seq = checked(seq)?;
    crate::session_check::grant::sha256(
        pair.as_bytes().chain(seq.to_be_bytes().as_slice()).chain(body),
    ).map_err(|_| unavailable())
}

fn inspect(db: &Connection, pair: &str, rejected: Option<&str>) -> ContractResult<Option<BlockedCollection>> {
    check_pair(db, pair)?;
    let head: Option<(i64, Vec<u8>)> = db.query_row(
        "SELECT seq,body FROM lan_outbox WHERE seq=(SELECT min(seq) FROM lan_outbox)
         AND clip_id IS NULL", [], |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional().map_err(sql_error)?;
    let Some((seq, body)) = head else { return Ok(None) };
    let fingerprint = || collection_fingerprint(pair, seq as u64, &body);
    let (reason, fingerprint) = match projected_bytes(&body, 1) {
        Ok(bytes) if bytes > library::MAX_BYTES => ("too_large", fingerprint()?),
        Ok(bytes) => {
            let Some(rejected) = rejected else { return Ok(None) };
            // Only decimal digits change. Reuse this single decode to test
            // the widest revision without reprocessing untrusted images.
            let extra = u64::MAX.ilog10() as usize;
            if bytes + extra <= library::MAX_BYTES { return Ok(None); }
            let current = fingerprint()?;
            if current != rejected { return Ok(None); }
            ("peer_limit", current)
        }
        Err(e) if e.code == ErrorCode::CapacityExceeded => ("too_large", fingerprint()?),
        Err(e) if e.code == ErrorCode::InvalidInput => ("invalid", fingerprint()?),
        Err(e) => return Err(e),
    };
    Ok(Some(BlockedCollection { seq: seq.to_string(), reason, fingerprint }))
}

impl Store {
    pub(crate) fn blocked_collection(&self, pair: &str, rejected: Option<&str>) -> ContractResult<Option<BlockedCollection>> {
        let tx = self.conn.unchecked_transaction().map_err(sql_error)?;
        inspect(&tx, pair, rejected)
    }

    pub(crate) fn discard_blocked_collection(
        &mut self, pair: &str, seq: u64, fingerprint: &str, rejected: Option<&str>,
        checkpoint: impl FnOnce() -> ContractResult<()>,
    ) -> ContractResult<()> {
        let seq = checked(seq)?;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql_error)?;
        let changed = || ContractError::new(ErrorCode::TargetChanged, "blocked collection changed");
        let head = inspect(&tx, pair, rejected)?.ok_or_else(changed)?;
        if head.seq != seq.to_string() || head.fingerprint != fingerprint { return Err(changed()); }
        let deleted = tx.execute(
            "DELETE FROM lan_outbox WHERE seq=?1 AND clip_id IS NULL
             AND seq=(SELECT min(seq) FROM lan_outbox)", [seq],
        ).map_err(sql_error)?;
        if deleted != 1 { return Err(changed()); }
        // Preserve holes in the sequence. A deliberate discard is not an ACK.
        let counted = tx.execute(
            "UPDATE lan_peer SET skipped=skipped+1 WHERE id=1 AND pair=?1", params![pair],
        ).map_err(sql_error)?;
        if counted != 1 { return Err(denied()); }
        checkpoint()?;
        tx.commit().map_err(sql_error)
    }
}
