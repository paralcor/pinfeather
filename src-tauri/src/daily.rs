//! Host-side history controls use the same gate and connection as capture.
use super::*;
use crate::store::{
    retention::{RetentionPolicy, RetentionPreview},
    tags::{ClipTags, TagCount},
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Load {},
    Preview {
        policy: RetentionPolicy,
    },
    Apply {
        token: String,
    },
    DoubleCopy {
        enabled: bool,
    },
    Tags {},
    ClipTags {
        clip_id: String,
    },
    ReplaceTags {
        clip_id: String,
        expected: Vec<String>,
        tags: Vec<String>,
    },
    RenameTag {
        name: String,
        expected_count: i64,
        expected_revision: String,
        replacement: String,
    },
    RemoveTag {
        name: String,
        expected_count: i64,
        expected_revision: String,
    },
}

#[derive(Serialize)]
#[serde(tag = "op", content = "value", rename_all = "snake_case")]
pub(crate) enum Response {
    Settings {
        policy: RetentionPolicy,
        double_copy: bool,
    },
    Preview(RetentionPreview),
    Applied(HistoryUsage),
    Tags(Vec<TagCount>),
    ClipTags(ClipTags),
}

fn id(value: &str) -> ContractResult<i64> {
    parse_positive_id_str(value)?;
    Ok(positive_id_as_i64(value))
}

impl HostRuntime {
    pub(crate) fn daily(&self, request: Request) -> ContractResult<Response> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let (tx, rx) = mpsc::sync_channel(1);
        if self.shared.closing.closing() {
            return Err(ContractError::new(ErrorCode::Busy, "runtime is stopping"));
        }
        self.queries
            .try_send(Query::Daily(request, deadline, tx))
            .map_err(|_| ContractError::new(ErrorCode::Busy, "history query queue is full"))?;
        self.shared.wake.notify_all();
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| {
                ContractError::new(
                    ErrorCode::Timeout,
                    "history outcome unknown; reload before retrying",
                )
            })?
    }
}

pub(super) fn on_storage(
    shared: &SharedRuntime,
    store: &mut Option<Store>,
    request: Request,
    deadline: Instant,
) -> ContractResult<Response> {
    let gate = shared.gate.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    check_favorite_write(shared, &state, deadline)?;
    if matches!(
        request,
        Request::Preview { .. } | Request::Apply { .. } | Request::DoubleCopy { .. }
    ) && (state.user_enabled || state.queue_usage().0 != 0)
    {
        return Err(ContractError::new(
            ErrorCode::Busy,
            "pause capture and wait for pending saves",
        ));
    }
    let db = store.as_mut().ok_or_else(unavailable)?;
    if let Request::RenameTag {
        expected_revision, ..
    }
    | Request::RemoveTag {
        expected_revision, ..
    } = &request
    {
        if *expected_revision != state.history_revision.to_string() {
            return Err(ContractError::new(
                ErrorCode::TargetChanged,
                "reload tags before editing",
            ));
        }
    }
    let mut changed = false;
    let mut pruned_ids = Vec::new();
    let response = match request {
        Request::Load {} => Response::Settings {
            policy: db.retention_policy()?,
            double_copy: db.double_copy_enabled()?,
        },
        Request::Preview { policy } => Response::Preview(db.preview_retention(policy)?),
        Request::Apply { token } => {
            let applied = db.apply_retention_with_pruned(&token)?;
            pruned_ids = applied.pruned_ids;
            changed = !pruned_ids.is_empty();
            state.history = applied.usage.clone();
            state.retention_enabled = applied.enabled;
            Response::Applied(applied.usage)
        }
        Request::DoubleCopy { enabled } => {
            db.set_double_copy_enabled(enabled)?;
            state.double_copy_enabled = enabled;
            state.previous_copy = None;
            Response::Settings {
                policy: db.retention_policy()?,
                double_copy: enabled,
            }
        }
        Request::Tags {} => Response::Tags(db.list_tags()?),
        Request::ClipTags { clip_id } => Response::ClipTags(db.clip_tags(id(&clip_id)?)?),
        Request::ReplaceTags {
            clip_id,
            expected,
            tags,
        } => {
            let updated = db.replace_clip_tags(id(&clip_id)?, &expected, &tags)?;
            changed = updated.tags != expected;
            Response::ClipTags(updated)
        }
        Request::RenameTag {
            name,
            expected_count,
            replacement,
            ..
        } => {
            changed = true;
            Response::Tags(db.rename_tag(&name, expected_count, Some(&replacement))?)
        }
        Request::RemoveTag {
            name,
            expected_count,
            ..
        } => {
            changed = true;
            Response::Tags(db.rename_tag(&name, expected_count, None)?)
        }
    };
    if changed {
        state.history_revision += 1;
    }
    let revision = state.history_revision;
    drop(state);
    drop(gate);
    if changed {
        shared.history_changed(revision, pruned_ids);
        shared.notify_status();
    }
    Ok(response)
}

