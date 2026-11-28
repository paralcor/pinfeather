use super::{Cancellation, EditorCommit, EditorReply, EditorResult, EditorTarget};
use crate::contracts::{MAX_TEXT_FORMAT_BYTES, MAX_TEXT_FRAME_BYTES};
use serde::{Deserialize, Serialize};
use std::io::{self, ErrorKind, Read};

pub(super) const VERSION: u8 = 1;
pub(super) const MAX_TEXT_BYTES: usize = MAX_TEXT_FORMAT_BYTES / 2 * 3;
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
pub(super) const MAX_OPERATION_FRAME: usize = MAX_MESSAGE_BYTES + 4;
pub(super) const MAX_OPERATION_CHUNKS: u64 = MAX_TEXT_BYTES.div_ceil(MAX_TEXT_FRAME_BYTES - 3) as u64;
const MAX_REPLY_BYTES: usize = 1024;
pub(super) const MAX_CONTROL_FRAME: usize = MAX_REPLY_BYTES + 4;

pub(super) fn read_control_frame(input: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut prefix = [0; 4];
    input.read_exact(&mut prefix)?;
    let length = u32::from_le_bytes(prefix) as usize;
    if length == 0 || length > MAX_REPLY_BYTES {
        return Err(invalid());
    }
    let mut frame = vec![0; length + 4];
    frame[..4].copy_from_slice(&prefix);
    input.read_exact(&mut frame[4..])?;
    Ok(frame)
}

pub(super) fn control_body(frame: &[u8]) -> Option<&[u8]> {
    let (prefix, body) = frame.split_at_checked(4)?;
    if body.is_empty() || body.len() > MAX_REPLY_BYTES ||
        u32::from_le_bytes(prefix.try_into().ok()?) as usize != body.len() {
        return None;
    }
    Some(body)
}

#[derive(Serialize)]
struct Message<'a> {
    version: u8,
    binding: &'a str,
    session: &'a str,
    operation_id: &'a str,
    #[serde(flatten)]
    body: Body<'a>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Body<'a> {
    Start { byte_length: usize },
    Chunk { index: usize, text: &'a str },
    Finish,
    Query,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    version: u8,
    kind: String,
    binding: String,
    session: String,
    operation_id: String,
    result: EditorResult,
}

pub(super) fn valid_id(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn invalid() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "invalid editor message")
}

// A connector owns a single qualified document port. Reads, writes and
// foreground restoration must finish within the supplied cancellation budget.
pub(crate) trait EditorMessagePort: Send + Sync {
    fn restore(&self, cancel: &Cancellation) -> bool;
    fn send_frame(&self, bytes: &[u8], cancel: &Cancellation) -> io::Result<()>;
    fn receive_frame(&self, reply: &mut [u8], cancel: &Cancellation) -> io::Result<usize>;
}

pub(crate) struct FramedEditorTarget<P> {
    binding: String,
    session: String,
    port: P,
}

impl<P: EditorMessagePort> FramedEditorTarget<P> {
    pub(crate) fn new(binding: String, session: String, port: P) -> io::Result<Self> {
        EditorWire::new(&binding, &session)?;
        Ok(Self { binding, session, port })
    }
}

impl<P: EditorMessagePort> EditorTarget for FramedEditorTarget<P> {
    fn restore(&self, cancel: &Cancellation) -> bool {
        cancel.valid() && self.port.restore(cancel) && cancel.valid()
    }

    fn commit(&self, request: EditorCommit<'_>) -> Option<EditorReply> {
        let wire = EditorWire::new(&self.binding, &self.session).ok()?;
        let EditorCommit { cancellation, operation_id, .. } = request;
        wire.send_commit(request, |bytes| self.port.send_frame(bytes, cancellation)).ok()?;
        if !cancellation.valid() {
            return None;
        }
        let mut reply = [0; MAX_REPLY_BYTES + 4];
        let length = self.port.receive_frame(&mut reply, cancellation).ok()?;
        wire.read_reply(reply.get(..length)?, operation_id)
    }
}

// The caller owns one authenticated port for this exact binding and must
// enforce the cancellation deadline on every read and write.
pub(crate) struct EditorWire<'a> {
    binding: &'a str,
    session: &'a str,
}

impl<'a> EditorWire<'a> {
    pub(crate) fn new(binding: &'a str, session: &'a str) -> io::Result<Self> {
        if !valid_id(binding) || !valid_id(session) {
            return Err(invalid());
        }
        Ok(Self { binding, session })
    }

