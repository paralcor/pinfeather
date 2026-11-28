use super::{code, denied, read_message, require_live, require_time, wait_interval, write_message, OBSERVE_EDITOR,
    OBSERVE_EDITOR_COMMIT};
use super::super::ReturnFailure;
use crate::auto_paste::editor::{
    broker::{AwaitHello, ForegroundWitness},
    transport::{control_body, read_control_frame, valid_id, EditorWire, MAX_CONTROL_FRAME, MAX_OPERATION_CHUNKS,
        MAX_OPERATION_FRAME, MAX_TEXT_BYTES, VERSION},
    EditorCommit, EditorReply, EditorResult,
};
use crate::contracts::MAX_TEXT_FRAME_BYTES;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Write},
    os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle},
    ptr::null_mut,
    sync::mpsc,
    thread,
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::{ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, HANDLE},
    System::Pipes::PeekNamedPipe,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preface {
    version: u8,
    kind: String,
}

pub(super) fn is_standby(frame: &[u8]) -> bool {
    control_body(frame).and_then(|body| serde_json::from_slice::<Preface>(body).ok())
        .is_some_and(|hello| hello.version == VERSION && hello.kind == "standby")
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct ReturnCheck {
    version: u8,
    kind: String,
    binding: String,
    session: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReturnResult {
    version: u8,
    kind: String,
    binding: String,
    session: String,
    result: String,
}

impl ReturnCheck {
    fn new(binding: &str, session: &str) -> Self {
        Self { version: VERSION, kind: "verify_return".into(), binding: binding.into(), session: session.into() }
    }

    pub(super) fn verify(&self, pipe: HANDLE, deadline: Instant, live: &impl Fn() -> bool) -> Result<(), ReturnFailure> {
        require_live(deadline, live).map_err(|error| ReturnFailure::new("return_request_guard", error.kind()))?;
        let body = serde_json::to_vec(&self)
            .map_err(|error| ReturnFailure::new("return_request_encode", io::Error::from(error).kind()))?;
        let mut frame = (body.len() as u32).to_le_bytes().to_vec();
        frame.extend(body);
        write_message(pipe, &frame).map_err(|error| ReturnFailure::new("return_request_write", error.kind()))?;
        let mut bytes = [0; MAX_CONTROL_FRAME];
        let frame = read_message(pipe, &mut bytes, deadline, live)
            .map_err(|error| ReturnFailure::new("return_reply_read", error.kind()))?;
        let body = control_body(frame).ok_or_else(|| ReturnFailure::refused("return_reply_frame"))?;
        let reply: ReturnResult = serde_json::from_slice(body)
            .map_err(|error| ReturnFailure::new("return_reply_decode", io::Error::from(error).kind()))?;
        if !self.matches_reply(&reply) {
            return Err(ReturnFailure::refused("return_reply_uncorrelated"));
        }
        match reply.result.as_str() {
            "ready" => require_live(deadline, live).map_err(|error| ReturnFailure::new("return_reply_guard", error.kind())),
            "refused" => Err(ReturnFailure::refused("editor_refused")),
            _ => Err(ReturnFailure::refused("return_reply_status")),
        }
    }

    pub(super) fn verify_and_commit(
        self, pipe: HANDLE, deadline: Instant, live: &impl Fn() -> bool,
        request: EditorCommit<'_>,
    ) -> EditorReply {
        let operation_id = request.operation_id;
        let refused = || EditorReply { operation_id: operation_id.into(), result: EditorResult::Refused };
        let Ok(wire) = EditorWire::new(&self.binding, &self.session) else { return refused(); };
        let deadline = deadline.min(request.cancellation.deadline());
        let live = || live() && request.cancellation.valid();
        if request.session != self.session || !valid_id(operation_id) || self.verify(pipe, deadline, &live).is_err() {
            return refused();
        }
        if wire.send_commit(request, |frame| {
            loop {
                require_live(deadline, &live)?;
                match write_message(pipe, frame) {
                    // A nonblocking message pipe writes a whole message or zero bytes.
                    Err(error) if error.kind() == io::ErrorKind::WriteZero => wait_interval(deadline)?,
                    result => { result?; break; }
                }
            }
            Ok(())
        }).is_err() {
            return refused();
        }
        // At this point finish was written exactly once and may have reached the editor.
        let mut bytes = [0; MAX_CONTROL_FRAME];
        let result = read_message(pipe, &mut bytes, deadline, &live).ok()
            .and_then(|reply| wire.read_reply(reply, operation_id));
        result.unwrap_or(EditorReply { operation_id: operation_id.into(), result: EditorResult::Unknown })
    }

    fn matches_reply(&self, reply: &ReturnResult) -> bool {
        reply.version == VERSION && reply.kind == "return_result"
            && reply.binding == self.binding && reply.session == self.session
    }

    fn editor_ready(&self, frame: &[u8]) -> bool {
        control_body(frame).and_then(|body| serde_json::from_slice::<ReturnResult>(body).ok())
            .is_some_and(|reply| self.matches_reply(&reply) && reply.result == "ready")
    }
}

pub(super) fn observe<W: ForegroundWitness>(
    pipe: HANDLE, armed: AwaitHello<W>, deadline: Instant, live: &impl Fn() -> bool,
) -> io::Result<ReturnCheck> {
    observe_mode(pipe, armed, deadline, live, OBSERVE_EDITOR)
}

pub(super) fn observe_for_commit<W: ForegroundWitness>(
    pipe: HANDLE, armed: AwaitHello<W>, deadline: Instant, live: &impl Fn() -> bool,
) -> io::Result<ReturnCheck> {
    observe_mode(pipe, armed, deadline, live, OBSERVE_EDITOR_COMMIT)
}

fn observe_mode<W: ForegroundWitness>(
    pipe: HANDLE, armed: AwaitHello<W>, deadline: Instant, live: &impl Fn() -> bool, mode: u8,
) -> io::Result<ReturnCheck> {
    require_live(deadline, live)?;
    write_message(pipe, &[mode])?;
    let mut bytes = [0; MAX_CONTROL_FRAME];
    let hello = read_message(pipe, &mut bytes, deadline, live)?;
    let (bind, pending) = armed.bind(hello).ok_or_else(denied)?;
    require_live(deadline, live)?;
    write_message(pipe, &bind)?;
    let reply = read_message(pipe, &mut bytes, deadline, live)?;
    let bound = pending.confirm(reply).ok_or_else(denied)?;
    require_live(deadline, live)?;
    let (binding, session) = bound.identifiers();
    Ok(ReturnCheck::new(binding, session))
}

// Only the browser-launched auxiliary process may call this function. Its
// main thread exits the process if a synchronous browser pipe stalls.
pub(super) fn relay(
    pipe: OwnedHandle, input: BorrowedHandle<'_>, output: BorrowedHandle<'_>, startup: Instant, deadline: Instant,
    standby: bool, commit: bool,
) -> io::Result<()> {
    let input = File::from(input.try_clone_to_owned()?);
    let output = File::from(output.try_clone_to_owned()?);
    let (done, result) = mpsc::sync_channel(1);
    let worker = thread::Builder::new().name("editor-observation-relay".into()).spawn(move || {
        let result = relay_round(&pipe, input, output, startup, deadline, standby, commit);
        let _ = done.send(result);
    })?;
    let result = result.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|failure| match failure {
            mpsc::RecvTimeoutError::Timeout => io::Error::from(io::ErrorKind::TimedOut),
            mpsc::RecvTimeoutError::Disconnected => denied(),
        })?;
    worker.join().map_err(|_| denied())?;
    result
}

fn relay_round(
    pipe: &OwnedHandle, mut input: File, mut output: File, startup: Instant, deadline: Instant, standby: bool, commit: bool,
) -> io::Result<()> {
    let pipe = pipe.as_raw_handle();
    let first_frame = if standby { None } else { Some(browser_frame(&mut input, pipe, startup)?) };
    let hello = match first_frame {
        Some(frame) if !is_standby(&frame) => frame,
        _ => {
            let prompt = b"{\"version\":1,\"kind\":\"capture_requested\"}";
            let mut frame = (prompt.len() as u32).to_le_bytes().to_vec();
            frame.extend_from_slice(prompt);
            require_time(startup)?;
            output.write_all(&frame)?;
            browser_frame(&mut input, pipe, startup)?
        }
    };
    require_time(startup)?;
    write_message(pipe, &hello)?;

    let mut bytes = [0; MAX_CONTROL_FRAME];
    let bind = read_message(pipe, &mut bytes, startup, &|| true)?;
    let body = control_body(bind).ok_or_else(denied)?;
    let value: serde_json::Value = serde_json::from_slice(body)?;
    if value.get("kind").and_then(serde_json::Value::as_str) != Some("bind") {
        return Err(denied());
    }
    let check = ReturnCheck::new(
        value.get("binding").and_then(serde_json::Value::as_str).ok_or_else(denied)?,
        value.get("session").and_then(serde_json::Value::as_str).ok_or_else(denied)?,
    );
    require_time(startup)?;
    output.write_all(bind)?;

    let receipt = browser_frame(&mut input, pipe, startup)?;
    require_time(startup)?;
    write_message(pipe, &receipt)?;
    let request = match read_message(pipe, &mut bytes, deadline, &|| pipe_open(input.as_raw_handle())) {
        Err(error) if peer_closed(&error) => return Ok(()),
        result => result?,
    };
    let message: ReturnCheck = serde_json::from_slice(control_body(request).ok_or_else(denied)?)?;
    if message != check {
        return Err(denied());
    }
    require_time(deadline)?;
    output.write_all(request)?;
    match browser_frame(&mut input, pipe, deadline) {
        Ok(reply) => {
            write_message(pipe, &reply)?;
            if commit && check.editor_ready(&reply) {
                relay_one_commit(pipe, &mut input, &mut output, deadline, &check)?;
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(()),
        Err(error) => Err(error),
    }
}

fn relay_one_commit(
    pipe: HANDLE, input: &mut File, output: &mut File, deadline: Instant, check: &ReturnCheck,
) -> io::Result<()> {
    let mut bytes = vec![0; MAX_OPERATION_FRAME];
    let mut operation = String::new();
    let mut next_chunk = 0;
    let mut declared = 0;
    let mut received = 0;
    loop {
        let frame = match read_message(pipe, &mut bytes, deadline, &|| pipe_open(input.as_raw_handle())) {
            Err(error) if peer_closed(&error) || error.kind() == io::ErrorKind::Interrupted => return Ok(()),
            result => result?,
        };
        let (prefix, body) = frame.split_at_checked(4).ok_or_else(denied)?;
        if body.is_empty() || u32::from_le_bytes(prefix.try_into().map_err(|_| denied())?) as usize != body.len() {
            return Err(denied());
        }
        let message: serde_json::Value = serde_json::from_slice(body)?;
        let operation_id = message["operation_id"].as_str().filter(|value| valid_id(value)).ok_or_else(denied)?;
        if message["version"].as_u64() != Some(VERSION.into())
            || message["binding"].as_str() != Some(&check.binding)
            || message["session"].as_str() != Some(&check.session)
        {
            return Err(denied());
        }
        match message["kind"].as_str() {
            Some("start") if operation.is_empty() => {
                declared = message["byte_length"].as_u64().filter(|size| (1..=MAX_TEXT_BYTES as u64).contains(size))
                    .ok_or_else(denied)? as usize;
                operation = operation_id.into();
            }
            Some("chunk") if operation == operation_id && next_chunk < MAX_OPERATION_CHUNKS
                && message["index"].as_u64() == Some(next_chunk) => {
                let text = message["text"].as_str().ok_or_else(denied)?;
                if text.is_empty() || text.len() > MAX_TEXT_FRAME_BYTES || text.len() > declared - received {
                    return Err(denied());
                }
                next_chunk += 1;
                received += text.len();
            }
            Some("finish") if operation == operation_id && received == declared => {
                require_time(deadline)?;
                output.write_all(frame)?;
                let reply = browser_frame(input, pipe, deadline)?;
                return write_message(pipe, &reply);
            }
            _ => return Err(denied()),
        }
        require_time(deadline)?;
        output.write_all(frame)?;
    }
}

fn peer_closed(error: &io::Error) -> bool {
    matches!(code(error), ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED)
}

fn pipe_open(pipe: HANDLE) -> bool {
    (unsafe { PeekNamedPipe(pipe, null_mut(), 0, null_mut(), null_mut(), null_mut()) }) != 0
}

// The relay is the sole reader. Wait for a complete, bounded frame so closing
// the app's control pipe can cancel even a stalled or partial browser reply.
fn browser_frame(input: &mut File, control: HANDLE, deadline: Instant) -> io::Result<Vec<u8>> {
    let mut header = [0; 4];
    loop {
        require_time(deadline)?;
        if !pipe_open(control) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let mut copied = 0;
        let mut available = 0;
        if unsafe { PeekNamedPipe(input.as_raw_handle(), header.as_mut_ptr().cast(), 4,
            &mut copied, &mut available, null_mut()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if copied == 4 {
            let length = u32::from_le_bytes(header) as usize;
            if length == 0 || length > MAX_CONTROL_FRAME - 4 {
                return Err(denied());
            }
            if available as usize >= length + 4 {
                return read_control_frame(input);
            }
        }
        wait_interval(deadline)?;
    }
}
