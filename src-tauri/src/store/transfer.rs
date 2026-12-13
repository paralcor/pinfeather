//! Durable delivery shares the history writer. No socket or remote identifier
//! ever acquires a second database connection.
use super::{library, sql_error, transfer_policy, unavailable, ContractError, ContractResult,
    ErrorCode, InsertResult, Payload, Snapshot, SourceConfidence, Store};
use crate::lan::{Envelope, MAX_BODY_BYTES};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;

#[cfg(test)]
mod tests;

mod queue;
pub(crate) use queue::{collection_fingerprint, BlockedCollection};
mod wire;
pub(crate) use wire::is_collection;

const MAX_PENDING_CLIPS: i64 = 512;
const MAX_PENDING_COLLECTIONS: i64 = 8;
const MAX_SAVED_BYTES: i64 = 64 * 1024 * 1024;

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Queue {
    pub clips: i64,
    pub collections: i64,
    pub skipped: i64,
    pub sent: i64,
    pub received: i64,
}

#[derive(Serialize)]
pub(crate) struct CollectionReceipt {
    pub collection_id: String,
    pub revision: String,
}

pub(crate) enum Received {
    Duplicate,
    EmptyLibraryOverflow,
    History(InsertResult),
    Collection(CollectionReceipt),
}

fn capacity() -> ContractError {
    ContractError::new(ErrorCode::CapacityExceeded, "device transfer capacity exceeded")
}

fn invalid() -> ContractError {
    ContractError::invalid_input("invalid device transfer")
}

fn denied() -> ContractError {
    ContractError::new(ErrorCode::PermissionUnknown, "device transfer not authorized")
}

fn checked(seq: u64) -> ContractResult<i64> {
    i64::try_from(seq).ok().filter(|v| *v > 0).ok_or_else(invalid)
}

fn check_pair(db: &Connection, pair: &str) -> ContractResult<i64> {
    db.query_row("SELECT last_received FROM lan_peer WHERE id=1 AND pair=?1",
        [pair], |r| r.get(0)).optional().map_err(sql_error)?.ok_or_else(denied)
}