// Keep only identity and timing. The last successfully committed clip is
// re-read on a plausible second event, never copied into a gesture cache.
pub(crate) struct Candidate {
    clip_id: i64,
    notification: u64,
    owner: crate::clipboard::capture::Owner,
    sequence: u32,
    observed: u64,
}

impl Candidate {
    pub(super) fn from_capture(item: &crate::runtime::QueuedSnapshot) -> Option<Self> {
        let response = &item.snapshot.response;
        let has = |format: &str| {
            item.snapshot
                .payloads
                .iter()
                .any(|p| p.format_name == format)
        };
        let image = has("PNG");
        // Windows also enumerates standard conversions. Accept only numeric
        // aliases with the corresponding saved representation. Capture escapes
        // registered names starting with "win32:" before they reach us.
        let compatible = response
            .omitted_formats
            .iter()
            .all(|name| match name.as_str() {
                "win32:1" | "win32:7" | "win32:16" => has("CF_UNICODETEXT"),
                "win32:2" | "win32:9" => image,
                _ => false,
            });
        crate::contracts::normalize_windows_exe_path(response.owner.process.as_deref()?).ok()?;
        if item.ticket.observed_sequence != item.ticket.sequence
            || response.owner.hwnd.is_none()
            || response.owner.pid.is_none()
            || item.snapshot.internal_origin.is_some()
            || response.cloud_marker_anomaly
            || !compatible
            // Image retries can mask a damaged preferred representation.
            || (image && response.attempts != 1)
            || response.sequence_before == 0
            || response.sequence_before != response.sequence_locked
            || item.ticket.sequence != response.sequence_after
            || response.sequence_after != response.sequence_locked
        {
            return None;
        }
        Some(Self {
            clip_id: 0,
            notification: item.ticket.notification,
            owner: response.owner.clone(),
            sequence: item.ticket.sequence,
            observed: item.ticket.observed_at_ms,
        })
    }

    pub(super) fn committed(mut self, clip_id: i64) -> Self {
        self.clip_id = clip_id;
        self
    }

    pub(super) fn repeated(
        &self,
        previous: &Self,
        store: &Store,
        snapshot: &crate::store::Snapshot,
    ) -> bool {
        if previous.notification.checked_add(1) != Some(self.notification)
            || self.sequence == previous.sequence
            || self.owner != previous.owner
            || !matches!(
                self.observed.checked_sub(previous.observed),
                Some(180..=1500)
            )
        {
            return false;
        }
        let Ok(Some(old)) = store.get(previous.clip_id) else {
            return false;
        };
        let omitted = &old.snapshot.omitted_formats;
        let previous = &old.snapshot.payloads;
        omitted.len() == snapshot.omitted_formats.len()
            && omitted
                .iter()
                .all(|name| snapshot.omitted_formats.contains(name))
            && previous.len() == snapshot.payloads.len()
            && previous.iter().all(|p| snapshot.payloads.contains(p))
    }
}

#[cfg(all(test, feature = "test-fixtures"))]
#[path = "daily_tests.rs"]
mod tests;