    pub(crate) fn send_commit(
        &self,
        request: EditorCommit<'_>,
        mut send: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        if request.session != self.session || !valid_id(request.operation_id) ||
            request.text.is_empty() || request.text.len() > MAX_TEXT_BYTES {
            return Err(invalid());
        }
        let mut send_frame = |body| {
            if !request.cancellation.valid() {
                return Err(io::Error::new(ErrorKind::Interrupted, "editor request expired"));
            }
            send(&self.encode(request.operation_id, body)?)
        };
        send_frame(Body::Start { byte_length: request.text.len() })?;
        let mut offset = 0;
        for index in 0.. {
            if offset == request.text.len() {
                break;
            }
            let mut end = (offset + MAX_TEXT_FRAME_BYTES).min(request.text.len());
            while !request.text.is_char_boundary(end) {
                end -= 1;
            }
            send_frame(Body::Chunk { index, text: &request.text[offset..end] })?;
            offset = end;
        }
        send_frame(Body::Finish)
    }

    pub(crate) fn query_frame(&self, operation_id: &str) -> io::Result<Vec<u8>> {
        if !valid_id(operation_id) {
            return Err(invalid());
        }
        self.encode(operation_id, Body::Query)
    }

    fn encode(&self, operation_id: &str, body: Body<'_>) -> io::Result<Vec<u8>> {
        let mut framed = vec![0; 4];
        serde_json::to_writer(&mut framed, &Message {
            version: VERSION,
            binding: self.binding,
            session: self.session,
            operation_id,
            body,
        }).map_err(|_| invalid())?;
        let length = framed.len() - 4;
        if length > MAX_MESSAGE_BYTES {
            return Err(invalid());
        }
        framed[..4].copy_from_slice(&(length as u32).to_le_bytes());
        Ok(framed)
    }

    pub(crate) fn read_reply(&self, frame: &[u8], operation_id: &str) -> Option<EditorReply> {
        let receipt: Receipt = serde_json::from_slice(control_body(frame)?).ok()?;
        if receipt.version != VERSION || receipt.kind != "result" ||
            receipt.binding != self.binding || receipt.session != self.session ||
            !valid_id(operation_id) || receipt.operation_id != operation_id {
            return None;
        }
        Some(EditorReply { operation_id: receipt.operation_id, result: receipt.result })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_paste::Cancellation;
    use serde_json::{json, Value};
    use std::time::{Duration, Instant};

    const BINDING: &str = "11111111111111111111111111111111";
    const SESSION: &str = "22222222222222222222222222222222";
    const OPERATION: &str = "33333333333333333333333333333333";

    fn cancel() -> Cancellation {
        Cancellation::new(Instant::now() + Duration::from_secs(5))
    }
    fn commit<'a>(text: &'a str, cancellation: &'a Cancellation) -> EditorCommit<'a> {
        EditorCommit { session: SESSION, operation_id: OPERATION, text, cancellation }
    }
    fn reply_frame(value: &Value) -> Vec<u8> {
        let bytes = serde_json::to_vec(value).unwrap();
        let mut frame = (bytes.len() as u32).to_le_bytes().to_vec();
        frame.extend(bytes);
        frame
    }

    struct FixturePort {
        sent: std::sync::Mutex<Vec<u8>>,
        reply: Vec<u8>,
    }
    impl EditorMessagePort for &FixturePort {
        fn restore(&self, cancel: &Cancellation) -> bool {
            cancel.valid()
        }
        fn send_frame(&self, bytes: &[u8], cancel: &Cancellation) -> io::Result<()> {
            assert!(cancel.valid());
            self.sent.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }
        fn receive_frame(&self, reply: &mut [u8], cancel: &Cancellation) -> io::Result<usize> {
            assert!(cancel.valid());
            reply[..self.reply.len()].copy_from_slice(&self.reply);
            Ok(self.reply.len())
        }
    }

    #[test]
    fn unicode_commit_frames_preserve_boundary_splits_and_large_body() {
        let text = "x".repeat(MAX_TEXT_FRAME_BYTES - 1) + &"中🪶\n".repeat(140_000);
        let wire = EditorWire::new(BINDING, SESSION).unwrap();
        let mut frames = Vec::new();
        wire.send_commit(commit(&text, &cancel()), |frame| {
            let size = u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize;
            assert!(size <= MAX_MESSAGE_BYTES);
            assert_eq!(size, frame.len() - 4);
            frames.push(serde_json::from_slice::<Value>(&frame[4..]).unwrap());
            Ok(())
        }).unwrap();
        assert_eq!(frames[0]["byte_length"], text.len());
        assert_eq!(frames.last().unwrap()["kind"], "finish");
        let pieces = &frames[1..frames.len()-1];
        for (expected, frame) in pieces.iter().enumerate() {
            assert_eq!(frame["index"], expected);
            assert!(frame["text"].as_str().unwrap().len() <= MAX_TEXT_FRAME_BYTES);
        }
        let body: String = pieces.iter().map(|frame| frame["text"].as_str().unwrap()).collect();
        assert!(body.len() > MAX_MESSAGE_BYTES);
        assert_eq!(body, text);
    }

    #[test]
    fn cancellation_between_frames_prevents_finish() {
        let cancellation = cancel();
        let wire = EditorWire::new(BINDING, SESSION).unwrap();
        let mut frames = 0;
        let result = wire.send_commit(commit("new text", &cancellation), |_| {
            frames += 1;
            cancellation.cancel();
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Interrupted);
        assert_eq!(frames, 1);
    }

    #[test]
    fn wrong_session_and_oversized_text_send_no_frames() {
        let wire = EditorWire::new(BINDING, SESSION).unwrap();
        let cancel = cancel();
        for request in [
            EditorCommit { session: BINDING, ..commit("new text", &cancel) },
            commit("", &cancel),
            commit(&"x".repeat(MAX_TEXT_BYTES + 1), &cancel),
        ] {
            assert!(wire.send_commit(request, |_| panic!("unexpected wire write")).is_err());
        }
    }

    #[test]
    fn editor_receipt_checks_every_identifier_and_exact_size() {
        let wire = EditorWire::new(BINDING, SESSION).unwrap();
        let committed = json!({"version":1,"kind":"result","binding":BINDING,"session":SESSION,
            "operation_id":OPERATION,"result":"committed"});
        let bytes = reply_frame(&committed);
        assert_eq!(wire.read_reply(&bytes, OPERATION).unwrap().result, EditorResult::Committed);
        assert!(wire.read_reply(&bytes[..bytes.len()-1], OPERATION).is_none());
        for (name, value) in [("version", json!(2)), ("kind", json!("finish")),
            ("binding", json!(OPERATION)), ("session", json!(OPERATION)),
            ("operation_id", json!(SESSION)), ("result", json!("success")), ("extra", json!(true))] {
            let mut wrong = committed.clone();
            wrong[name] = value;
            assert!(wire.read_reply(&reply_frame(&wrong), OPERATION).is_none());
        }
        let query = wire.query_frame(OPERATION).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&query[4..]).unwrap()["kind"], "query");
    }