fn reserve(db: &Connection) -> ContractResult<i64> {
    db.query_row("UPDATE lan_peer SET next_seq=next_seq+1 WHERE id=1 AND next_seq<9223372036854775807
        RETURNING next_seq-1", [], |r| r.get(0)).optional().map_err(sql_error)?.ok_or_else(capacity)
}

fn record_incoming(db: &Connection, pair: &str, seq: i64) -> ContractResult<()> {
    let rows = db.execute("UPDATE lan_peer SET last_received=?1,received=received+1
        WHERE id=1 AND pair=?2 AND last_received<?1", params![seq, pair]).map_err(sql_error)?;
    if rows != 1 { return Err(denied()); }
    Ok(())
}

impl Store {
    pub(crate) fn device_pair(&self) -> ContractResult<Option<String>> {
        self.conn.query_row("SELECT pair FROM lan_peer WHERE id=1", [], |row| row.get(0))
            .optional().map_err(sql_error)
    }

    /// This path is exclusive to mutual confirmation, never restart/reconnect.
    pub(crate) fn bind_device(&mut self, pair: &str) -> ContractResult<()> {
        if pair.len() != 32 || !pair.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(invalid());
        }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql_error)?;
        let current: Option<String> = tx.query_row("SELECT pair FROM lan_peer WHERE id=1",
            [], |r| r.get(0)).optional().map_err(sql_error)?;
        if let Some(current) = current {
            if current != pair { return Err(denied()); }
            return tx.commit().map_err(sql_error);
        }
        tx.execute("INSERT INTO lan_peer VALUES(1,?1,0,0,1,0,0,0)", [pair]).map_err(sql_error)?;
        tx.commit().map_err(sql_error)
    }

    pub(crate) fn revoke_device(&mut self, pair: &str) -> ContractResult<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql_error)?;
        // A pending binding can be cancelled before a peer row is written.
        // Never touch another identity's outbox during that recovery.
        let current: Option<String> = tx.query_row("SELECT pair FROM lan_peer WHERE id=1",
            [], |r| r.get(0)).optional().map_err(sql_error)?;
        if !pair.is_empty() && current.as_deref().is_some_and(|bound| bound != pair) {
            return Err(denied());
        }
        if pair.is_empty() || current.as_deref() == Some(pair) {
            tx.execute_batch("DELETE FROM lan_outbox; DELETE FROM lan_peer;").map_err(sql_error)?;
        }
        tx.commit().map_err(sql_error)
    }

    pub(crate) fn device_queue(&self, pair: &str) -> ContractResult<Queue> {
        self.conn.query_row("SELECT (SELECT count(clip_id) FROM lan_outbox),
            (SELECT count(body) FROM lan_outbox),skipped,sent,received FROM lan_peer
            WHERE id=1 AND pair=?1", [pair], |r| Ok(Queue {
                clips: r.get(0)?, collections: r.get(1)?, skipped: r.get(2)?,
                sent: r.get(3)?, received: r.get(4)?,
            })).optional().map_err(sql_error)?.ok_or_else(denied)
    }

    pub(crate) fn insert_local(&mut self, snapshot: &Snapshot, favorite: bool,
        allowed: bool, pair: Option<&str>) -> ContractResult<InsertResult> {
        let text = snapshot.payloads.iter().find(|p| p.format_name == "CF_UNICODETEXT");
        let permitted = allowed && text.is_none_or(|p| !crate::sharing::contains_token(&p.data))
            && (text.is_some_and(|p| p.data.len() > 2 && p.data[..2] != [0, 0])
                || snapshot.payloads.iter().any(|p| p.format_name == "PNG"));
        self.insert_with(snapshot, favorite, |tx, id| {
            if permitted { transfer_policy::allow_clip(tx, id)?; }
            let Some(pair) = pair else { return Ok(()) };
            check_pair(tx, pair)?;
            let count: i64 = tx.query_row("SELECT count(clip_id) FROM lan_outbox", [], |r| r.get(0))
                .map_err(sql_error)?;
            if !permitted || count >= MAX_PENDING_CLIPS {
                tx.execute("UPDATE lan_peer SET skipped=skipped+1 WHERE id=1", []).map_err(sql_error)?;
                return Ok(());
            }
            let seq = reserve(tx)?;
            tx.execute("INSERT INTO lan_outbox(seq,clip_id) VALUES(?1,?2)", params![seq,id])
                .map_err(sql_error)?;
            Ok(())
        })
    }

    pub(crate) fn send_collection(&mut self, pair: &str, revision: &str, id: &str) -> ContractResult<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql_error)?;
        check_pair(&tx, pair)?;
        let current = library::load(&tx)?;
        if current.revision != revision {
            return Err(ContractError::new(ErrorCode::TargetChanged, "material selection changed"));
        }
        let selected = current.collections.iter().find(|c| c.id == id).ok_or_else(invalid)?;
        if !transfer_policy::collection_allowed(&tx, selected)? { return Err(denied()); }
        let (count, bytes): (i64, i64) = tx.query_row(
            "SELECT count(body),coalesce(sum(length(body)),0) FROM lan_outbox",
            [], |r| Ok((r.get(0)?, r.get(1)?))).map_err(sql_error)?;
        if count >= MAX_PENDING_COLLECTIONS { return Err(capacity()); }
        let mut message = wire::Builder::new(Some(&selected.name))?;
        for item in &selected.items {
            if let Some(reference) = &item.png {
                message.image(&library::read_png(&tx, reference)?)?;
            } else {
                message.text(&item.text)?;
            }
        }
        let body = message.finish()?;
        if bytes > MAX_SAVED_BYTES - body.len() as i64 { return Err(capacity()); }
        // The receiver's next revision may take all twenty decimal digits.
        // Validate the immutable wire snapshot before reserving its sequence.
        queue::check(&body, u64::MAX)?;
        let seq = reserve(&tx)?;
        tx.execute("INSERT INTO lan_outbox(seq,body) VALUES(?1,?2)", params![seq,body])
            .map_err(sql_error)?;
        tx.commit().map_err(sql_error)
    }

    fn outgoing_clip(&self, id: i64, owner_allowed: &impl Fn(Option<&str>) -> bool) -> ContractResult<Vec<u8>> {
        if !transfer_policy::clip_allowed(&self.conn, id)? { return Err(denied()); }
        let clip = self.get(id)?.ok_or_else(unavailable)?;
        if !owner_allowed(clip.snapshot.source_process.as_deref()) { return Err(denied()); }
        let mut message = wire::Builder::new(None)?;
        if let Some(text) = clip.text_full.as_deref().filter(|s| !s.is_empty()) {
            message.text(text)?;
        }
        if let Some(image) = clip.snapshot.payloads.iter().find(|p| p.format_name == "PNG") {
            message.image(&image.data)?;
        }
        message.finish()
    }

    pub(crate) fn next_transfer(&mut self, pair: &str,
        owner_allowed: impl Fn(Option<&str>) -> bool) -> ContractResult<Option<Envelope>> {
        check_pair(&self.conn, pair)?;
        let entry = self.conn.query_row(
            "SELECT seq,clip_id,body FROM lan_outbox ORDER BY seq LIMIT 1", [], |row| {
                Ok((row.get::<_,i64>(0)?, row.get::<_,Option<i64>>(1)?, row.get::<_,Option<Vec<u8>>>(2)?))
            }).optional().map_err(sql_error)?;
        let Some((seq, clip_id, saved)) = entry else { return Ok(None) };
        let body = match (clip_id, saved) {
            (None, Some(body)) => {
                // Keep every potentially deliverable legacy entry retryable.
                queue::check(&body, 1)?;
                body
            }
            (Some(id), None) => match self.outgoing_clip(id, &owner_allowed) {
                Ok(body) => body,
                // A deterministic opt-out or unsupported image cannot block
                // the entire link. Storage failures retain the queued entry.
                Err(e) if matches!(e.code, ErrorCode::PermissionUnknown |
                    ErrorCode::CapacityExceeded | ErrorCode::InvalidInput) => {
                    let tx = self.conn.transaction().map_err(sql_error)?;
                    tx.execute("DELETE FROM lan_outbox WHERE seq=?1", [seq]).map_err(sql_error)?;
                    tx.execute("UPDATE lan_peer SET skipped=skipped+1 WHERE id=1", []).map_err(sql_error)?;
                    tx.commit().map_err(sql_error)?;
                    return Ok(None);
                }
                Err(e) => return Err(e),
            },
            _ => return Err(unavailable()),
        };
        Ok(Some(Envelope { seq: seq as u64, body }))
    }

    pub(crate) fn acknowledge(&mut self, pair: &str, ack: u64) -> ContractResult<()> {
        let seq = checked(ack)?;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql_error)?;
        // The in-flight clip might already have been pruned locally. Gaps are
        // valid, but an ACK must never retire a later entry over an earlier one.
        let n = tx.execute("UPDATE lan_peer SET last_sent=?1,sent=sent+1
            WHERE id=1 AND pair=?2 AND ?1>last_sent AND ?1<next_seq
            AND NOT EXISTS(SELECT 1 FROM lan_outbox WHERE seq<?1)", params![seq, pair]).map_err(sql_error)?;
        if n != 1 { return Err(denied()); }
        tx.execute("DELETE FROM lan_outbox WHERE seq=?1", [seq]).map_err(sql_error)?;
        tx.commit().map_err(sql_error)
    }

    #[cfg(test)]
    pub(crate) fn receive_transfer(&mut self, pair: &str, msg: Envelope, now: i64) -> ContractResult<Received> {
        self.receive_transfer_with_history_admission(pair, msg, now, |_| Ok(()))
    }

    pub(crate) fn receive_transfer_with_history_admission(
        &mut self, pair: &str, msg: Envelope, now: i64,
        admit_history: impl FnOnce(u64) -> ContractResult<()>,
    ) -> ContractResult<Received> {
        let seq = checked(msg.seq)?;
        if seq <= check_pair(&self.conn, pair)? { return Ok(Received::Duplicate); }
        let packet = wire::decode(&msg.body)?;
        let Some(name) = packet.name else {
            // Replay protection is the transactional watermark, independent
            // of this local capture identity which persists after revocation.
            let item = wire::history(packet, uuid::Uuid::new_v4().to_string(), now)?;
            // Replays and collections do not consume a history reservation.
            let bytes = item.payloads.iter().map(|payload| payload.data.len() as u64).sum();
            admit_history(bytes)?;
            let result = self.insert_with(&item, false, |tx, id| {
                tx.execute("INSERT INTO lan_received VALUES(?1)", [id]).map_err(sql_error)?;
                record_incoming(tx, pair, seq)
            })?;
            if !result.inserted { return Err(unavailable()); }
            return Ok(Received::History(result));
        };

        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql_error)?;
        let mut current = library::load(&tx)?;
        let incoming = queue::collection(name, packet.parts, |png| library::insert_png(&tx, png))?;
        let collection_id = incoming.id.clone();
        current.collections.push(incoming);
        let next = current.revision.parse::<u64>().ok().and_then(|n| n.checked_add(1));
        let revision = match library::replace(&tx, current) {
            Ok(saved) => saved.revision,
            Err(error) if error.code == ErrorCode::CapacityExceeded => {
                // A full library, exhausted revision or image budget alone is
                // never proof that this snapshot cannot fit on this peer.
                if let Some(next) = next {
                    if queue::projected_bytes(&msg.body, next)? > library::MAX_BYTES {
                        tx.rollback().map_err(sql_error)?;
                        return Ok(Received::EmptyLibraryOverflow);
                    }
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        record_incoming(&tx, pair, seq)?;
        tx.commit().map_err(sql_error)?;
        Ok(Received::Collection(CollectionReceipt { collection_id, revision }))
    }
}
