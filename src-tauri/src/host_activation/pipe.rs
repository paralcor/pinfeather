//! One local message-mode conversation per secondary, including Starting retries.
use super::{Deadline, Ready, WakeStatus, WakeTicket, BUDGET, STOP_BUDGET};
use crate::platform::local_pipe::{self, owned, CLIENT_ACCESS};
use std::{
    io,
    os::windows::io::{AsRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, HANDLE, WAIT_TIMEOUT},
    Storage::FileSystem::{CreateFileW, ReadFile, WriteFile, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT},
    System::{
        Pipes::{ConnectNamedPipe, DisconnectNamedPipe, GetNamedPipeServerProcessId, PeekNamedPipe,
            SetNamedPipeHandleState, PIPE_NOWAIT, PIPE_READMODE_MESSAGE},
        Threading::{OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE},
    },
    UI::WindowsAndMessaging::AllowSetForegroundWindow,
};

const VERSION: u8 = 1;
const ACTIVATE_MAIN: u8 = 1;
const HELLO_LEN: usize = 17;
const REPLY_LEN: usize = 34;
const REQUEST_LEN: usize = 42;
const INPUT_QUOTA: u32 = 512;
const POLL: Duration = Duration::from_millis(10);
const INITIAL_BACKOFF: Duration = Duration::from_millis(25);
const MAX_BACKOFF: Duration = Duration::from_millis(250);

// ProcessIdToSessionId is exported by Kernel32. Use the existing Win32
// dependency set without enabling an otherwise unused RemoteDesktop module.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
}

type Id = [u8; 16];

fn new_id() -> Id {
    *uuid::Uuid::new_v4().as_bytes()
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid host activation frame")
}

fn hello(generation: Id) -> [u8; HELLO_LEN] {
    let mut bytes = [VERSION; HELLO_LEN];
    bytes[1..].copy_from_slice(&generation);
    bytes
}

#[derive(Clone, Copy)]
struct Request {
    generation: Id,
    id: Id,
    deadline: Deadline,
}

impl Request {
    fn frame(self) -> [u8; REQUEST_LEN] {
        let mut frame = [0; REQUEST_LEN];
        frame[..2].copy_from_slice(&[VERSION, ACTIVATE_MAIN]);
        frame[2..18].copy_from_slice(&self.generation);
        frame[18..34].copy_from_slice(&self.id);
        frame[34..].copy_from_slice(&self.deadline.0.to_le_bytes());
        frame
    }

    fn parse(frame: [u8; REQUEST_LEN], generation: Id) -> io::Result<Self> {
        if frame[..2] != [VERSION, ACTIVATE_MAIN] || frame[2..18] != generation {
            return Err(invalid());
        }
        Ok(Self {
            generation,
            id: frame[18..34].try_into().unwrap(),
            deadline: Deadline(u64::from_le_bytes(frame[34..].try_into().unwrap())),
        })
    }

    fn reply(self, status: WakeStatus) -> [u8; REPLY_LEN] {
        let mut frame = [0; REPLY_LEN];
        frame[..2].copy_from_slice(&[VERSION, status as u8]);
        frame[2..18].copy_from_slice(&self.generation);
        frame[18..].copy_from_slice(&self.id);
        frame
    }

    fn result(self, frame: [u8; REPLY_LEN]) -> io::Result<WakeStatus> {
        use WakeStatus::*;
        if frame[0] != VERSION || frame[2..18] != self.generation || frame[18..] != self.id {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "mismatched host activation reply"));
        }
        match frame[1] {
            1 => Ok(Starting),
            2 => Ok(Activated),
            3 => Ok(VisibleUnfocused),
            4 => Ok(Stopping),
            5 => Ok(ExitFailed),
            6 => Ok(Expired),
            7 => Ok(WindowUnavailable),
            _ => Err(invalid()),
        }
    }
}

