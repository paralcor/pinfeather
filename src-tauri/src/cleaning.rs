//! Apply a bounded, deterministic set of rules to an immutable history body.
//! Keep the preview key only. No caller-supplied text can reach the copy queue.
use super::*;
use crate::clean_text::{self, Rule};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Preview,
    Copy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub op: Action,
    pub clip_id: String,
    pub rules: Vec<Rule>,
}

pub(super) struct Preview {
    id: i64,
    rules: Vec<Rule>,
    expires: Instant,
}

impl HostRuntime {
    pub(crate) fn clean(&self, request: Request) -> ContractResult<String> {
        let busy = || ContractError::new(ErrorCode::Busy, "history is busy");
        let mut preview = self.clean_preview.try_lock().map_err(|_| busy())?;
        let previous = preview.take();
        if self.shared.closing.closing() {
            return Err(busy());
        }
        parse_positive_id_str(&request.clip_id)?;
        let id = positive_id_as_i64(&request.clip_id);
        let expires = if request.op == Action::Copy {
            Some(
                previous
                    .filter(|p| {
                        p.id == id && p.rules == request.rules && Instant::now() < p.expires
                    })
                    .ok_or_else(|| {
                        ContractError::new(
                            ErrorCode::TargetChanged,
                            "preview the selected history again",
                        )
                    })?
                    .expires,
            )
        } else {
            None
        };
        let (tx, rx) = mpsc::sync_channel(1);
        self.queries
            .try_send(Query::CleanBody(id, tx))
            .map_err(|_| busy())?;
        self.shared.wake.notify_all();
        let body = rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| ContractError::new(ErrorCode::Timeout, "history read timed out"))??;
        let text = clean_text::transform(&body, &request.rules)?;
        if self.shared.closing.closing() {
            return Err(busy());
        }
        if let Some(deadline) = expires {
            self.copy_before(&text, Some(deadline), None)?;
        } else {
            *preview = Some(Preview {
                id,
                rules: request.rules,
                expires: Instant::now() + Duration::from_secs(120),
            });
        }
        Ok(text)
    }
}
