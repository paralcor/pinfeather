use super::*;
use crate::clipboard::{capture::*, protocol::WorkerMessage};
use std::collections::VecDeque;

fn owner() -> Owner {
    Owner {
        hwnd: Some("11".into()),
        pid: Some(22),
        process: Some(r"C:\Tools\copy.exe".into()),
    }
}

fn request() -> WorkerMessage {
    WorkerMessage {
        version: 1,
        capture_id: "preview-1".into(),
        policy_epoch: 7,
    }
}

#[derive(Default)]
struct FakeClock(std::rc::Rc<std::cell::Cell<u64>>);
impl WorkerClock for FakeClock {
    fn shared_ms(&self) -> Option<u64> {
        Some(self.now_ms())
    }
}
impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.0.get()
    }
    fn sleep_ms(&mut self, ms: u64) {
        self.0.set(self.now_ms() + ms);
    }
}

struct Fake {
    seq: VecDeque<u32>,
    owners: VecDeque<Owner>,
    formats: Vec<(u32, String)>,
    reads: Vec<(u32, usize)>,
    marker: Vec<u8>,
    text: Vec<u8>,
    opens: usize,
    closes: usize,
    busy_once: bool,
    fail_close: bool,
    marker_clock: Option<FakeClock>,
    private_after_marker: bool,
    private_after_text: bool,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            seq: VecDeque::new(),
            owners: VecDeque::new(),
            formats: vec![(13, "CF_UNICODETEXT".into())],
            reads: vec![],
            text: vec![65, 0, 0, 0],
            marker: vec![1, 0, 0, 0],
            opens: 0,
            closes: 0,
            busy_once: false,
            fail_close: false,
            marker_clock: None,
            private_after_marker: false,
            private_after_text: false,
        }
    }
}

impl ClipboardApi for Fake {
    fn sequence(&mut self) -> u32 {
        self.seq.pop_front().unwrap_or(9)
    }
    fn open(&mut self) -> bool {
        self.opens += 1;
        !std::mem::take(&mut self.busy_once)
    }
    fn close(&mut self) -> Result<(), CaptureReason> {
        self.closes += 1;
        if self.fail_close {
            Err(CaptureReason::CloseFailed)
        } else {
            Ok(())
        }
    }
    fn owner(&mut self) -> Owner {
        self.owners.pop_front().unwrap_or_else(owner)
    }
    fn formats(&mut self) -> Result<Vec<(u32, String)>, CaptureReason> {
        Ok(self.formats.clone())
    }
    fn read(&mut self, id: u32, limit: usize) -> Result<Vec<u8>, CaptureReason> {
        self.reads.push((id, limit));
        match id {
            13 => {
                if self.private_after_text {
                    self.formats.push((0xc010, EXCLUDE.into()));
                }
                Ok(self.text.clone())
            }
            0xc000 => {
                if let Some(clock) = &mut self.marker_clock {
                    clock.sleep_ms(1);
                }
                if self.private_after_marker {
                    self.formats.push((0xc010, INTERNAL.into()));
                }
                Ok(self.marker.clone())
            }
            _ => Err(CaptureReason::ReadFailed),
        }
    }
}

#[test]
fn template_deadline_expires_in_transit_or_during_marker_rendering() {
    use crate::clipboard::protocol::*;
    for in_transit in [false, true] {
        let template = TemplateRequest::new(&request(), 9, &owner(), 750).unwrap();
        let frame = template.encode().unwrap();
        let mut clock = FakeClock::default();
        clock.sleep_ms(if in_transit { 750 } else { 749 });
        let mut api = Fake {
            marker_clock: Some(FakeClock(clock.0.clone())),
            formats: vec![(13, "CF_UNICODETEXT".into()), (0xc000, HISTORY.into())],
            ..Fake::default()
        };
        let response =
            dispatch(split_request_frame(&frame).unwrap(), &mut api, &mut clock).unwrap();
        assert!(
            !api.reads.iter().any(|&(id, _)| id == 13),
            "{:?}",
            api.reads
        );
        assert_eq!(api.opens, usize::from(!in_transit));
        assert_eq!(api.opens, api.closes);
        assert_eq!(api.reads.len(), usize::from(!in_transit));
        assert_eq!(response.reason, Some(CaptureReason::Deadline));
        assert!(response.formats.is_empty());
        let encoded = encode_snapshot(&response).unwrap();
        let snapshot =
            decode_snapshot(split_response_frame(&encoded).unwrap(), &request()).unwrap();
        template.check_reply(&snapshot).unwrap();
    }
}

