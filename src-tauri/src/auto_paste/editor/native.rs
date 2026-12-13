//! The companion editor uses one authenticated message pipe per captured session.
use super::{
    broker::{windows::{creation_time, foreground::ForegroundWatch, matches_copy_foreground, matches_foreground, open_window_process, process_image}, WindowIdentity},
    pairing::{LaunchPathError, LockedExe, Pair, PairingStatus},
    transport::{control_body, valid_id, MAX_CONTROL_FRAME, VERSION},
    Cancellation, EditorCommit, EditorReply, EditorResult, EditorTarget,
};
use crate::contracts::{compare_windows_paths, normalize_windows_exe_path, MAX_TEXT_FRAME_BYTES};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, ErrorKind},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::{null, null_mut},
    sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_BROKEN_PIPE, ERROR_MORE_DATA, ERROR_NO_DATA, ERROR_PIPE_BUSY,
        ERROR_PIPE_NOT_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT},
    Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, FILE_GENERIC_READ, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA,
        FILE_WRITE_EA, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    },
    System::{
        Pipes::{GetNamedPipeServerProcessId, SetNamedPipeHandleState, PIPE_NOWAIT, PIPE_READMODE_MESSAGE},
        SystemInformation::GetTickCount64,
        Threading::WaitForSingleObject,
    },
    UI::WindowsAndMessaging::{
        GetAncestor, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, GA_ROOT, GUITHREADINFO,
    },
};

pub(crate) const CAPTURE_BUDGET: Duration = Duration::from_millis(500);
const LEASE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(5);
const TEXT_LIMIT: usize = 512;
const PIPE_CLIENT_ACCESS: u32 = FILE_GENERIC_READ | FILE_WRITE_DATA | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES;

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Message<'a> {
    Capture { version: u8, session: &'a str, hwnd: usize, focus_hwnd: usize, lease_ms: u64 },
    HandoffPanel { version: u8, session: &'a str, binding: &'a str, panel_hwnd: usize },
    Start { version: u8, session: &'a str, binding: &'a str, operation_id: &'a str, byte_length: usize, deadline_tick_ms: u64 },
    Chunk { version: u8, session: &'a str, binding: &'a str, operation_id: &'a str, index: u32, text: &'a str },
    Finish { version: u8, session: &'a str, binding: &'a str, operation_id: &'a str },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Reply {
    CaptureResult {
        version: u8, session: String, binding: Option<String>, editor_id: Option<EditorId>,
        result: Readiness, reason: Option<CaptureFailure>,
    },
    HandoffResult { version: u8, session: String, binding: String, result: Readiness },
    Result { version: u8, session: String, binding: String, operation_id: String, result: EditorResult },
}
#[derive(Debug, Deserialize)]
enum EditorId { A, B }
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Readiness { Ready, Refused }
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CaptureFailure { CaptureComposing, CaptureUnavailable, NotFocused, Busy, WindowMismatch }

#[derive(Debug)]
pub(crate) enum CaptureError {
    Io(io::Error),
    Editor(CaptureFailure),
    ChangedSinceDiscovery,
}
impl From<io::Error> for CaptureError {
    fn from(value: io::Error) -> Self { Self::Io(value) }
}
impl CaptureError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::ChangedSinceDiscovery => "changed_since_discovery",
            Self::Editor(CaptureFailure::CaptureComposing) => "capture_composing",
            Self::Editor(CaptureFailure::CaptureUnavailable) => "capture_unavailable",
            Self::Editor(CaptureFailure::NotFocused) => "not_focused",
            Self::Editor(CaptureFailure::Busy) => "busy",
            Self::Editor(CaptureFailure::WindowMismatch) => "window_mismatch",
            Self::Io(error) if error.kind() == ErrorKind::TimedOut => "capture_timeout",
            Self::Io(error) if error.kind() == ErrorKind::PermissionDenied => "capture_identity",
            Self::Io(_) => "capture_pipe_error",
        }
    }
}

fn denied() -> io::Error { ErrorKind::PermissionDenied.into() }
fn invalid() -> io::Error { ErrorKind::InvalidData.into() }
fn interrupted() -> io::Error { ErrorKind::Interrupted.into() }

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let duration = deadline.saturating_duration_since(Instant::now());
    if duration.is_zero() { Err(ErrorKind::TimedOut.into()) } else { Ok(duration) }
}

