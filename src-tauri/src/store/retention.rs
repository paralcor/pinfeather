//! Cleanup starts only after a local preview has been confirmed. Protected rows
//! count towards each limit, but are never candidates, even for byte pressure.
use super::{
    read_usage, sql_error, unavailable, ContractError, ContractResult, ErrorCode, HistoryUsage,
    Store, JS_SAFE_INTEGER_MAX, MAX_HISTORY_ITEMS, MAX_HISTORY_PAYLOAD_BYTES,
};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub(super) const RETENTION_SQL: &str = "CREATE TABLE retention (
    id INTEGER PRIMARY KEY CHECK(id=1),
    enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
    max_days INTEGER NOT NULL CHECK(max_days BETWEEN 0 AND 36500),
    max_items INTEGER NOT NULL CHECK(max_items BETWEEN 1 AND 10000),
    max_payload_bytes INTEGER NOT NULL CHECK(max_payload_bytes BETWEEN 1 AND 268435456),
    double_copy INTEGER NOT NULL CHECK(double_copy IN (0,1))
)";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionPolicy {
    pub enabled: bool,
    /// Zero leaves age unbounded. Count and bytes still have hard ceilings.
    pub max_days: i64,
    pub max_items: i64,
    pub max_payload_bytes: i64,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            max_days: 0,
            max_items: MAX_HISTORY_ITEMS as i64,
            max_payload_bytes: MAX_HISTORY_PAYLOAD_BYTES as i64,
        }
    }
}

