//! Template reads are distinct from ordinary three-field capture requests.
//! Only the source admitted by the host crosses the pipe, never its exclusion list.
use super::*;
use crate::clipboard::capture::{CaptureResult, Owner};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
enum Kind {
    #[serde(rename = "template_text")]
    TemplateText,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TemplateRequest {
    kind: Kind,
    pub request: WorkerMessage,
    pub expected_sequence: u32,
    pub expected_owner: Owner,
    /// Absolute system QPC time. Never restart this budget on receipt.
    pub deadline_ms: u64,
}

fn invalid() -> ContractError {
    ContractError::protocol_error("invalid template request")
}

impl TemplateRequest {
    pub fn new(
        request: &WorkerMessage,
        sequence: u32,
        owner: &Owner,
        deadline_ms: u64,
    ) -> ContractResult<Self> {
        if sequence == 0 || !owner.known() || deadline_ms == 0 {
            return Err(invalid());
        }
        encode_request_message(request)?;
        Ok(Self {
            kind: Kind::TemplateText,
            request: request.clone(),
            expected_sequence: sequence,
            expected_owner: owner.clone(),
            deadline_ms,
        })
    }

    pub fn encode(&self) -> ContractResult<Vec<u8>> {
        let bytes = serde_json::to_vec(self).map_err(|_| invalid())?;
        encode_request_frame(&bytes)
    }

    pub fn parse(body: &str) -> ContractResult<Self> {
        if body.len() > WORKER_REQUEST_MAX_BYTES {
            return Err(invalid());
        }
        // serde accepts positional structs and externally tagged unit variants.
        // Require objects and a string tag, then reject duplicate fields on the raw input.
        let value: serde_json::Value = serde_json::from_str(body).map_err(|_| invalid())?;
        if !value["kind"].is_string()
            || !value["request"].is_object()
            || !value["expected_owner"].is_object()
        {
            return Err(invalid());
        }
        let parsed: Self = serde_json::from_str(body).map_err(|_| invalid())?;
        Self::new(
            &parsed.request,
            parsed.expected_sequence,
            &parsed.expected_owner,
            parsed.deadline_ms,
        )
    }

    pub fn check_reply(&self, snapshot: &ValidatedSnapshot) -> ContractResult<()> {
        let r = &snapshot.response;
        check_correlation(&self.request, &snapshot.message())?;
        if r.attempts != 1
            || r.cloud_marker_anomaly
            || !r.omitted_formats.is_empty()
            || snapshot.internal_origin.is_some()
            || snapshot.contains_grant
            || (r.result != CaptureResult::Failed && r.sequence_locked != self.expected_sequence)
            || (r.result != CaptureResult::Captured && r.owner != Owner::default())
            || (r.result == CaptureResult::Captured
                && (r.owner != self.expected_owner
                    || snapshot.payloads.len() != 1
                    || snapshot.payloads[0].format_name != "CF_UNICODETEXT"))
        {
            return Err(ContractError::protocol_error("invalid template response"));
        }
        Ok(())
    }
}
