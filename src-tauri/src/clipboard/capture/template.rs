//! A single host-authorized rendering. A changed clipboard always requires
//! fresh host admission, so this path never enters ordinary capture retries.
use super::*;
use crate::clipboard::protocol::TemplateRequest;

/// Both processes use the same Windows counter, independent of worker lifetime.
pub(in crate::clipboard) fn shared_now_ms() -> Option<u64> {
    use crate::measurement::{Clock, Qpc};
    let frequency = Qpc.frequency().ok()?;
    // Reserve one millisecond for inter-thread tick ambiguity at the sender.
    if frequency < 1_000 {
        return None;
    }
    let ms = u128::from(Qpc.now().ok()?) * 1_000 / u128::from(frequency);
    u64::try_from(ms).ok()
}

pub(in crate::clipboard) fn capture_template(
    request: &TemplateRequest,
    api: &mut impl ClipboardApi,
    shared_ms: impl Fn() -> Option<u64>,
) -> CaptureResponse {
    let expired = || shared_ms().is_none_or(|now| now >= request.deadline_ms);
    let mut response = CaptureResponse::empty(&request.request);
    response.attempts = 1;
    if expired() {
        response.reason = Some(CaptureReason::Deadline);
        return response;
    }
    response.sequence_before = api.sequence();
    let outcome = if response.sequence_before == 0 {
        Err(CaptureReason::ZeroSequence)
    } else if response.sequence_before != request.expected_sequence {
        Err(CaptureReason::SequenceChanged)
    } else if expired() {
        Err(CaptureReason::Deadline)
    } else if !api.open() {
        Err(CaptureReason::Busy)
    } else {
        response.sequence_locked = api.sequence();
        let outcome = if response.sequence_locked != request.expected_sequence {
            Err(CaptureReason::SequenceChanged)
        } else {
            read_text(request, api, &expired)
        };
        response.sequence_after = api.sequence();
        if api.close().is_err() {
            Err(CaptureReason::CloseFailed)
        } else if response.sequence_after != request.expected_sequence {
            Err(CaptureReason::SequenceChanged)
        } else {
            outcome
        }
    };
    let outcome = outcome.and_then(|data| {
        if expired() {
            return Err(CaptureReason::Deadline);
        }
        let payload = Payload {
            format_name: "CF_UNICODETEXT".into(),
            data,
        };
        validate_payloads(std::slice::from_ref(&payload))?;
        if crate::sharing::contains_token(&payload.data) {
            return Err(CaptureReason::Excluded);
        }
        if expired() {
            return Err(CaptureReason::Deadline);
        }
        Ok(payload)
    });
    match outcome {
        Ok(payload) => {
            use base64::{engine::general_purpose::STANDARD, Engine};
            response.owner = request.expected_owner.clone();
            response.formats.push(WireFormat {
                name: payload.format_name,
                data: STANDARD.encode(payload.data),
            });
            response.result = CaptureResult::Captured;
            response.reason = None;
        }
        Err(reason) => {
            if matches!(
                reason,
                CaptureReason::Excluded
                    | CaptureReason::NoSupportedFormat
                    | CaptureReason::HistoryDenied
                    | CaptureReason::InvalidHistoryMarker
            ) {
                response.result = CaptureResult::Ignored;
            }
            response.reason = Some(reason);
        }
    }
    response
}

fn read_text(
    request: &TemplateRequest,
    api: &mut impl ClipboardApi,
    expired: impl Fn() -> bool,
) -> Result<Vec<u8>, CaptureReason> {
    use CaptureReason::*;
    if !request.expected_owner.known() || api.owner() != request.expected_owner {
        return Err(Excluded);
    }
    let formats = api.formats()?;
    let mut ids = std::collections::BTreeSet::new();
    let mut names = std::collections::BTreeSet::new();
    if formats.len() > MAX_FORMATS
        || formats.iter().any(|(id, name)| {
            !(1..=0xffff).contains(id)
                || !ids.insert(id)
                || !names.insert(name)
                || name.is_empty()
                || name.chars().count() > 256
                || name.contains('\0')
                || (*id == 13) != (name == "CF_UNICODETEXT")
                || (matches!(name.as_str(), HISTORY | CLOUD) && *id < 0xc000)
        })
    {
        return Err(ReadFailed);
    }
    let find = |name: &str| formats.iter().find(|(_, n)| n == name).map(|(id, _)| *id);
    if [EXCLUDE, IGNORE, INTERNAL]
        .iter()
        .any(|name| find(name).is_some())
    {
        return Err(Excluded);
    }
    if find("CF_UNICODETEXT").is_none() {
        return Err(NoSupportedFormat);
    }
    // Policy markers can themselves invoke delayed rendering. Recheck the
    // admitted source after those calls, immediately before requesting text.
    for marker in [HISTORY, CLOUD] {
        let Some(id) = find(marker) else { continue };
        if api.owner() != request.expected_owner {
            return Err(Excluded);
        }
        if api.sequence() != request.expected_sequence {
            return Err(SequenceChanged);
        }
        if expired() {
            return Err(Deadline);
        }
        let bytes = api.read(id, 4).map_err(|_| ReadFailed)?;
        match (marker, bytes.as_slice()) {
            (_, [1, 0, 0, 0]) | (CLOUD, [0, 0, 0, 0]) => {}
            (HISTORY, [0, 0, 0, 0]) => return Err(HistoryDenied),
            (HISTORY, _) => return Err(InvalidHistoryMarker),
            _ => return Err(ReadFailed),
        }
        if api.formats()? != formats {
            return Err(Excluded);
        }
    }
    if api.owner() != request.expected_owner {
        return Err(Excluded);
    }
    if api.sequence() != request.expected_sequence {
        return Err(SequenceChanged);
    }
    if expired() {
        return Err(Deadline);
    }
    let bytes = api.read(13, MAX_TEXT_FORMAT_BYTES)?;
    if api.formats()? != formats || api.owner() != request.expected_owner {
        return Err(Excluded);
    }
    Ok(bytes)
}