fn encode(message: &Message<'_>) -> io::Result<Vec<u8>> {
    let limit = if matches!(message, Message::Chunk { .. }) { MAX_TEXT_FRAME_BYTES + 4 } else { MAX_CONTROL_FRAME };
    let mut frame = vec![0; 4];
    serde_json::to_writer(&mut frame, message).map_err(|_| invalid())?;
    if frame.len() > limit { return Err(invalid()); }
    let length = (frame.len() - 4) as u32;
    frame[..4].copy_from_slice(&length.to_le_bytes());
    Ok(frame)
}

fn decode(frame: &[u8]) -> io::Result<Reply> {
    serde_json::from_slice(control_body(frame).ok_or_else(invalid)?).map_err(|_| invalid())
}

pub(crate) struct WindowSample {
    window: WindowIdentity,
    focus: usize,
    process: OwnedHandle,
}

pub(crate) enum ForegroundSample {
    Editor(WindowSample),
    Copy(CopyOrigin),
}

pub(crate) struct CopyOrigin {
    window: WindowIdentity,
    process: OwnedHandle,
}

impl WindowSample {
    pub(crate) fn matches_target(&self, target: &crate::auto_paste::Target) -> bool {
        same_window(self.window, target) && self.focus == target.focus
    }
}
fn same_window(window: WindowIdentity, target: &crate::auto_paste::Target) -> bool {
    window.hwnd == target.window && window.pid == target.pid && window.thread_id == target.tid &&
        window.process_created == target.created
}
impl CopyOrigin {
    pub(crate) fn matches_target(&self, target: &crate::auto_paste::Target) -> bool { same_window(self.window, target) }
    pub(crate) fn still_foreground(&self) -> bool {
        bound_process_matches(self.process.as_raw_handle(), self.window.process_created)
            && matches_copy_foreground(self.window)
    }
}

fn process_alive(process: HANDLE) -> bool {
    unsafe { WaitForSingleObject(process, 0) == WAIT_TIMEOUT }
}

fn bound_process_matches(process: HANDLE, created: u64) -> bool {
    process_alive(process) && creation_time(process) == Some(created)
}

fn process_path(process: HANDLE) -> io::Result<String> {
    let actual = process_image(process).ok_or_else(denied)?;
    normalize_windows_exe_path(&actual).map_err(|_| denied())
}

fn same_path(actual: &str, expected: &str) -> io::Result<bool> {
    compare_windows_paths(actual, expected).map_err(|error| io::Error::new(ErrorKind::PermissionDenied, error.message))
}

fn focus_hwnd(window: WindowIdentity) -> Option<usize> {
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    if unsafe { GetGUIThreadInfo(window.thread_id, &mut info) } == 0 || info.hwndFocus.is_null() ||
        unsafe { GetAncestor(info.hwndFocus, GA_ROOT) } as usize != window.hwnd {
        return None;
    }
    let mut pid = 0;
    let tid = unsafe { GetWindowThreadProcessId(info.hwndFocus, &mut pid) };
    (tid == window.thread_id && pid == window.pid).then_some(info.hwndFocus as usize)
}

fn paired_editor_path(path: &str, expected: &str) -> io::Result<bool> {
    if path == expected { return Ok(true); }
    let leaf = |value: &str| Path::new(value).file_name().and_then(|name| name.to_str()).map(str::to_owned);
    let actual = leaf(path).ok_or_else(denied)?;
    let paired = leaf(expected).ok_or_else(denied)?;
    if same_path(&actual, &paired)? { return Err(denied()); }
    Ok(false)
}

#[test]
fn desktop_routing_requires_the_exact_paired_editor_image() {
    let pair = r"D:\paired\pinfeather-editor.exe";
    assert!(paired_editor_path(pair,pair).unwrap());
    assert!(!paired_editor_path(r"D:\ordinary\code.exe",pair).unwrap());
    assert!(paired_editor_path(r"D:\elsewhere\Pinfeather-Editor.exe",pair).is_err());
}