pub(super) fn session(pid: u32) -> io::Result<u32> {
    let mut session = 0;
    if unsafe { ProcessIdToSessionId(pid, &mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(session)
}

fn server_pid(pipe: HANDLE) -> io::Result<u32> {
    let mut pid = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe, &mut pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        return Err(invalid());
    }
    Ok(pid)
}

pub(super) struct Client(OwnedHandle);

impl Client {
    pub(super) fn connect(name: &[u16], deadline: Deadline) -> io::Result<Self> {
        let mut backoff = INITIAL_BACKOFF;
        loop {
            deadline.remaining()?;
            match owned(unsafe {
                CreateFileW(name.as_ptr(), CLIENT_ACCESS, 0, null(), OPEN_EXISTING,
                    SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, null_mut())
            }) {
                Ok(pipe) => {
                    let mode = PIPE_NOWAIT | PIPE_READMODE_MESSAGE;
                    if unsafe { SetNamedPipeHandleState(pipe.as_raw_handle(), &mode, null(), null()) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    return Ok(Self(pipe));
                }
                Err(error) if code(&error) == ERROR_PIPE_BUSY => retry(deadline, &mut backoff)?,
                // Once the live token was observed under the gate, a missing
                // listener means it went away. A later generation is ineligible.
                Err(error) => return Err(error),
            }
        }
    }

    pub(super) fn activate(self, expected_session: u32, deadline: Deadline) -> io::Result<()> {
        let pipe = self.0.as_raw_handle();
        let pid = server_pid(pipe)?;
        let process = owned(unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })?;
        if session(pid)? != expected_session || !local_pipe::same_logon(process.as_raw_handle())? || server_pid(pipe)? != pid {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "unexpected activation server process"));
        }
        let hello = read::<HELLO_LEN>(pipe, deadline, &never_stopped)?;
        if hello[0] != VERSION {
            return Err(invalid());
        }
        let request = Request { generation: hello[1..].try_into().unwrap(), id: new_id(), deadline };
        let mut backoff = INITIAL_BACKOFF;
        loop {
            deadline.remaining()?;
            if unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } != WAIT_TIMEOUT {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "activation server exited"));
            }
            // Windows may refuse this grant when the secondary lacks foreground
            // permission. Only the incumbent's actual focus observation counts.
            unsafe { AllowSetForegroundWindow(pid) };
            write(pipe, &request.frame())?;
            match request.result(read(pipe, deadline, &never_stopped)?)? {
                WakeStatus::Activated => return Ok(()),
                WakeStatus::Starting => retry(deadline, &mut backoff)?,
                status => return Err(io::Error::other(format!("{status:?}"))),
            }
        }
    }
}

fn never_stopped() -> bool {
    false
}

fn retry(deadline: Deadline, backoff: &mut Duration) -> io::Result<()> {
    thread::sleep((*backoff).min(deadline.remaining()?));
    *backoff = (*backoff * 2).min(MAX_BACKOFF);
    Ok(())
}

pub(super) struct Listener {
    pub(super) ready: Ready,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Listener {
    pub(super) fn start(name: &[u16]) -> io::Result<Self> {
        // Creation is synchronous and exclusive. It must complete before the
        // election gate is released or any business resources are opened.
        // Keep the parser limit independent of the transport buffer. The
        // server detects an oversized message and disconnects the client.
        let pipe = local_pipe::create(name, INPUT_QUOTA, REPLY_LEN as u32)?;
        let ready = Ready::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_ready, thread_stop) = (ready.clone(), stop.clone());
        let thread = thread::Builder::new().name("host-activation".into()).spawn(move || {
            listen(pipe.as_raw_handle(), new_id(), &thread_ready, &|| thread_stop.load(Ordering::Acquire));
        })?;
        Ok(Self { ready, stop, thread: Some(thread) })
    }