fn preview(api: &mut Fake) -> CaptureResponse {
    use crate::clipboard::protocol::*;
    let template = TemplateRequest::new(&request(), 9, &owner(), 750).unwrap();
    let frame = template.encode().unwrap();
    let response = dispatch(
        split_request_frame(&frame).unwrap(),
        api,
        &mut FakeClock::default(),
    )
    .unwrap();
    let frame = encode_snapshot(&response).unwrap();
    let snapshot = decode_snapshot(split_response_frame(&frame).unwrap(), &request()).unwrap();
    template.check_reply(&snapshot).unwrap();
    response
}

fn assert_no_body(mut api: Fake) {
    let response = preview(&mut api);
    assert!(
        api.reads
            .iter()
            .all(|&(id, limit)| id == 0xc000 && limit == 4),
        "{:?}",
        api.reads
    );
    assert_ne!(response.result, CaptureResult::Captured);
    assert!(response.formats.is_empty());
    assert_eq!(response.attempts, 1);
    assert!(api.opens <= 1);
    assert_eq!(
        api.closes,
        api.opens - usize::from(response.reason == Some(CaptureReason::Busy))
    );
}

#[test]
fn template_rejects_partial_or_changed_source_before_body() {
    for changed in [
        Owner::default(),
        Owner {
            pid: None,
            ..owner()
        },
        Owner {
            hwnd: None,
            ..owner()
        },
        Owner {
            process: None,
            ..owner()
        },
        Owner {
            pid: Some(23),
            ..owner()
        },
        Owner {
            hwnd: Some("12".into()),
            ..owner()
        },
        Owner {
            process: Some(r"C:\Tools\private.exe".into()),
            ..owner()
        },
    ] {
        assert_no_body(Fake {
            owners: [changed.clone()].into(),
            ..Fake::default()
        });
        assert_no_body(Fake {
            owners: [owner(), changed].into(),
            ..Fake::default()
        });
    }
}

#[test]
fn template_never_retries_busy_or_changed_sequence() {
    for seq in [vec![0], vec![10], vec![9, 0], vec![9, 10], vec![9, 9, 10]] {
        assert_no_body(Fake {
            seq: seq.into(),
            ..Fake::default()
        });
    }
    assert_no_body(Fake {
        busy_once: true,
        ..Fake::default()
    });
}

#[test]
fn template_rejects_private_markers_before_body() {
    for name in [EXCLUDE, IGNORE, INTERNAL] {
        let mut api = Fake::default();
        api.formats.push((0xc000, name.into()));
        let result = preview(&mut api);
        assert!(api.reads.is_empty(), "{name}");
        assert_ne!(result.result, CaptureResult::Captured);
        assert_eq!(api.closes, 1);
    }
    for name in [HISTORY, CLOUD] {
        for marker in [vec![], vec![1], vec![2, 0, 0, 0], vec![1, 0, 0, 0, 0]] {
            let mut api = Fake {
                marker,
                ..Fake::default()
            };
            api.formats.push((0xc000, name.into()));
            assert_no_body(api);
        }
    }
    let mut api = Fake {
        marker: vec![0; 4],
        ..Fake::default()
    };
    api.formats.push((0xc000, HISTORY.into()));
    assert_no_body(api);
}

