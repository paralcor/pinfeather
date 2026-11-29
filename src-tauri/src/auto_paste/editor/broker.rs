use super::transport::{control_body, valid_id, VERSION};
use serde::{Deserialize, Serialize};
use std::time::Instant;

#[cfg(windows)]
pub(crate) mod windows;

const EXTENSION_SCHEME: &str = "chrome-extension://";

fn valid_extension_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| (b'a'..=b'p').contains(&byte))
}

pub(crate) fn browser_launch(args: &[String]) -> Option<(&str, usize)> {
    let [origin, window_arg] = args else { return None };
    let origin = origin.strip_suffix('/').unwrap_or(origin);
    if !valid_extension_id(origin.strip_prefix(EXTENSION_SCHEME)?) {
        return None;
    }
    let handle = window_arg.strip_prefix("--parent-window=")?;
    if handle.len() > 20 || !handle.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((origin, handle.parse().ok()?))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowIdentity {
    pub hwnd: usize,
    pub pid: u32,
    pub thread_id: u32,
    pub process_created: u64,
}

pub(crate) struct EditorPairing {
    extension_origin: String,
    site_origin: String,
}

impl EditorPairing {
    pub(crate) fn new(extension_id: &str, site_origin: &str) -> Option<Self> {
        let port_text = site_origin.strip_prefix("http://127.0.0.1:")?;
        let port: u16 = port_text.parse().ok()?;
        if !valid_extension_id(extension_id) || port == 0 || port == 80 || port.to_string() != port_text {
            return None;
        }
        Some(Self {
            extension_origin: format!("{EXTENSION_SCHEME}{extension_id}"),
            site_origin: site_origin.into(),
        })
    }

    pub(crate) fn expect(
        &self, window: WindowIdentity, session: String, deadline: Instant,
    ) -> Option<CaptureExpectation> {
        if !valid_id(&session) || window.hwnd == 0 || window.pid == 0
            || window.thread_id == 0 || window.process_created == 0
        {
            return None;
        }
        Some(CaptureExpectation {
            extension_origin: self.extension_origin.clone(), site_origin: self.site_origin.clone(),
            window, session, deadline,
        })
    }
}

pub(crate) struct CaptureExpectation {
    extension_origin: String,
    site_origin: String,
    window: WindowIdentity,
    session: String,
    deadline: Instant,
}

impl CaptureExpectation {
    // The window and session come from the app's pending hotkey capture.
    // The extension and site come from the locally approved pairing.
    #[cfg(test)]
    pub(crate) fn new(
        extension_id: &str,
        site_origin: &str,
        window: WindowIdentity,
        session: String,
        deadline: Instant,
    ) -> Option<Self> {
        EditorPairing::new(extension_id, site_origin)?.expect(window, session, deadline)
    }

    fn matches_launch(&self, args: &[String]) -> bool {
        browser_launch(args).is_some_and(|(origin, hwnd)| {
            origin == self.extension_origin && (hwnd == 0 || hwnd == self.window.hwnd)
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    version: u8,
    kind: String,
    binding: String,
    origin: String,
    tab_id: i32,
    window_id: i32,
    document_id: String,
}

#[derive(Serialize)]
struct Bind<'a> {
    version: u8,
    kind: &'static str,
    binding: &'a str,
    origin: &'a str,
    tab_id: i32,
    window_id: i32,
    document_id: &'a str,
    session: &'a str,
    lease_ms: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureResult {
    version: u8,
    kind: String,
    binding: String,
    session: String,
    result: String,
}

pub(crate) trait ForegroundWitness {
    fn confirms_foreground(&self) -> bool;
}

pub(crate) struct AwaitHello<W> {
    expected: CaptureExpectation,
    witness: W,
}

impl<W: ForegroundWitness> AwaitHello<W> {
    pub(crate) fn bind(self, frame: &[u8]) -> Option<(Vec<u8>, AwaitEditor<W>)> {
        let hello: Hello = serde_json::from_slice(control_body(frame)?).ok()?;
        let Self { expected, witness } = self;
        let document_is_valid = hello.document_id.len() == 32
            && hello.document_id.bytes().all(|byte| byte.is_ascii_hexdigit());
        if hello.version != VERSION || hello.kind != "hello" || hello.origin != expected.site_origin
            || !valid_id(&hello.binding) || hello.tab_id < 0 || hello.window_id < 0 || !document_is_valid
            || Instant::now() >= expected.deadline || !witness.confirms_foreground()
        {
            return None;
        }
        let remaining_ms = expected.deadline.checked_duration_since(Instant::now())?.as_millis();
        if remaining_ms == 0 {
            return None;
        }
        let bind = Bind {
            version: VERSION,
            kind: "bind",
            binding: &hello.binding,
            origin: &hello.origin,
            tab_id: hello.tab_id,
            window_id: hello.window_id,
            document_id: &hello.document_id,
            session: &expected.session,
            lease_ms: remaining_ms.min(i32::MAX as u128) as u32,
        };
        let mut bytes = vec![0; 4];
        serde_json::to_writer(&mut bytes, &bind).ok()?;
        let length = (bytes.len() - 4) as u32;
        bytes[..4].copy_from_slice(&length.to_le_bytes());
        if Instant::now() >= expected.deadline {
            return None;
        }
        Some((bytes, AwaitEditor { expected, binding: hello.binding, witness }))
    }
}

pub(crate) struct AwaitEditor<W> {
    expected: CaptureExpectation,
    binding: String,
    witness: W,
}

impl<W: ForegroundWitness> AwaitEditor<W> {
    pub(crate) fn confirm(self, frame: &[u8]) -> Option<BoundEditor<W>> {
        let reply: CaptureResult = serde_json::from_slice(control_body(frame)?).ok()?;
        if reply.version != VERSION || reply.kind != "capture_result" || reply.result != "ready"
            || reply.binding != self.binding || reply.session != self.expected.session
        {
            return None;
        }
        let bound = BoundEditor { expected: self.expected, binding: self.binding, witness: self.witness };
        bound.in_foreground().then_some(bound)
    }
}

pub(crate) struct BoundEditor<W> {
    expected: CaptureExpectation,
    binding: String,
    witness: W,
}

impl<W: ForegroundWitness> BoundEditor<W> {
    pub(crate) fn identifiers(&self) -> (&str, &str) {
        (&self.binding, &self.expected.session)
    }

    // This is a point-in-time check. The app must track revocation between checks.
    pub(crate) fn in_foreground(&self) -> bool {
        Instant::now() < self.expected.deadline && self.witness.confirms_foreground() &&
            Instant::now() < self.expected.deadline
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::{cell::Cell, time::Duration};

    const EXTENSION: &str = "abcdefghijklmnopabcdefghijklmnop";
    const SITE: &str = "http://127.0.0.1:8888";
    const BINDING: &str = "abcdef0123456789abcdef0123456789";
    const SESSION: &str = "0123456789abcdef0123456789abcdef";
    const DOCUMENT: &str = "ABCDEF0123456789ABCDEF0123456789";

    struct Focus<'a>(&'a Cell<bool>);

    impl ForegroundWitness for Focus<'_> {
        fn confirms_foreground(&self) -> bool {
            self.0.get()
        }
    }

    fn expected() -> CaptureExpectation {
        CaptureExpectation::new(EXTENSION, SITE, WindowIdentity {
            hwnd: 42, pid: 11, thread_id: 12, process_created: 13,
        }, SESSION.into(), Instant::now() + Duration::from_secs(2)).unwrap()
    }

    fn awaiting(focus: &Cell<bool>) -> AwaitHello<Focus<'_>> {
        AwaitHello { expected: expected(), witness: Focus(focus) }
    }

    fn frame(message: &Value) -> Vec<u8> {
        let body = serde_json::to_vec(message).unwrap();
        let mut frame = (body.len() as u32).to_le_bytes().to_vec();
        frame.extend(body);
        frame
    }

    fn hello() -> Value {
        json!({"version":1,"kind":"hello","binding":BINDING,"origin":SITE,
            "tab_id":21,"window_id":22,"document_id":DOCUMENT})
    }

    fn ready() -> Value {
        json!({"version":1,"kind":"capture_result","binding":BINDING,"session":SESSION,"result":"ready"})
    }

    #[test]
    fn browser_control_frame_respects_the_native_length_prefix() {
        assert_eq!(control_body(b"\x02\0\0\0{}"), Some(b"{}".as_slice()));
        assert_eq!(control_body(b"\x03\0\0\0{}"), None);
        assert_eq!(control_body(b"\x01\0\0\0{}"), None);
        assert_eq!(control_body(b"\0\0\0\0"), None);
        assert_eq!(control_body(&[0; 1029]), None);
    }

    #[test]
    fn launch_origin_and_parent_hint_must_match_the_pending_capture() {
        let expected = expected();
        let origin = format!("chrome-extension://{EXTENSION}/");
        assert!(expected.matches_launch(&[origin.clone(), "--parent-window=0".into()]));
        assert!(expected.matches_launch(&[origin.clone(), "--parent-window=42".into()]));
        for invalid in ["--parent-window=43", "--parent-window=-1", "--parent-window=+0", "--wrong=0"] {
            assert!(!expected.matches_launch(&[origin.clone(), invalid.into()]));
        }
        assert!(!expected.matches_launch(&[origin.clone()]));
        assert!(!expected.matches_launch(&[origin.clone(), "--parent-window=0".into(), "extra".into()]));
        assert!(!expected.matches_launch(&[format!("{origin}?"), "--parent-window=0".into()]));
        assert!(!expected.matches_launch(&["chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), "--parent-window=0".into()]));
    }

    #[test]
    fn pairing_accepts_only_canonical_loopback_http() {
        let window = expected().window;
        for site in ["http://localhost:8888", "http://127.0.0.1:08888", "http://127.0.0.1:80",
            "http://127.0.0.1:0", "http://127.0.0.1:65536", "http://127.0.0.1:8888/",
            "http://127.0.0.1:8888@elsewhere", "https://127.0.0.1:8888"] {
            assert!(CaptureExpectation::new(EXTENSION, site, window, SESSION.into(), Instant::now()).is_none());
        }
    }

    #[test]
    fn bind_echoes_the_browser_document_and_requires_a_correlated_editor_confirmation() {
        let focus = Cell::new(true);
        let (bind, pending) = awaiting(&focus).bind(&frame(&hello())).unwrap();
        let mut bind: Value = serde_json::from_slice(control_body(&bind).unwrap()).unwrap();
        let lease = bind.as_object_mut().unwrap().remove("lease_ms").unwrap().as_u64().unwrap();
        assert!((1..=2000).contains(&lease));
        assert_eq!(bind, json!({"version":1,"kind":"bind","binding":BINDING,"origin":SITE,
            "tab_id":21,"window_id":22,"document_id":DOCUMENT,"session":SESSION}));
        let bound = pending.confirm(&frame(&ready())).unwrap();
        assert_eq!(bound.identifiers(), (BINDING, SESSION));
        assert!(bound.in_foreground());
        focus.set(false);
        assert!(!bound.in_foreground());
    }

    #[test]
    fn invalid_hello_is_refused_before_binding() {
        let focus = Cell::new(true);
        for (field, value) in [
            ("version", json!(2)), ("kind", json!("start")), ("origin", json!("http://127.0.0.1:8889")),
            ("tab_id", json!(-1)), ("window_id", json!(1_u64 << 31)), ("binding", json!(DOCUMENT)),
            ("document_id", json!("short")), ("text", json!("unexpected")),
        ] {
            let mut message = hello();
            message[field] = value;
            assert!(awaiting(&focus).bind(&frame(&message)).is_none(), "accepted {field}");
        }
        focus.set(false);
        assert!(awaiting(&focus).bind(&frame(&hello())).is_none());
    }

    #[test]
    fn confirmation_fails_on_wrong_ids_refusal_or_lost_foreground() {
        let focus = Cell::new(true);
        for (field, value) in [
            ("binding", json!(SESSION)), ("session", json!(BINDING)),
            ("result", json!("refused")), ("kind", json!("result")), ("text", json!("unexpected")),
        ] {
            let (_, pending) = awaiting(&focus).bind(&frame(&hello())).unwrap();
            let mut message = ready();
            message[field] = value;
            assert!(pending.confirm(&frame(&message)).is_none(), "accepted {field}");
        }
        let (_, pending) = awaiting(&focus).bind(&frame(&hello())).unwrap();
        focus.set(false);
        assert!(pending.confirm(&frame(&ready())).is_none());
    }

    #[test]
    fn expired_capture_never_binds_or_confirms() {
        let focus = Cell::new(true);
        let mut expired = awaiting(&focus);
        expired.expected.deadline = Instant::now();
        assert!(expired.bind(&frame(&hello())).is_none());

        let (_, mut pending) = awaiting(&focus).bind(&frame(&hello())).unwrap();
        pending.expected.deadline = Instant::now();
        assert!(pending.confirm(&frame(&ready())).is_none());
    }
}