pub(crate) fn sample_foreground(pair: &Pair, deadline: Instant) -> io::Result<ForegroundSample> {
    let expected = pair.editor.as_str();
    remaining(deadline)?;
    let hwnd = unsafe { GetForegroundWindow() };
    let mut pid = 0;
    let thread_id = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    let process = open_window_process(pid).ok_or_else(denied)?;
    let raw = process.as_raw_handle();
    let process_created = creation_time(raw).filter(|&time| time != 0).ok_or_else(denied)?;
    let window = WindowIdentity { hwnd: hwnd as usize, pid, thread_id, process_created };
    if !process_alive(raw) || !matches_copy_foreground(window) { return Err(denied()); }
    let path = process_path(raw)?;
    if !paired_editor_path(&path, expected)? {
        let origin = CopyOrigin { window, process };
        if !origin.still_foreground() { return Err(denied()); }
        remaining(deadline)?;
        return Ok(ForegroundSample::Copy(origin));
    }
    let focus = focus_hwnd(window).ok_or_else(denied)?;
    if !matches_foreground(window) || !bound_process_matches(raw, process_created) { return Err(denied()); }
    remaining(deadline)?;
    Ok(ForegroundSample::Editor(WindowSample { window, focus, process }))
}

fn connect(sample: &WindowSample, deadline: Instant, live: impl Fn() -> bool) -> io::Result<OwnedHandle> {
    let name = format!(r"\\.\pipe\Pinfeather.NativeEditor.v1.{}", sample.window.pid)
        .encode_utf16().chain([0]).collect::<Vec<_>>();
    let raw = loop {
        remaining(deadline)?;
        if !live() { return Err(interrupted()); }
        let raw = unsafe {
            CreateFileW(name.as_ptr(), PIPE_CLIENT_ACCESS, 0, null(), OPEN_EXISTING,
                        SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, null_mut())
        };
        if raw != INVALID_HANDLE_VALUE { break raw; }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_PIPE_BUSY as i32) { return Err(error); }
        thread::sleep(remaining(deadline)?.min(POLL));
    };
    let pipe = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut pid = 0;
    if unsafe { GetNamedPipeServerProcessId(raw, &mut pid) } == 0 || pid != sample.window.pid ||
        !bound_process_matches(sample.process.as_raw_handle(), sample.window.process_created) {
        return Err(denied());
    }
    let mode = PIPE_READMODE_MESSAGE | PIPE_NOWAIT;
    if unsafe { SetNamedPipeHandleState(raw, &mode, null(), null()) } == 0 { return Err(io::Error::last_os_error()); }
    remaining(deadline)?;
    Ok(pipe)
}

#[cfg(feature = "test-fixtures")]
fn fixture_sample(pid: u32, hwnd: usize, focus: usize) -> io::Result<WindowSample> {
    let process = open_window_process(pid).ok_or_else(denied)?;
    let process_created = creation_time(process.as_raw_handle()).ok_or_else(denied)?;
    Ok(WindowSample {
        window: WindowIdentity { hwnd, pid, thread_id: 0, process_created },
        focus,
        process,
    })
}

#[cfg(feature = "test-fixtures")]
pub fn connect_native_editor_fixture(pid: u32, expected: &str, deadline: Instant) -> io::Result<OwnedHandle> {
    let sample = fixture_sample(pid, 0, 0)?;
    if !same_path(&process_path(sample.process.as_raw_handle())?, expected)? { return Err(denied()); }
    connect(&sample, deadline, || true)
}

#[cfg(feature = "test-fixtures")]
pub fn paste_native_editor_fixture(pid: u32, expected: &str, windows: (usize, usize),
    panel: usize, text: &str, delay: Duration) -> io::Result<EditorResult> {
    let sample = fixture_sample(pid, windows.0, windows.1)?;
    if !same_path(&process_path(sample.process.as_raw_handle())?, expected)? { return Err(denied()); }
    let session = uuid::Uuid::new_v4().simple().to_string();
    let target = NativeEditorTarget::capture_with_foreground(sample, panel, session.clone(),
        Instant::now() + CAPTURE_BUDGET, CaptureForeground::Fixture).map_err(|error| io::Error::other(error.code()))?;
    let cancel = Cancellation::new(Instant::now() + Duration::from_secs(3));
    if !target.handoff(panel) || !target.begin_hide(&cancel) || !target.restore(&cancel) {
        return Err(interrupted());
    }
    let operation_id = uuid::Uuid::new_v4().simple().to_string();
    let reply = target.commit_with_result_read(EditorCommit {
        operation_id: &operation_id, session: &session, text, cancellation: &cancel,
    }, || thread::sleep(delay)).ok_or_else(interrupted)?;
    if reply.operation_id != operation_id { return Err(invalid()); }
    Ok(reply.result)
}