#[test]
fn local_template_read_accepts_no_cloud_but_honors_local_history_denial() {
    for (marker, allowed) in [(CLOUD, true), (HISTORY, false)] {
        let mut api = Fake {
            marker: vec![0; 4],
            ..Fake::default()
        };
        api.formats.push((0xc000, marker.into()));
        let response = preview(&mut api);
        assert_eq!(response.result == CaptureResult::Captured, allowed);
        assert_eq!(api.reads.iter().any(|(id, _)| *id == 13), allowed);
        assert_eq!(api.closes, 1);
    }
}

#[test]
fn template_reads_only_authorized_unicode_even_if_alternates_exist() {
    let mut api = Fake::default();
    for (id, name) in [
        (0xc000, HISTORY),
        (0xc001, "PNG"),
        (0xc002, "HTML Format"),
        (8, "CF_DIB"),
        (17, "CF_DIBV5"),
    ] {
        api.formats.push((id, name.into()));
    }
    let response = preview(&mut api);
    assert_eq!(
        api.reads,
        [(0xc000, 4), (13, crate::contracts::MAX_TEXT_FORMAT_BYTES)]
    );
    assert_eq!(response.result, CaptureResult::Captured);
    assert_eq!(response.owner, owner());
    assert_eq!(api.closes, 1);
}

#[test]
fn template_rechecks_policy_after_delayed_marker() {
    let mut api = Fake {
        private_after_marker: true,
        ..Fake::default()
    };
    api.formats.push((0xc000, HISTORY.into()));
    assert_no_body(api);
}

#[test]
fn template_rejects_malformed_or_excessive_format_catalogs() {
    for (id, name) in [
        (13, "CF_UNICODETEXT"),
        (0, "format"),
        (0x10000, "format"),
        (0xc001, "CF_UNICODETEXT"),
        (17, HISTORY),
        (8, CLOUD),
        (0xc001, ""),
        (0xc001, "embedded\0null"),
        (0xc001, &"x".repeat(257)),
    ] {
        let mut api = Fake::default();
        api.formats.push((id, name.into()));
        assert_no_body(api);
    }
    let mut api = Fake::default();
    api.formats
        .extend((0..MAX_FORMATS as u32).map(|i| (0xc000 + i, format!("custom{i}"))));
    assert_no_body(api);
    assert_no_body(Fake {
        formats: vec![(0xc001, "HTML Format".into()), (8, "CF_DIB".into())],
        ..Fake::default()
    });
}

#[test]
fn template_drops_unstable_oversized_invalid_or_sensitive_renderings() {
    let token = "0123456789ab4def8123456789abcdef.0123456789ab4defa123456789abcdef\0";
    for mut api in [
        Fake {
            seq: [9, 9, 9, 10].into(),
            ..Fake::default()
        },
        Fake {
            owners: [owner(), owner(), Owner::default()].into(),
            ..Fake::default()
        },
        Fake {
            text: vec![0; crate::contracts::MAX_TEXT_FORMAT_BYTES + 2],
            ..Fake::default()
        },
        Fake {
            text: vec![65, 0],
            ..Fake::default()
        },
        Fake {
            text: token.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            ..Fake::default()
        },
        Fake {
            private_after_text: true,
            ..Fake::default()
        },
        Fake {
            fail_close: true,
            ..Fake::default()
        },
    ] {
        let response = preview(&mut api);
        assert_ne!(response.result, CaptureResult::Captured);
        assert!(response.formats.is_empty());
        assert_eq!(api.reads, [(13, crate::contracts::MAX_TEXT_FORMAT_BYTES)]);
        assert_eq!(api.closes, 1);
        if api.fail_close {
            assert_eq!(response.reason, Some(CaptureReason::CloseFailed));
        }
    }
}

