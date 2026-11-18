use super::{code, denied, read_message, require_live, require_time, write_message, OBSERVE_EDITOR};
use crate::auto_paste::editor::{
    broker::{AwaitHello, ForegroundWitness},
    transport::{control_body, read_control_frame, MAX_CONTROL_FRAME, VERSION},
};
use serde::Deserialize;
use std::{
    fs::File,
    io::{self, Write},
    os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle},
    sync::mpsc,
    thread,
    time::Instant,
};
use windows_sys::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, HANDLE};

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

pub(super) fn observe<W: ForegroundWitness>(
    pipe: HANDLE, armed: AwaitHello<W>, deadline: Instant, live: &impl Fn() -> bool,
) -> io::Result<()> {
    require_live(deadline, live)?;
    write_message(pipe, &[OBSERVE_EDITOR])?;
    let mut bytes = [0; MAX_CONTROL_FRAME];
    let hello = read_message(pipe, &mut bytes, deadline, live)?;
    let (bind, pending) = armed.bind(hello).ok_or_else(denied)?;
    require_live(deadline, live)?;
    write_message(pipe, &bind)?;
    let reply = read_message(pipe, &mut bytes, deadline, live)?;
    pending.confirm(reply).ok_or_else(denied)?;
    require_live(deadline, live)
}

// Only the browser-launched auxiliary process may call this function. Its
// main thread exits the process if a synchronous browser pipe stalls.
pub(super) fn relay(
    pipe: OwnedHandle, input: BorrowedHandle<'_>, output: BorrowedHandle<'_>, deadline: Instant,
    standby: bool,
) -> io::Result<()> {
    let input = File::from(input.try_clone_to_owned()?);
    let output = File::from(output.try_clone_to_owned()?);
    let (done, result) = mpsc::sync_channel(1);
    let worker = thread::Builder::new().name("editor-observation-relay".into()).spawn(move || {
        let result = relay_round(&pipe, input, output, deadline, standby);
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

fn relay_round(pipe: &OwnedHandle, mut input: File, mut output: File, deadline: Instant, standby: bool) -> io::Result<()> {
    let pipe = pipe.as_raw_handle();
    let first_frame = if standby { None } else { Some(read_control_frame(&mut input)?) };
    let hello = match first_frame {
        Some(frame) if !is_standby(&frame) => frame,
        _ => {
            let prompt = b"{\"version\":1,\"kind\":\"capture_requested\"}";
            let mut frame = (prompt.len() as u32).to_le_bytes().to_vec();
            frame.extend_from_slice(prompt);
            require_time(deadline)?;
            output.write_all(&frame)?;
            read_control_frame(&mut input)?
        }
    };
    require_time(deadline)?;
    write_message(pipe, &hello)?;

    let mut bytes = [0; MAX_CONTROL_FRAME];
    let bind = read_message(pipe, &mut bytes, deadline, &|| true)?;
    let body = control_body(bind).ok_or_else(denied)?;
    let value: serde_json::Value = serde_json::from_slice(body)?;
    if value.get("kind").and_then(serde_json::Value::as_str) != Some("bind") {
        return Err(denied());
    }
    require_time(deadline)?;
    output.write_all(bind)?;

    let receipt = read_control_frame(&mut input)?;
    require_time(deadline)?;
    write_message(pipe, &receipt)?;
    // Keep the browser port alive while the app still owns the handshake.
    match read_message(pipe, &mut bytes[..1], deadline, &|| true) {
        Err(error) if matches!(code(&error), ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED) => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(denied()),
    }
}