#[derive(Default)]
struct Pipe {
    inner: Mutex<Option<OwnedHandle>>,
    cancelled: AtomicBool,
}
impl Pipe {
    fn close(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    fn install(&self, handle: OwnedHandle) -> io::Result<()> {
        let mut slot = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancelled.load(Ordering::Acquire) { return Err(interrupted()); }
        *slot = Some(handle);
        Ok(())
    }

    fn with<T>(&self, call: impl FnOnce(HANDLE) -> io::Result<T>) -> io::Result<T> {
        let slot = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancelled.load(Ordering::Acquire) { return Err(interrupted()); }
        call(slot.as_ref().ok_or_else(interrupted)?.as_raw_handle())
    }

    fn read(&self, deadline: Instant, live: &impl Fn() -> bool) -> io::Result<Reply> {
        let mut frame = Vec::new();
        loop {
            remaining(deadline)?;
            if !live() { return Err(interrupted()); }
            let mut bytes = [0; 256];
            let (count, more) = self.with(|handle| {
                let mut count = 0;
                let ok = unsafe { ReadFile(handle, bytes.as_mut_ptr(), bytes.len() as u32, &mut count, null_mut()) };
                if ok != 0 {
                    return if count == 0 { Err(ErrorKind::UnexpectedEof.into()) } else { Ok((count as usize, false)) };
                }
                let error = io::Error::last_os_error();
                match error.raw_os_error().map(|code| code as u32) {
                    Some(ERROR_MORE_DATA) => Ok((count as usize, true)),
                    Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED) => Err(ErrorKind::BrokenPipe.into()),
                    _ => Err(error),
                }
            }).or_else(|error| {
                if error.raw_os_error() != Some(ERROR_NO_DATA as i32) { return Err(error); }
                thread::sleep(remaining(deadline)?.min(POLL));
                Ok((0, true))
            })?;
            if frame.len() + count > MAX_CONTROL_FRAME || (more && frame.len() + count >= MAX_CONTROL_FRAME) {
                return Err(invalid());
            }
            frame.extend_from_slice(bytes.get(..count).ok_or_else(invalid)?);
            if !more {
                remaining(deadline)?;
                if !live() { return Err(interrupted()); }
                return decode(&frame);
            }
        }
    }

    fn write(&self, message: &Message<'_>, deadline: Instant, live: &impl Fn() -> bool) -> io::Result<()> {
        let frame = encode(message)?;
        loop {
            remaining(deadline)?;
            if !live() { return Err(interrupted()); }
            let result = self.with(|handle| {
                // Recheck the deadline under the lock before each message, especially finish.
                remaining(deadline)?;
                let mut count = 0;
                let ok = unsafe { WriteFile(handle, frame.as_ptr(), frame.len() as u32, &mut count, null_mut()) };
                if ok == 0 { return Err(io::Error::last_os_error()); }
                if count == 0 { return Err(ErrorKind::WriteZero.into()); }
                if count as usize != frame.len() { return Err(invalid()); }
                Ok(())
            });
            if result.as_ref().is_err_and(|error| error.kind() == ErrorKind::WriteZero) {
                thread::sleep(remaining(deadline)?.min(POLL));
                continue;
            }
            return result;
        }
    }
}

#[derive(PartialEq, Eq)]
enum State { Captured, HandedOff, Committing, Done }

enum CaptureForeground {
    Desktop,
    #[cfg(feature = "test-fixtures")]
    Fixture,
}

pub(crate) struct NativeEditorTarget {
    original: WindowSample,
    panel: usize,
    pipe: Arc<Pipe>,
    watch: Option<ForegroundWatch>, // Missing only in the hidden IPC fixture.
    session: String,
    binding: String,
    expiry: Instant,
    io_gate: Mutex<()>,
    state: Mutex<State>,
}

impl NativeEditorTarget {
    #[cfg(test)]
    pub(crate) fn fixture() -> Arc<Self> {
        let pid = std::process::id();
        let process = open_window_process(pid).unwrap();
        let window = WindowIdentity { hwnd: 1, pid, thread_id: 1,
            process_created: creation_time(process.as_raw_handle()).unwrap() };
        Arc::new(Self {
            original: WindowSample { window, focus: 3, process },
            panel: 2,
            pipe: Arc::default(),
            watch: Some(ForegroundWatch::fixture(1, 2)),
            session: "a".repeat(32),
            binding: "b".repeat(32),
            expiry: Instant::now() + LEASE,
            io_gate: Mutex::new(()),
            state: Mutex::new(State::Captured),
        })
    }