impl RetentionPolicy {
    pub fn validate(&self) -> ContractResult<()> {
        if !(0..=36500).contains(&self.max_days)
            || !(1..=MAX_HISTORY_ITEMS as i64).contains(&self.max_items)
            || !(1..=MAX_HISTORY_PAYLOAD_BYTES as i64).contains(&self.max_payload_bytes)
        {
            return Err(ContractError::invalid_input("invalid retention limits"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RetentionPreview {
    pub token: String,
    pub policy: RetentionPolicy,
    pub remove_items: i64,
    pub remove_bytes: i64,
    pub usage: HistoryUsage,
    pub can_apply: bool,
}

pub(crate) struct AppliedRetention {
    pub usage: HistoryUsage,
    pub enabled: bool,
    pub pruned_ids: Vec<i64>,
}

pub(super) struct Pending {
    preview: RetentionPreview,
    previous: RetentionPolicy,
    targets: Vec<i64>,
}

pub(super) fn initialize(tx: &Transaction<'_>) -> ContractResult<()> {
    tx.execute_batch(RETENTION_SQL).map_err(sql_error)?;
    let defaults = RetentionPolicy::default();
    tx.execute(
        "INSERT INTO retention VALUES(1,0,0,?1,?2,0)",
        params![defaults.max_items, defaults.max_payload_bytes],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(super) fn load(conn: &Connection) -> ContractResult<(RetentionPolicy, bool)> {
    // SQLite quick_check can miss damaged CHECK constraints, and rusqlite
    // decodes any nonzero integer as true. Never arm either action implicitly.
    let (enabled, max_days, max_items, max_payload_bytes, double_copy) = conn
        .query_row(
            "SELECT enabled,max_days,max_items,max_payload_bytes,double_copy FROM retention
         WHERE id=1 AND (SELECT count(*) FROM retention)=1",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .map_err(sql_error)?;
    if !matches!(enabled, 0 | 1) || !matches!(double_copy, 0 | 1) {
        return Err(unavailable());
    }
    let policy = RetentionPolicy {
        enabled: enabled == 1,
        max_days,
        max_items,
        max_payload_bytes,
    };
    policy.validate().map_err(|_| unavailable())?;
    Ok((policy, double_copy == 1))
}

fn changed() -> ContractError {
    ContractError::new(ErrorCode::TargetChanged, "history changed, preview again")
}

fn capacity() -> ContractError {
    ContractError::new(
        ErrorCode::CapacityExceeded,
        "history cannot fit within retention limits",
    )
}

fn cutoff(days: i64) -> ContractResult<i64> {
    if days == 0 {
        return Ok(0);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| unavailable())?;
    let millis = i64::try_from(now.as_millis()).map_err(|_| unavailable())?;
    if millis > JS_SAFE_INTEGER_MAX {
        return Err(unavailable());
    }
    Ok((millis - days * 86_400_000).max(0))
}

#[derive(Default)]
struct Plan {
    ids: Vec<i64>,
    bytes: i64,
}

struct Incoming {
    captured_at_ms: i64,
    bytes: i64,
}

impl Plan {
    // Reserve the incoming capture before selecting any victims. A failed fit
    // yields no partial plan, including when older clips have already expired.
    fn build(
        conn: &Connection,
        policy: RetentionPolicy,
        usage: &HistoryUsage,
        incoming: Option<Incoming>,
    ) -> ContractResult<Option<Self>> {
        let mut plan = Self::default();
        if !policy.enabled {
            return Ok(Some(plan));
        }
        let mut items = usage.items + i64::from(incoming.is_some());
        let mut bytes = usage.payload_bytes + incoming.as_ref().map_or(0, |clip| clip.bytes);
        let before = cutoff(policy.max_days)?;
        if incoming
            .as_ref()
            .is_some_and(|clip| clip.captured_at_ms < before)
        {
            return Ok(None);
        }
        let over = |items, bytes| items > policy.max_items || bytes > policy.max_payload_bytes;
        if !over(items, bytes) && before == 0 {
            return Ok(Some(plan));
        }
        let mut stmt = conn
            .prepare(
                "SELECT id,captured_at_ms,payload_bytes FROM clips
             WHERE id NOT IN (SELECT clip_id FROM favorites)
             ORDER BY captured_at_ms,id",
            )
            .map_err(sql_error)?;
        let mut rows = stmt.query([]).map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            let captured: i64 = row.get(1).map_err(sql_error)?;
            if captured >= before && !over(items, bytes) {
                break;
            }
            // A delayed capture or a clock rollback must not evict a newer row.
            // Equal timestamps keep the incoming row by its larger AUTOINCREMENT id.
            if incoming
                .as_ref()
                .is_some_and(|clip| clip.captured_at_ms < captured)
            {
                return Ok(None);
            }
            let size: i64 = row.get(2).map_err(sql_error)?;
            let id: i64 = row.get(0).map_err(sql_error)?;
            if id <= 0 || plan.ids.len() >= MAX_HISTORY_ITEMS as usize {
                return Err(unavailable());
            }
            plan.ids.push(id);
            plan.bytes += size;
            bytes -= size;
            items -= 1;
        }
        Ok((!over(items, bytes)).then_some(plan))
    }

    fn remove(&self, tx: &Transaction<'_>) -> ContractResult<()> {
        self.remove_while(tx, &|| true)
    }

    fn remove_while(
        &self,
        tx: &Transaction<'_>,
        authorize: &dyn Fn() -> bool,
    ) -> ContractResult<()> {
        for ids in self.ids.chunks(256) {
            if !authorize() {
                return Err(changed());
            }
            let parameters = std::iter::repeat_n("?", ids.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "DELETE FROM clips WHERE id IN ({parameters}) AND NOT EXISTS
                (SELECT 1 FROM favorites WHERE clip_id=clips.id)"
            );
            if tx
                .execute(&sql, rusqlite::params_from_iter(ids))
                .map_err(sql_error)?
                != ids.len()
            {
                return Err(changed());
            }
        }
        Ok(())
    }
}

pub(super) fn before_insert(
    tx: &Transaction<'_>,
    usage: &HistoryUsage,
    captured_at_ms: i64,
    bytes: i64,
) -> ContractResult<(HistoryUsage, Vec<i64>)> {
    let (policy, _) = load(tx)?;
    let incoming = Incoming {
        captured_at_ms,
        bytes,
    };
    let plan = Plan::build(tx, policy, usage, Some(incoming))?.ok_or_else(capacity)?;
    // The insert hot path only validates actual victims, never rescans all payloads.
    super::check_history_records(tx, Some(&plan.ids))?;
    plan.remove(tx)?;
    let remaining = HistoryUsage {
        items: usage.items - plan.ids.len() as i64,
        payload_bytes: usage.payload_bytes - plan.bytes,
        favorites: usage.favorites,
    };
    Ok((remaining, plan.ids))
}

pub(super) fn startup(conn: &mut Connection, authorize: &dyn Fn() -> bool) -> ContractResult<()> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    let (policy, _) = load(&tx)?;
    if policy.enabled {
        // An impossible quota must not block opening the history to unstar
        // items, change the limit or disable cleanup.
        if let Some(plan) = Plan::build(&tx, policy, &read_usage(&tx)?, None)? {
            if !plan.ids.is_empty() {
                // Journal setup can release the earlier write lock. Check the
                // actual rows again under the lock that protects their deletion.
                if super::check_database(&tx)? != super::SchemaState::Current {
                    return Err(unavailable());
                }
                plan.remove_while(&tx, authorize)?;
                // The host and shutdown decide under the same state lock.
                // Losing this final decision rolls back every preceding batch.
                if !authorize() {
                    return Err(changed());
                }
            }
        }
    }
    tx.commit().map_err(sql_error)
}

impl Store {
    pub fn retention_policy(&self) -> ContractResult<RetentionPolicy> {
        load(&self.conn).map(|(policy, _)| policy)
    }

    pub fn double_copy_enabled(&self) -> ContractResult<bool> {
        load(&self.conn).map(|(_, enabled)| enabled)
    }

    pub fn set_double_copy_enabled(&mut self, enabled: bool) -> ContractResult<()> {
        if self
            .conn
            .execute("UPDATE retention SET double_copy=?1 WHERE id=1", [enabled])
            .map_err(sql_error)?
            != 1
        {
            return Err(unavailable());
        }
        Ok(())
    }

    pub fn preview_retention(
        &mut self,
        policy: RetentionPolicy,
    ) -> ContractResult<RetentionPreview> {
        self.pending_retention = None;
        policy.validate()?;
        let tx = self.conn.transaction().map_err(sql_error)?;
        let previous = load(&tx)?.0;
        let usage = read_usage(&tx)?;
        let plan = Plan::build(&tx, policy, &usage, None)?;
        tx.commit().map_err(sql_error)?;
        let can_apply = plan.is_some();
        let plan = plan.unwrap_or_default();
        let preview = RetentionPreview {
            token: Uuid::new_v4().to_string(),
            policy,
            remove_items: plan.ids.len() as i64,
            remove_bytes: plan.bytes,
            usage,
            can_apply,
        };
        self.pending_retention = Some(Pending {
            preview: preview.clone(),
            previous,
            targets: plan.ids,
        });
        Ok(preview)
    }

    pub fn apply_retention(&mut self, token: &str) -> ContractResult<HistoryUsage> {
        self.apply_retention_with_pruned(token)
            .map(|applied| applied.usage)
    }

    pub(crate) fn apply_retention_with_pruned(
        &mut self,
        token: &str,
    ) -> ContractResult<AppliedRetention> {
        let pending = self.pending_retention.take().ok_or_else(changed)?;
        let preview = pending.preview;
        if token != preview.token {
            return Err(changed());
        }
        if !preview.can_apply {
            return Err(capacity());
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let usage = read_usage(&tx)?;
        if load(&tx)?.0 != pending.previous || usage != preview.usage {
            return Err(changed());
        }
        let policy = preview.policy;
        let plan = Plan::build(&tx, policy, &usage, None)?.ok_or_else(changed)?;
        if plan.ids != pending.targets || plan.bytes != preview.remove_bytes {
            return Err(changed());
        }
        if policy.enabled {
            super::check_history_records(&tx, None)?;
        }
        plan.remove(&tx)?;
        if tx.execute(
            "UPDATE retention SET enabled=?1,max_days=?2,max_items=?3,max_payload_bytes=?4 WHERE id=1",
            params![policy.enabled, policy.max_days, policy.max_items, policy.max_payload_bytes],
        ).map_err(sql_error)? != 1 {
            return Err(unavailable());
        }
        let usage = read_usage(&tx)?;
        tx.commit().map_err(sql_error)?;
        Ok(AppliedRetention {
            usage,
            enabled: policy.enabled,
            pruned_ids: plan.ids,
        })
    }
}