    #[test]
    #[ignore = "writes a synthetic interoperability packet to an explicitly supplied fixture directory"]
    fn editor_wire_fixture_artifact() {
        let directory = std::env::var("PINFEATHER_EDITOR_WIRE_FIXTURE").expect("fixture directory");
        let file = std::path::Path::new(&directory).join("commit.bin");
        let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(file).unwrap();
        let text = "跨进程 🙂\n".repeat(7000) + "完整尾部";
        let wire = EditorWire::new(BINDING, SESSION).unwrap();
        use std::io::Write;
        wire.send_commit(commit(&text, &cancel()), |frame| out.write_all(frame)).unwrap();
        out.write_all(&wire.query_frame(OPERATION).unwrap()).unwrap();
    }

    #[test]
    #[ignore = "requires the isolated browser run's receipt"]
    fn editor_wire_fixture_browser_receipt() {
        let directory = std::env::var("PINFEATHER_EDITOR_WIRE_FIXTURE").expect("fixture directory");
        let root = std::path::Path::new(&directory);
        let file = root.join("browser-receipt.json");
        let bytes = std::fs::read(file).unwrap();
        let mut frame = (bytes.len() as u32).to_le_bytes().to_vec();
        frame.extend(bytes);
        let port = FixturePort { sent: Default::default(), reply: frame };
        let target = FramedEditorTarget::new(BINDING.into(), SESSION.into(), &port).unwrap();
        let cancel = cancel();
        assert!(target.restore(&cancel));
        let text = "跨进程 🙂\n".repeat(7000) + "完整尾部";
        let reply = target.commit(commit(&text, &cancel)).expect("correlated browser receipt");
        assert_eq!(reply.result, EditorResult::Committed);
        let mut sent = port.sent.into_inner().unwrap();
        let query = EditorWire::new(BINDING, SESSION).unwrap().query_frame(OPERATION).unwrap();
        sent.extend(query);
        assert_eq!(sent, std::fs::read(root.join("commit.bin")).unwrap());
    }
}