    pub(crate) fn capture(original: WindowSample, pair: &Pair, panel: usize,
        session: String, deadline: Instant) -> Result<Arc<Self>, CaptureError> {
        remaining(deadline)?;
        let _image = lock_capture_image(pair, original.process.as_raw_handle())?;
        Self::capture_with_foreground(original, panel, session, deadline, CaptureForeground::Desktop)
    }

    fn capture_with_foreground(original: WindowSample, panel: usize,
        session: String, deadline: Instant, foreground: CaptureForeground) -> Result<Arc<Self>, CaptureError> {
        if !valid_id(&session) {
            return Err(denied().into());
        }
        let expiry = Instant::now() + LEASE;
        let pipe = Arc::new(Pipe::default());
        let watch = match foreground {
            CaptureForeground::Desktop => {
                let watched_pipe = pipe.clone();
                Some(ForegroundWatch::start(original.window.hwnd, panel, expiry, deadline, move || watched_pipe.close())?)
            }
            #[cfg(feature = "test-fixtures")]
            CaptureForeground::Fixture => None,
        };
        let live = || process_alive(original.process.as_raw_handle()) && watch.as_ref().is_none_or(|watch|
            watch.before_panel() && original.focus_is_current());
        let result = (|| -> Result<String, CaptureError> {
            pipe.install(connect(&original, deadline, &live)?)?;
            pipe.write(&Message::Capture { version: VERSION, session: &session, hwnd: original.window.hwnd,
                focus_hwnd: original.focus, lease_ms: LEASE.as_millis() as u64 }, deadline, &live)?;
            let binding = match pipe.read(deadline, &live)? {
                Reply::CaptureResult { version: VERSION, session: received, binding: Some(binding),
                    editor_id: Some(_), result: Readiness::Ready, reason: None }
                    if received == session && valid_id(&binding) => binding,
                Reply::CaptureResult { version: VERSION, session: received, binding: None, result: Readiness::Refused,
                    reason: Some(reason), .. } if received == session => return Err(CaptureError::Editor(reason)),
                _ => return Err(invalid().into()),
            };
            if !watch.as_ref().is_none_or(|watch| watch.drain(deadline)) || !live() {
                return Err(interrupted().into());
            }
            Ok(binding)
        })();
        let binding = result.inspect_err(|_| pipe.close())?;
        Ok(Arc::new(Self { original, panel, pipe, watch, session, binding, expiry,
            io_gate: Mutex::new(()), state: Mutex::new(State::Captured) }))
    }

    fn live(&self) -> bool {
        Instant::now() < self.expiry && !self.pipe.cancelled.load(Ordering::Acquire) &&
            self.watch.as_ref().is_none_or(|watch| watch.rejection().is_none()) &&
            process_alive(self.original.process.as_raw_handle())
    }

    pub(crate) fn before_panel(&self) -> bool {
        self.live() && self.watch.as_ref().is_none_or(|watch| watch.before_panel() && self.original.focus_is_current())
    }