#[test]
fn template_rejects_unknown_duplicate_missing_or_overlong_input_before_open() {
    use crate::clipboard::protocol::*;
    use serde_json::json;
    let valid = TemplateRequest::new(&request(), 9, &owner(), 750).unwrap();
    let encoded = valid.encode().unwrap();
    let body = std::str::from_utf8(split_request_frame(&encoded).unwrap()).unwrap();
    assert!(parse_worker_message_json(body).is_err());
    let json: serde_json::Value = serde_json::from_str(body).unwrap();
    let mut bad = vec![
        body.replacen('{', r#"{"kind":"template_text","#, 1),
        body.replacen('{', r#"{"deadline_ms":750,"#, 1),
        body.replace(r#""pid":22"#, r#""pid":11,"pid":22"#),
        body.replace(r#""version":1"#, r#""version":2,"version":1"#),
        format!(
            "{body:width$}",
            width = crate::contracts::WORKER_REQUEST_MAX_BYTES + 1
        ),
    ];
    for key in [
        "kind",
        "expected_owner",
        "expected_sequence",
        "request",
        "deadline_ms",
    ] {
        let mut value = json.clone();
        value.as_object_mut().unwrap().remove(key);
        bad.push(value.to_string());
    }
    for (path, changed) in [
        ("/kind", json!("capture")),
        ("/deadline_ms", json!(0)),
        ("/deadline_ms", json!(-1)),
        ("/deadline_ms", json!(750.0)),
        ("/deadline_ms", json!(751)),
        ("/deadline_ms", json!(u64::MAX)),
        ("/kind", json!({"template_text":null})),
        ("/expected_sequence", json!(0)),
        ("/expected_sequence", json!(1.0)),
        ("/expected_owner", json!(["11", 22, "C:\\Tools\\copy.exe"])),
        ("/expected_owner/pid", json!(null)),
        ("/expected_owner/pid", json!(0)),
        ("/expected_owner/hwnd", json!("011")),
        ("/expected_owner/hwnd", json!(null)),
        ("/expected_owner/process", json!("copy.exe")),
        ("/expected_owner/process", json!(null)),
        ("/request", json!([1, "preview-1", 7])),
        ("/request/version", json!(2)),
        ("/request/policy_epoch", json!(-1)),
        ("/request/capture_id", json!("x".repeat(65))),
    ] {
        let mut value = json.clone();
        *value.pointer_mut(path).unwrap() = changed;
        bad.push(value.to_string());
    }
    for path in ["", "/request", "/expected_owner"] {
        let mut value = json.clone();
        value.pointer_mut(path).unwrap()["other"] = json!(true);
        bad.push(value.to_string());
    }
    for input in bad {
        let mut api = Fake::default();
        assert!(dispatch(input.as_bytes(), &mut api, &mut FakeClock::default()).is_err());
        assert_eq!(api.opens, 0);
        assert!(api.reads.is_empty());
    }
}

#[test]
fn template_rejects_foreign_response_or_extra_payload() {
    use crate::clipboard::protocol::*;
    let template = TemplateRequest::new(&request(), 9, &owner(), 750).unwrap();
    let response = preview(&mut Fake::default());
    let frame = encode_snapshot(&response).unwrap();
    let decode = || decode_snapshot(split_response_frame(&frame).unwrap(), &request()).unwrap();
    for change in 0..8 {
        let mut snapshot = decode();
        match change {
            0 => snapshot.response.owner.pid = Some(50),
            1 => snapshot.response.sequence_locked = 100,
            2 => snapshot.response.policy_epoch += 1,
            3 => snapshot.response.capture_id = "foreign".into(),
            4 => snapshot.payloads[0].format_name = "HTML Format".into(),
            5 => snapshot.payloads.push(snapshot.payloads[0].clone()),
            6 => snapshot.contains_grant = true,
            _ => snapshot.internal_origin = Some(vec![0; 28]),
        }
        assert!(template.check_reply(&snapshot).is_err());
    }
}

#[test]
fn ordinary_worker_requests_still_use_the_original_retry_policy() {
    use crate::clipboard::protocol::*;
    let frame = encode_request_message(&request()).unwrap();
    let mut api = Fake {
        busy_once: true,
        ..Fake::default()
    };
    let result = dispatch(
        split_request_frame(&frame).unwrap(),
        &mut api,
        &mut FakeClock::default(),
    )
    .unwrap();
    assert_eq!(result.result, CaptureResult::Captured);
    assert_eq!(result.attempts, 2);
}
