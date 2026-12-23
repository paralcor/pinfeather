//! One ephemeral capability per app instance. The listener receives a snapshot,
//! never a database handle or a path, and is joined before revocation returns.
use crate::{
    contracts::{ContractError, ContractResult, ErrorCode},
    platform::local_pipe,
};
use serde_json::json;
use std::{
    io,
    os::windows::io::{AsRawHandle, OwnedHandle},
    ptr::null_mut,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_NO_DATA, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, HANDLE},
    Storage::FileSystem::{ReadFile, WriteFile},
    System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe, PeekNamedPipe},
};

#[derive(Default)]
pub(crate) struct Sharing {
    sealed: AtomicBool,
    revocation: AtomicU64,
    current: Mutex<Option<Grant>>,
}
struct Grant {
    name: String,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Drop for Grant {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

impl Sharing {
    pub(crate) fn generation(&self) -> u64 {
        self.revocation.load(Ordering::Acquire)
    }
    pub(crate) fn revoke(&self) {
        let mut slot = self.current.lock().unwrap_or_else(|e| e.into_inner());
        // Invalidate queued requests even if no grant was published yet.
        self.revocation.fetch_add(1, Ordering::AcqRel);
        drop(slot.take());
    }
    pub(crate) fn seal(&self) {
        self.sealed.store(true, Ordering::Release);
        self.revoke();
    }
    pub(crate) fn name(&self) -> Option<String> {
        self.current
            .lock()
            .ok()?
            .as_ref()
            .filter(|g| g.worker.as_ref().is_some_and(|w| !w.is_finished()))
            .map(|g| g.name.clone())
    }
    #[cfg(test)]
    pub(crate) fn publish(&self, id: &str, name: &str, text: &str) -> ContractResult<String> {
        self.publish_at(self.generation(), id, name, text)
    }
    pub(crate) fn publish_at(
        &self,
        generation: u64,
        id: &str,
        name: &str,
        text: &str,
    ) -> ContractResult<String> {
        let unavailable = || ContractError::new(ErrorCode::Busy, "sharing unavailable");
        let mut slot = self.current.lock().map_err(|_| unavailable())?;
        if self.generation() != generation {
            return Err(ContractError::new(ErrorCode::TargetChanged, "share request expired"));
        }
        drop(slot.take());
        if self.sealed.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        let address = uuid::Uuid::new_v4().simple().to_string();
        let secret = uuid::Uuid::new_v4().simple().to_string();
        let path: Vec<_> = format!(r"\\.\pipe\pinfeather-preview-{address}")
            .encode_utf16()
            .chain([0])
            .collect();
        let pipe = local_pipe::create(&path, 4096, 128 * 1024).map_err(|_| unavailable())?;
        let token = format!("{address}.{secret}");
        let snapshot = Snapshot {
            secret,
            id: id.into(),
            name: name.into(),
            text: text.into(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let worker = thread::Builder::new()
            .name("collection-reader".into())
            .spawn(move || listen(pipe, &snapshot, &signal))
            .map_err(|_| unavailable())?;
        *slot = Some(Grant {
            name: name.into(),
            stop,
            worker: Some(worker),
        });
        Ok(token)
    }
}

struct Snapshot {
    secret: String,
    id: String,
    name: String,
    text: String,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    secret: String,
    op: String,
    id: Option<String>,
}

impl Snapshot {
    fn respond(&self, bytes: &[u8]) -> Vec<u8> {
        let denied = || b"{\"ok\":false,\"error\":\"denied\"}\n".to_vec();
        // Serde derives also accept positional sequences; the wire contract does not.
        if bytes.iter().find(|c| !c.is_ascii_whitespace()) != Some(&b'{') {
            return denied();
        }
        let Ok(r) = serde_json::from_slice::<Request>(bytes) else {
            return denied();
        };
        if r.secret != self.secret {
            return denied();
        }
        let data = match (r.op.as_str(), r.id.as_deref()) {
            ("list", None) => json!([{"id":self.id,"name":self.name}]),
            ("read", Some(id)) if id == self.id => {
                json!({"id":self.id,"name":self.name,"text":self.text})
            }
            ("markdown", Some(id)) if id == self.id => {
                json!({"id":self.id,"name":self.name,"markdown":self.text})
            }
            _ => return denied(),
        };
        let mut reply = json!({"ok":true,"data":data}).to_string().into_bytes();
        reply.push(b'\n');
        reply
    }
}

fn listen(handle: OwnedHandle, snapshot: &Snapshot, stop: &AtomicBool) {
    let pipe = handle.as_raw_handle();
    while !stop.load(Ordering::Acquire) {
        // PIPE_NOWAIT can return success when the instance first starts listening.
        if unsafe { ConnectNamedPipe(pipe, null_mut()) } != 0 {
            continue;
        }
        match io::Error::last_os_error().raw_os_error().map(|n| n as u32) {
            Some(ERROR_PIPE_CONNECTED) => conversation(pipe, snapshot, stop),
            Some(ERROR_PIPE_LISTENING) => {
                thread::park_timeout(Duration::from_millis(40));
                continue;
            }
            Some(ERROR_NO_DATA) => (),
            _ => break,
        }
        unsafe { DisconnectNamedPipe(pipe) };
    }
}

fn conversation(pipe: HANDLE, snapshot: &Snapshot, stop: &AtomicBool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let active = || !stop.load(Ordering::Acquire) && Instant::now() < deadline;
    let pause = || thread::park_timeout(Duration::from_millis(2));
    let mut buffer = [0u8; 4096];
    let mut len = 0u32;
    while active() {
        if unsafe {
            ReadFile(
                pipe,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                &mut len,
                null_mut(),
            )
        } != 0
        {
            break;
        }
        if io::Error::last_os_error().raw_os_error() != Some(ERROR_NO_DATA as i32) {
            return;
        }
        pause();
    }
    if !active() || len == 0 || buffer[len as usize - 1] != b'\n' {
        return;
    }
    let response = snapshot.respond(&buffer[..len as usize]);
    // Message-mode nonblocking writes succeed with zero bytes when the buffer
    // is full. Never retry an ambiguous or partially completed write.
    for chunk in response.chunks(32768) {
        loop {
            if !active() {
                return;
            }
            let mut written = 0;
            if unsafe {
                WriteFile(
                    pipe,
                    chunk.as_ptr(),
                    chunk.len() as u32,
                    &mut written,
                    null_mut(),
                )
            } == 0
            {
                return;
            }
            if written as usize == chunk.len() {
                break;
            }
            if written != 0 {
                return;
            }
            pause();
        }
    }
    // Disconnecting early discards unread data. Wait for the client to close.
    while active() {
        let mut pending = 0;
        if unsafe { PeekNamedPipe(pipe, null_mut(), 0, null_mut(), &mut pending, null_mut()) } == 0
            || pending != 0
        {
            return;
        }
        pause();
    }
}

/// Avoid storing the grant when the user copies a token or a shell command.
/// Check literal bytes (including CF_HTML metadata) and decoded text.
/// Tokenize only. No DOM, network access or execution of clipboard markup.
pub(crate) fn contains_html_token(
    bytes: &[u8],
    deadline: std::time::Instant,
) -> ContractResult<bool> {
    use html5ever::tendril::StrTendril;
    use html5ever::tokenizer::{
        BufferQueue, CharacterTokens, StartTag, Tag, TagToken, Token, TokenSink, TokenSinkResult,
        Tokenizer,
    };
    use std::cell::{Cell, RefCell};

    fn hidden(tag: &Tag) -> bool {
        matches!(tag.name.as_ref(), "script" | "style" | "template" | "head")
            || tag.attrs.iter().any(|a| match a.name.local.as_ref() {
                "hidden" => true,
                "style" => {
                    let css = a
                        .value
                        .split_ascii_whitespace()
                        .collect::<String>()
                        .to_ascii_lowercase();
                    css.contains("display:none") || css.contains("visibility:hidden")
                }
                _ => false,
            })
    }

    #[derive(Default)]
    struct Text {
        all: RefCell<String>,
        visible: RefCell<String>,
        // Only track the outer hidden element and same-name descendants.
        // Keep the unfiltered stream too, even for malformed or partial HTML.
        skipping: RefCell<Option<(html5ever::LocalName, usize)>>,
        in_attribute: Cell<bool>,
    }
    impl TokenSink for Text {
        type Handle = ();
        fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
            match token {
                CharacterTokens(s) => {
                    self.all.borrow_mut().push_str(&s);
                    if self.skipping.borrow().is_none() {
                        self.visible.borrow_mut().push_str(&s);
                    }
                }
                TagToken(t) => {
                    if t.attrs
                        .iter()
                        .any(|a| contains_ascii_token(a.value.as_bytes()))
                    {
                        self.in_attribute.set(true);
                    }
                    let mut skipping = self.skipping.borrow_mut();
                    if let Some((name, depth)) = &mut *skipping {
                        if *name == t.name {
                            if t.kind == StartTag {
                                *depth += 1;
                            } else if *depth == 1 {
                                *skipping = None;
                            } else {
                                *depth -= 1;
                            }
                        }
                    } else if t.kind == StartTag
                        && hidden(&t)
                        && !matches!(
                            t.name.as_ref(),
                            "area"
                                | "base"
                                | "br"
                                | "col"
                                | "embed"
                                | "hr"
                                | "img"
                                | "input"
                                | "link"
                                | "meta"
                                | "param"
                                | "source"
                                | "track"
                                | "wbr"
                        )
                    {
                        *skipping = Some((t.name, 1));
                    }
                }
                _ => {}
            }
            TokenSinkResult::Continue
        }
    }
    if contains_ascii_token(bytes) {
        return Ok(true);
    }
    if !bytes.contains(&b'&') && !bytes.contains(&b'<') {
        return Ok(false);
    }
    let input = BufferQueue::default();
    let parser = Tokenizer::new(Text::default(), Default::default());
    let decoded = String::from_utf8_lossy(bytes);
    let mut rest = decoded.as_ref();
    // A single tag may carry many attributes. Recheck the worker deadline
    // during tokenization, including before a tag has emitted its first token.
    while !rest.is_empty() {
        if std::time::Instant::now() >= deadline {
            return Err(ContractError::new(
                ErrorCode::Timeout,
                "capture deadline exceeded",
            ));
        }
        let (chunk, tail) = rest.split_at(rest.floor_char_boundary(1024));
        input.push_back(StrTendril::from_slice(chunk));
        let _ = parser.feed(&input);
        rest = tail;
    }
    parser.end();
    Ok(parser.sink.in_attribute.get()
        || contains_ascii_token(parser.sink.all.into_inner().as_bytes())
        || contains_ascii_token(parser.sink.visible.into_inner().as_bytes()))
}

pub(crate) fn contains_ascii_token(bytes: &[u8]) -> bool {
    fn uuid(b: &[u8]) -> bool {
        b[12] == b'4'
            && matches!(b[16], b'8' | b'9' | b'a' | b'b')
            && b.iter().all(|v| matches!(v,b'0'..=b'9'|b'a'..=b'f'))
    }
    bytes
        .windows(65)
        .any(|w| w[32] == b'.' && uuid(&w[..32]) && uuid(&w[33..]))
}

pub(crate) fn contains_token(bytes: &[u8]) -> bool {
    fn uuid(units: &[[u8; 2]]) -> bool {
        units[12][0] == b'4'
            && matches!(units[16][0], b'8' | b'9' | b'a' | b'b')
            && units
                .iter()
                .all(|u| u[1] == 0 && matches!(u[0],b'0'..=b'9'|b'a'..=b'f'))
    }
    let (units, _) = bytes.as_chunks::<2>();
    units
        .windows(65)
        .any(|w| w[32] == [b'.', 0] && uuid(&w[..32]) && uuid(&w[33..]))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Write};
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT};

    pub(crate) fn open(token: &str) -> std::io::Result<std::fs::File> {
        let address = token.split_once('.').unwrap().0;
        std::fs::OpenOptions::new()
            .access_mode(crate::platform::local_pipe::CLIENT_ACCESS)
            .custom_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
            .open(format!(r"\\.\pipe\pinfeather-preview-{address}"))
    }

    pub(crate) fn ask(token: &str, mut request: Value) -> Value {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut client = loop {
            if let Ok(file) = open(token) {
                break file;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(8));
        };
        if request.get("secret").is_none() {
            request["secret"] = json!(token.split_once('.').unwrap().1);
        }
        let mut bytes = serde_json::to_vec(&request).unwrap();
        bytes.push(b'\n');
        client.write_all(&bytes).unwrap();
        let mut reply = String::new();
        BufReader::new(client).read_line(&mut reply).unwrap();
        serde_json::from_str(&reply).unwrap()
    }

    #[test]
    fn only_one_snapshot_is_available_and_revocation_closes_its_pipe() {
        let service = Sharing::default();
        let text = "中文 🌱\n".repeat(24000);
        let token = service.publish("id", "项目", &text).unwrap();
        assert_eq!(service.name().as_deref(), Some("项目"));
        assert_eq!(
            ask(&token, json!({"op":"list","id":null}))["data"],
            json!([{"id":"id","name":"项目"}])
        );
        assert_eq!(
            ask(&token, json!({"op":"read","id":"id"}))["data"]["text"],
            text
        );
        assert_eq!(
            ask(&token, json!({"op":"markdown","id":"id"}))["data"]["markdown"],
            text
        );
        for request in [
            json!({"secret":"wrong","op":"list","id":null}),
            json!({"op":"read","id":"other"}),
            json!({"op":"write","id":"id"}),
            json!({"op":"list","id":"id"}),
            json!({"op":"read","id":"id","path":"x"}),
        ] {
            let result = ask(&token, request);
            assert_eq!(result["ok"], false);
            assert!(result.get("data").is_none());
        }
        let second = service.publish("b", "other", "other").unwrap();
        assert!(open(&token).is_err());
        let _stalled = open(&second).unwrap();
        service.revoke();
        assert!(open(&second).is_err());
        assert!(service.name().is_none());
        service.seal();
        assert!(service.publish("c", "new", "no").is_err());
    }

    #[test]
    fn revoked_request_cannot_displace_a_newer_grant_even_if_the_slot_was_empty() {
        let service = Sharing::default();
        let old = service.generation();
        service.revoke();
        let token = service.publish("new", "active", "current").unwrap();
        let stale = service.publish_at(old, "old", "stale", "past").unwrap_err();
        assert_eq!(stale.code, ErrorCode::TargetChanged);
        assert_eq!(service.name().as_deref(), Some("active"));
        assert_eq!(
            ask(&token, json!({"op":"read","id":"new"}))["data"]["text"],
            "current"
        );
        service.revoke();
        assert!(open(&token).is_err());
    }

    #[test]
    fn positional_requests_do_not_authorize_reads() {
        let s = Snapshot {
            secret: "s".into(),
            id: "id".into(),
            name: "private".into(),
            text: "sensitive".into(),
        };
        let response = s.respond(br#"["s","read","id"]"#);
        assert_eq!(
            serde_json::from_slice::<Value>(&response).unwrap()["ok"],
            false
        );
    }

    #[test]
    fn html_inspection_preserves_normal_text_and_checks_the_capture_budget() {
        let body = format!("{}<em>普通文字</em>", "段落".repeat(2200));
        assert_eq!(
            contains_html_token(body.as_bytes(), std::time::Instant::now())
                .unwrap_err()
                .code,
            ErrorCode::Timeout
        );
        let deadline = std::time::Instant::now() + crate::clipboard::worker::CAPTURE_TIMEOUT;
        assert!(!contains_html_token(body.as_bytes(), deadline).unwrap());
        let split = format!(
            "{}0123456789ab4def8123456789abcdef&#x2E;0123456789ab4defa123456789abcdef",
            "段".repeat(330)
        );
        assert!(contains_html_token(split.as_bytes(), deadline).unwrap());
    }

    #[test]
    fn pasted_grant_is_filtered_even_inside_a_shell_command() {
        let encode = |s: &str| {
            s.encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<u8>>()
        };
        assert!(contains_token(&encode("授权 $env:PINFEATHER_TOKEN='0123456789ab4def8123456789abcdef.0123456789ab4defa123456789abcdef'")));
        assert!(!contains_token(&encode(
            "普通内容 0123456789abcdef.123456789"
        )));
        assert!(!contains_token(&encode(&"a".repeat(3000))));
    }
}