    pub(crate) fn captured(&self) -> bool {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) == State::Captured
    }

    #[cfg(test)]
    pub(crate) fn fixture_revoked(&self) -> bool {
        self.pipe.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn panel_foreground(&self) -> bool {
        self.live() && self.watch.as_ref().is_none_or(|watch| watch.panel() && foreground() == self.panel)
    }

    pub(crate) fn handoff(&self, panel: usize) -> bool {
        let _gate = self.io_gate.lock().unwrap_or_else(|e| e.into_inner());
        if !self.captured() || panel != self.panel || !self.before_panel() { return false; }
        let deadline = self.expiry.min(Instant::now() + CAPTURE_BUDGET);
        let live = || self.live();
        let message = Message::HandoffPanel { version: VERSION, session: &self.session,
            binding: &self.binding, panel_hwnd: panel };
        let passed = self.pipe.write(&message, deadline, &live).is_ok() &&
            matches!(self.pipe.read(deadline, &live),
                Ok(Reply::HandoffResult { version: VERSION, session, binding, result: Readiness::Ready })
                    if session == self.session && binding == self.binding) &&
            self.watch.as_ref().is_none_or(|watch| watch.drain_panel(deadline)) && self.panel_foreground();
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = if passed { State::HandedOff } else { State::Done };
        if !passed { self.revoke(); }
        passed
    }

    fn returned(&self) -> bool {
        self.live() && self.watch.as_ref().is_none_or(|watch| watch.returned() && self.original.focus_is_current())
    }

    fn transmit(&self, request: &EditorCommit<'_>, deadline: Instant, live: &impl Fn() -> bool,
        before_result: impl FnOnce()) -> Option<EditorResult> {
        // Translate the remaining host budget into the same local clock used by the editor.
        let tick = unsafe { GetTickCount64() };
        let deadline_tick_ms = tick + deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
        let (version, session, binding, operation_id) =
            (VERSION, self.session.as_str(), self.binding.as_str(), request.operation_id);
        let start = Message::Start { version, session, binding, operation_id,
            byte_length: request.text.len(), deadline_tick_ms };
        let chunk = Message::Chunk { version, session, binding, operation_id, index: 0, text: request.text };
        let finish = Message::Finish { version, session, binding, operation_id };
        if [&start, &chunk, &finish].into_iter().any(|message| self.pipe.write(message, deadline, live).is_err()) {
            return Some(EditorResult::Refused);
        }
        before_result();
        match self.pipe.read(deadline, live) {
            Ok(Reply::Result { version: VERSION, session, binding, operation_id, result })
                if session == self.session && binding == self.binding && operation_id == request.operation_id &&
                    result != EditorResult::Unknown => Some(result),
            _ => None,
        }
    }

    fn commit_with_result_read(&self, request: EditorCommit<'_>, before_result: impl FnOnce()) -> Option<EditorReply> {
        let reply = |result| Some(EditorReply { operation_id: request.operation_id.to_owned(), result });
        let _gate = self.io_gate.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if *state != State::HandedOff || request.session != self.session ||
                !valid_id(request.operation_id) || !valid_payload(request.text) {
                return reply(EditorResult::Refused);
            }
            *state = State::Committing;
        }
        let deadline = self.expiry.min(request.cancellation.deadline());
        let live = || self.returned() && request.cancellation.valid();
        let result = self.transmit(&request, deadline, &live, before_result);
        self.revoke();
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = State::Done;
        result.and_then(reply)
    }
}

pub(super) fn lock_capture_image(pair: &Pair, process: HANDLE) -> Result<LockedExe, CaptureError> {
    pair.lock_process_image(process).map_err(|error| match error {
        LaunchPathError::ChangedSinceDiscovery => CaptureError::ChangedSinceDiscovery,
        LaunchPathError::Unavailable(PairingStatus::Busy) => CaptureError::Editor(CaptureFailure::Busy),
        LaunchPathError::Unavailable(_) => denied().into(),
    })
}

impl WindowSample {
    fn focus_is_current(&self) -> bool {
        matches_foreground(self.window) && focus_hwnd(self.window) == Some(self.focus)
    }
}

impl Drop for NativeEditorTarget {
    fn drop(&mut self) { self.revoke(); }
}

fn foreground() -> usize { (unsafe { GetForegroundWindow() }) as usize }

pub(super) fn valid_payload(text: &str) -> bool {
    !text.is_empty() && !text.bytes().any(|byte| byte < 0x20) && text.encode_utf16().count() <= TEXT_LIMIT
}

