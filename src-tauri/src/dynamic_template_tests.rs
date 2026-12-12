//! Fake only the system owner, sequence and worker response.
use super::*;
use crate::clipboard::capture::CaptureResponse;
use crate::store::Payload;
use std::cell::Cell;

fn fixture() -> (Mutex<CaptureState>, WorkerMessage, Owner) {
    let mut s = CaptureState::new("template-test");
    s.settings_known = true;
    s.storage_ready = true;
    let req = WorkerMessage {
        version: 1,
        capture_id: "snapshot".into(),
        policy_epoch: s.epoch,
    };
    let owner = Owner {
        pid: Some(123),
        hwnd: Some("77".into()),
        process: Some(r"C:\Apps\Editor.exe".into()),
    };
    (Mutex::new(s), req, owner)
}

fn snapshot(request: &WorkerMessage, owner: &Owner) -> ValidatedSnapshot {
    let mut response = CaptureResponse::empty(request);
    response.result = CaptureResult::Captured;
    response.reason = None;
    response.owner = owner.clone();
    response.sequence_before = 7;
    response.sequence_locked = 7;
    response.sequence_after = 7;
    let data = "一次 📌"
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    ValidatedSnapshot {
        response,
        internal_origin: None,
        contains_grant: false,
        payloads: vec![Payload {
            format_name: "CF_UNICODETEXT".into(),
            data,
        }],
    }
}

#[test]
fn a_worker_failure_uses_its_reason_instead_of_the_redacted_owner() {
    use crate::clipboard::capture::CaptureReason;
    let (state, req, owner) = fixture();
    for (reason, code) in [
        (CaptureReason::Busy, ErrorCode::Busy),
        (CaptureReason::SequenceChanged, ErrorCode::ClipboardChanged),
        (CaptureReason::ZeroSequence, ErrorCode::ClipboardChanged),
        (CaptureReason::Deadline, ErrorCode::Timeout),
        (CaptureReason::Excluded, ErrorCode::PermissionUnknown),
        (CaptureReason::HistoryDenied, ErrorCode::PermissionUnknown),
    ] {
        let err = read_authorized(
            &state,
            &req,
            7,
            &owner,
            || 7,
            || {
                let mut snap = snapshot(&req, &owner);
                snap.payloads.clear();
                snap.response.owner = Owner::default();
                snap.response.result = if matches!(
                    reason,
                    CaptureReason::Excluded | CaptureReason::HistoryDenied
                ) {
                    CaptureResult::Ignored
                } else {
                    CaptureResult::Failed
                };
                snap.response.reason = Some(reason);
                Ok(snap)
            },
        )
        .unwrap_err();
        assert_eq!(err.code, code, "{reason:?}");
    }
}

#[test]
fn unknown_excluded_or_stale_requests_never_reach_the_reader() {
    for condition in [
        "pid",
        "hwnd",
        "missing",
        "invalid",
        "excluded",
        "stale",
        "unknown_policy",
        "saving",
        "sequence",
        "zero",
    ] {
        let (state, req, mut owner) = fixture();
        let mut baseline = 7;
        {
            let mut s = state.lock().unwrap();
            match condition {
                "pid" => owner.pid = None,
                "hwnd" => owner.hwnd = Some("0".into()),
                "missing" => owner.process = None,
                "invalid" => owner.process = Some("Editor.exe".into()),
                "excluded" => s.exclusions.push(r"c:\apps\EDITOR.EXE".into()),
                "stale" => s.epoch += 1,
                "unknown_policy" => s.settings_known = false,
                "saving" => s.settings_saving = true,
                "sequence" => baseline = 8,
                "zero" => baseline = 0,
                _ => unreachable!(),
            }
        }
        assert!(read_authorized(
            &state,
            &req,
            baseline,
            &owner,
            || 7,
            || panic!("unauthorized read: {condition}")
        )
        .is_err());
    }
}

#[test]
fn a_changed_private_or_uncorrelated_result_never_reaches_the_preview() {
    for condition in [
        "ok",
        "pid",
        "marker",
        "internal",
        "grant",
        "sequence",
        "policy",
        "exclusion",
        "correlation",
        "invalid_text",
    ] {
        let (state, req, owner) = fixture();
        let sequence = Cell::new(7);
        let got = read_authorized(
            &state,
            &req,
            7,
            &owner,
            || sequence.get(),
            || {
                let mut snap = snapshot(&req, &owner);
                match condition {
                    "ok" => (),
                    "pid" => snap.response.owner.pid = Some(456),
                    "marker" => snap.response.cloud_marker_anomaly = true,
                    "internal" => snap.internal_origin = Some(vec![0; 28]),
                    "grant" => snap.contains_grant = true,
                    "sequence" => sequence.set(8),
                    "policy" => state.lock().unwrap().epoch += 1,
                    "exclusion" => state
                        .lock()
                        .unwrap()
                        .exclusions
                        .push(owner.process.clone().unwrap()),
                    "correlation" => snap.response.capture_id = "different".into(),
                    "invalid_text" => snap.payloads[0].data = vec![0, 0xd8, 0, 0],
                    _ => unreachable!(),
                }
                Ok(snap)
            },
        );
        if condition == "ok" {
            assert_eq!(got.unwrap(), "一次 📌");
        } else {
            assert!(got.is_err(), "unexpected disclosure: {condition}");
        }
    }
}