    pub(super) fn stop(&mut self) {
        let Some(thread) = self.thread.take() else { return };
        self.stop.store(true, Ordering::Release);
        thread.thread().unpark();
        let until = Instant::now() + STOP_BUDGET;
        while !thread.is_finished() {
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                // Fail closed. The token must never be released while an
                // earlier endpoint is live.
                eprintln!("pinfeather: timed out stopping the host activation pipe");
                std::process::exit(1);
            }
            thread::sleep(remaining.min(POLL));
        }
        if thread.join().is_err() {
            eprintln!("pinfeather: host activation listener failed");
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

fn listen(pipe: HANDLE, generation: Id, ready: &Ready, stopped: &impl Fn() -> bool) {
    while !stopped() {
        let available = unsafe { ConnectNamedPipe(pipe, null_mut()) } != 0;
        if !available {
            match code(&io::Error::last_os_error()) {
                ERROR_PIPE_CONNECTED => {
                    let _ = conversation(pipe, generation, ready, stopped);
                    unsafe { DisconnectNamedPipe(pipe) };
                }
                ERROR_NO_DATA => {
                    unsafe { DisconnectNamedPipe(pipe) };
                }
                ERROR_PIPE_LISTENING => thread::park_timeout(POLL),
                error => {
                    eprintln!("pinfeather: host activation listener: Win32 error {error}");
                    return;
                }
            }
        }
    }
}

fn conversation(pipe: HANDLE, generation: Id, ready: &Ready, stopped: &impl Fn() -> bool) -> io::Result<()> {
    let connection = Deadline::after(BUDGET)?;
    write(pipe, &hello(generation))?;
    let mut original = None;
    loop {
        let request = Request::parse(read(pipe, connection, stopped)?, generation)?;
        let identity = (request.id, request.deadline.0);
        if *original.get_or_insert(identity) != identity {
            return Err(invalid());
        }
        let deadline = connection.earlier(request.deadline);
        let status = match ready.get() {
            _ if deadline.remaining().is_err() => WakeStatus::Expired,
            Some(dispatch) => {
                let (reply, result) = mpsc::sync_channel(1);
                let cancelled = Arc::new(AtomicBool::new(false));
                let accepted = dispatch(WakeTicket { deadline, cancelled: cancelled.clone() }, reply);
                let status = if accepted {
                    wait_for_ui(pipe, result, deadline, stopped)
                } else {
                    Ok(WakeStatus::WindowUnavailable)
                };
                cancelled.store(true, Ordering::Release);
                status?
            }
            None => WakeStatus::Starting,
        };
        check_wait(connection, stopped)?;
        write(pipe, &request.reply(status))?;
        if status != WakeStatus::Starting {
            // Keep the server end open until the client consumes its receipt
            // and closes. DisconnectNamedPipe discards any unread data.
            let _ = read::<1>(pipe, deadline, stopped);
            return Ok(());
        }
    }
}

fn wait_for_ui(
    pipe: HANDLE, result: mpsc::Receiver<WakeStatus>, deadline: Deadline, stopped: &impl Fn() -> bool,
) -> io::Result<WakeStatus> {
    loop {
        let pause = check_wait(deadline, stopped)?;
        let mut available = 0;
        if unsafe { PeekNamedPipe(pipe, null_mut(), 0, null_mut(), &mut available, null_mut()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if available != 0 {
            return Err(invalid());
        }
        match result.try_recv() {
            Ok(status) => return Ok(status),
            Err(mpsc::TryRecvError::Disconnected) => return Ok(WakeStatus::WindowUnavailable),
            Err(mpsc::TryRecvError::Empty) => thread::park_timeout(pause),
        }
    }
}

fn check_wait(deadline: Deadline, stopped: &impl Fn() -> bool) -> io::Result<Duration> {
    if stopped() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(deadline.remaining()?.min(POLL))
}

fn read<const N: usize>(pipe: HANDLE, deadline: Deadline, stopped: &impl Fn() -> bool) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    loop {
        let pause = check_wait(deadline, stopped)?;
        let mut length = 0;
        if unsafe { ReadFile(pipe, bytes.as_mut_ptr(), N as u32, &mut length, null_mut()) } != 0 {
            deadline.remaining()?;
            return if length as usize == N { Ok(bytes) } else { Err(invalid()) };
        }
        let error = io::Error::last_os_error();
        if code(&error) != ERROR_NO_DATA {
            return Err(error);
        }
        thread::park_timeout(pause);
    }
}

fn write(pipe: HANDLE, data: &[u8]) -> io::Result<()> {
    let mut written = 0;
    if unsafe { WriteFile(pipe, data.as_ptr(), data.len() as u32, &mut written, null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if written as usize != data.len() {
        return Err(io::Error::new(io::ErrorKind::WriteZero, "activation frame was not written"));
    }
    Ok(())
}

fn code(error: &io::Error) -> u32 {
    error.raw_os_error().unwrap_or_default() as u32
}

#[cfg(test)]
mod tests;