impl EditorTarget for NativeEditorTarget {
    fn begin_hide(&self, cancel: &Cancellation) -> bool {
        cancel.valid() && self.panel_foreground() &&
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) == State::HandedOff &&
            self.watch.as_ref().is_none_or(|watch| watch.begin_hide(foreground()).is_ok())
    }

    fn restore(&self, cancel: &Cancellation) -> bool {
        let deadline = cancel.deadline().min(self.expiry);
        while cancel.valid() && self.live() {
            if self.returned() {
                return self.watch.as_ref().is_none_or(|watch| watch.drain(deadline)) && self.returned() && cancel.valid();
            }
            let Ok(remaining) = remaining(deadline) else { break; };
            thread::sleep(remaining.min(POLL));
        }
        false
    }

    fn commit(&self, request: EditorCommit<'_>) -> Option<EditorReply> {
        self.commit_with_result_read(request, || {})
    }

    fn revoke(&self) {
        self.pipe.close();
        if let Some(watch) = &self.watch { watch.request_stop(); }
    }

    fn stop_until(&self, deadline: Instant) -> bool {
        self.revoke();
        self.watch.as_ref().is_none_or(|watch| watch.stop_until(deadline))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{atomic::AtomicUsize, mpsc};
    use windows_sys::Win32::{
        Storage::FileSystem::PIPE_ACCESS_DUPLEX,
        System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE},
    };

    fn test_pipe() -> (OwnedHandle, OwnedHandle) {
        let name = format!(r"\\.\pipe\Pinfeather.NativeEditor.Test.{}", uuid::Uuid::new_v4())
            .encode_utf16().chain([0]).collect::<Vec<_>>();
        let server = unsafe {
            CreateNamedPipeW(name.as_ptr(), PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1, 4096, 1024, 0, null())
        };
        assert_ne!(server, INVALID_HANDLE_VALUE);
        let server = unsafe { OwnedHandle::from_raw_handle(server) };
        let client = unsafe {
            CreateFileW(name.as_ptr(), PIPE_CLIENT_ACCESS, 0, null(), OPEN_EXISTING,
                        SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, null_mut())
        };
        assert_ne!(client, INVALID_HANDLE_VALUE);
        let client = unsafe { OwnedHandle::from_raw_handle(client) };
        let mode = PIPE_READMODE_MESSAGE | PIPE_NOWAIT;
        assert_ne!(unsafe { SetNamedPipeHandleState(client.as_raw_handle(), &mode, null(), null()) }, 0);
        // CreateFile can connect before the listening call.
        unsafe { ConnectNamedPipe(server.as_raw_handle(), null_mut()); }
        (server, client)
    }

    fn write_raw(handle: &OwnedHandle, bytes: &[u8]) -> usize {
        let mut count = 0;
        assert_ne!(unsafe { WriteFile(handle.as_raw_handle(), bytes.as_ptr(), bytes.len() as u32, &mut count, null_mut()) }, 0);
        count as usize
    }

    fn read_raw(handle: &OwnedHandle) -> Vec<u8> {
        let mut bytes = vec![0; MAX_CONTROL_FRAME];
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let mut count = 0;
            if unsafe { ReadFile(handle.as_raw_handle(), bytes.as_mut_ptr(), bytes.len() as u32, &mut count, null_mut()) } != 0 {
                bytes.truncate(count as usize);
                return bytes;
            }
            assert_eq!(io::Error::last_os_error().raw_os_error(), Some(ERROR_NO_DATA as i32));
            assert!(Instant::now() < deadline);
            thread::sleep(POLL);
        }
    }

    #[test]
    fn native_frames_are_message_bounded_and_reject_extra_reply_fields() {
        let session = "a".repeat(32);
        let binding = "b".repeat(32);
        let operation = "c".repeat(32);
        let frame = encode(&Message::Chunk { version: VERSION, session: &session, binding: &binding,
            operation_id: &operation, index: 0, text: "汉字🪶" }).unwrap();
        assert_eq!(u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize, frame.len() - 4);
        assert!(std::str::from_utf8(&frame[4..]).unwrap().contains("汉字🪶"));

        let response = format!(r#"{{"version":1,"kind":"handoff_result","session":"{session}","binding":"{binding}","result":"ready"}}"#);
        let response = response.replace(r#""result":"ready""#, r#""result":"ready","extra":true"#);
        let frame = [(response.len() as u32).to_le_bytes().as_slice(), response.as_bytes()].concat();
        assert!(decode(&frame).is_err());
    }

    #[test]
    fn payload_preflight_counts_utf16_and_checks_c0() {
        assert!(valid_payload(&"🪶".repeat(256)));
        assert!(!valid_payload(&("🪶".repeat(256) + "x")));
        for text in ["", "\r", "\n", "\t", "\0"] { assert!(!valid_payload(text)); }
    }

    #[test]
    fn pipe_assembles_a_fragmented_reply_after_an_empty_poll() {
        let (server, client) = test_pipe();
        let pipe = Pipe::default();
        pipe.install(client).unwrap();
        let body = format!(r#"{{"version":1,"kind":"handoff_result","session":"{}","binding":"{}","result":"ready"}}{}"#,
            "a".repeat(32), "b".repeat(32), " ".repeat(300));
        let frame = [(body.len() as u32).to_le_bytes().as_slice(), body.as_bytes()].concat();
        assert!(frame.len() > 256 && frame.len() < MAX_CONTROL_FRAME);
        let polls = AtomicUsize::new(0);
        let live = || {
            if polls.fetch_add(1, Ordering::Relaxed) == 1 {
                assert_eq!(write_raw(&server, &frame), frame.len());
            }
            true
        };
        let reply = pipe.read(Instant::now() + Duration::from_secs(1), &live).unwrap();
        assert!(matches!(reply, Reply::HandoffResult { result: Readiness::Ready, .. }));
        assert!(polls.load(Ordering::Relaxed) >= 4);
        drop(server);
        assert_eq!(pipe.read(Instant::now() + Duration::from_secs(1), &|| true).unwrap_err().kind(), ErrorKind::BrokenPipe);
    }

    #[test]
    fn zero_write_retries_the_entire_message() {
        let (server, client) = test_pipe();
        let session = "a".repeat(32);
        let message = Message::Capture { version: VERSION, session: &session, hwnd: 1, focus_hwnd: 2, lease_ms: 15000 };
        let expected = encode(&message).unwrap();
        let mut filled = 0;
        for _ in 0..128 {
            let count = write_raw(&client, &expected);
            if count == 0 { break; }
            assert_eq!(count, expected.len());
            filled += 1;
        }
        assert!((1..128).contains(&filled), "test pipe never filled");
        let pipe = Pipe::default();
        pipe.install(client).unwrap();
        let polls = AtomicUsize::new(0);
        let live = || {
            if polls.fetch_add(1, Ordering::Relaxed) == 1 {
                for _ in 0..filled { assert_eq!(read_raw(&server), expected); }
            }
            true
        };
        pipe.write(&message, Instant::now() + Duration::from_secs(1), &live).unwrap();
        assert_eq!(polls.load(Ordering::Relaxed), 2);
        assert_eq!(read_raw(&server), expected);
    }

    #[test]
    fn revocation_cannot_close_a_handle_during_an_in_flight_call() {
        let (server, client) = test_pipe();
        let pipe = Arc::new(Pipe::default());
        pipe.install(client).unwrap();
        let (entered, call_entered) = mpsc::channel();
        let (check, requested) = mpsc::channel();
        let call = pipe.clone();
        let io = thread::spawn(move || call.with(|handle| {
            entered.send(()).unwrap();
            requested.recv_timeout(Duration::from_secs(1)).unwrap();
            let mut pid = 0;
            assert_ne!(unsafe { GetNamedPipeServerProcessId(handle, &mut pid) }, 0);
            assert_eq!(pid, std::process::id());
            Ok(())
        }));
        call_entered.recv_timeout(Duration::from_secs(1)).unwrap();
        let revoker = pipe.clone();
        let revoke = thread::spawn(move || revoker.close());
        let due = Instant::now() + Duration::from_secs(1);
        while !pipe.cancelled.load(Ordering::Acquire) { assert!(Instant::now() < due); thread::yield_now(); }
        check.send(()).unwrap();
        io.join().unwrap().unwrap();
        revoke.join().unwrap();
        assert!(pipe.inner.lock().unwrap().is_none());
        drop(server);
    }

    #[test]
    fn disconnect_before_finish_is_refused_after_finish_is_unknown() {
        let id = "c".repeat(32);
        let deadline = Instant::now() + Duration::from_secs(2);
        let cancel = Cancellation::new(deadline);
        let target = NativeEditorTarget::fixture();
        let request = EditorCommit { operation_id: &id, session: &target.session, text: "text", cancellation: &cancel };
        assert_eq!(target.transmit(&request, deadline, &|| true, || {}), Some(EditorResult::Refused));

        let (server, client) = test_pipe();
        target.pipe.install(client).unwrap();
        let peer = thread::spawn(move || {
            for kind in ["start", "chunk", "finish"] {
                let bytes = read_raw(&server);
                let message: serde_json::Value = serde_json::from_slice(&bytes[4..]).unwrap();
                assert_eq!(message["kind"], kind);
            }
        });
        assert_eq!(target.transmit(&request, deadline, &|| true, || {}), None);
        peer.join().unwrap();
    }
}
