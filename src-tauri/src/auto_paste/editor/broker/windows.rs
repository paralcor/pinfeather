use super::{AwaitHello, CaptureExpectation, EditorPairing, ForegroundWitness, WindowIdentity};
use std::{
    io,
    os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, HWND, LPARAM, WAIT_TIMEOUT},
    System::{
        Pipes::GetNamedPipeServerProcessId,
        Threading::{
            GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        },
    },
    UI::WindowsAndMessaging::{
        EnumWindows, GetAncestor, GetForegroundWindow, GetWindow, GetWindowThreadProcessId,
        IsWindowVisible, GA_ROOT, GW_OWNER,
    },
};

pub(crate) mod handoff;
pub(in crate::auto_paste::editor) mod foreground;

use foreground::ForegroundWatch;

#[derive(Debug)]
pub(crate) struct ReturnFailure {
    stage: &'static str,
    kind: io::ErrorKind,
}

impl ReturnFailure {
    pub(crate) fn new(stage: &'static str, kind: io::ErrorKind) -> Self {
        Self { stage, kind }
    }

    fn refused(stage: &'static str) -> Self {
        Self::new(stage, io::ErrorKind::PermissionDenied)
    }

    pub(crate) fn report(result: Result<(), Self>) {
        let status = match result {
            Ok(()) => "ready",
            Err(failure) => {
                eprintln!("pinfeather editor return detail v1: {} {:?}", failure.stage, failure.kind);
                if failure.kind == io::ErrorKind::TimedOut { "timed_out" } else { "refused" }
            }
        };
        eprintln!("pinfeather editor return v1: {status}");
    }
}

pub(crate) struct ObservedEditor {
    window: WindowIdentity,
    deadline: Instant,
    watch: ForegroundWatch,
    browser: Arc<Mutex<Option<handoff::BrowserObservation>>>,
}

impl Drop for ObservedEditor {
    fn drop(&mut self) {
        self.browser.lock().unwrap_or_else(|error| error.into_inner()).take();
    }
}

impl ObservedEditor {
    #[cfg(test)]
    pub(crate) fn expired_fixture() -> Self {
        Self {
            window: WindowIdentity { hwnd: 1, pid: 1, thread_id: 1, process_created: 1 },
            deadline: Instant::now(),
            watch: ForegroundWatch::fixture(1, 2),
            browser: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn still_foreground(&self) -> bool {
        Instant::now() < self.deadline && self.watch.before_panel() && foreground_edge() == Some(self.window)
    }

    pub(crate) fn begin_hide(&self) -> Result<(), ReturnFailure> {
        if Instant::now() >= self.deadline {
            return Err(ReturnFailure::refused("hide_lease_expired"));
        }
        self.watch.begin_hide(unsafe { GetForegroundWindow() } as usize)
            .map_err(ReturnFailure::refused)
    }

    pub(crate) fn verify_return(self, live: &impl Fn() -> bool) -> Result<(), ReturnFailure> {
        let deadline = self.deadline.min(Instant::now() + Duration::from_secs(2));
        while !self.watch.returned() || !matches_foreground(self.window) {
            if !live() {
                return Err(ReturnFailure::new("panel_session_changed", io::ErrorKind::Interrupted));
            }
            if let Some(reason) = self.watch.rejection() {
                return Err(ReturnFailure::new(reason, io::ErrorKind::Interrupted));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ReturnFailure::new("foreground_return_wait", io::ErrorKind::TimedOut));
            }
            thread::sleep(remaining.min(Duration::from_millis(10)));
        }
        if !self.watch.drain_return(deadline) {
            return Err(ReturnFailure::refused(self.watch.rejection().unwrap_or("before_request_foreground_unconfirmed")));
        }
        if !live() { return Err(ReturnFailure::refused("panel_session_changed")); }
        if foreground_edge() != Some(self.window) {
            return Err(ReturnFailure::refused("before_request_window_identity"));
        }
        let browser = self.browser.lock().unwrap_or_else(|error| error.into_inner()).take()
            .ok_or_else(|| ReturnFailure::new("browser_connection_unavailable", io::ErrorKind::Interrupted))?;
        browser.verify_return(deadline, &|| live() && self.watch.returned() && matches_foreground(self.window))?;
        if !self.watch.drain_return(deadline) {
            return Err(ReturnFailure::refused(self.watch.rejection().unwrap_or("after_reply_foreground_unconfirmed")));
        }
        if !live() { return Err(ReturnFailure::refused("panel_session_changed")); }
        if foreground_edge() != Some(self.window) {
            return Err(ReturnFailure::refused("after_reply_window_identity"));
        }
        if Instant::now() >= deadline {
            return Err(ReturnFailure::refused("after_reply_deadline_expired"));
        }
        Ok(())
    }
}

pub(crate) fn observe_editor(
    pairing: &EditorPairing, panel: usize, live: &impl Fn() -> bool,
) -> io::Result<ObservedEditor> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let started = Instant::now();
    let capture_deadline = started + Duration::from_secs(2);
    let deadline = started + handoff::OBSERVATION_LEASE;
    let window = foreground_edge().ok_or_else(denied)?;
    let attempt = pairing.expect(window, uuid::Uuid::new_v4().simple().to_string(), deadline)
        .ok_or_else(denied)?;
    let browser = Arc::new(Mutex::new(None));
    let owned = browser.clone();
    let watch = ForegroundWatch::start(window.hwnd, panel, deadline, capture_deadline, move || {
        owned.lock().unwrap_or_else(|error| error.into_inner()).take();
    })?;
    let still_live = || live() && watch.before_panel() && matches_foreground(window) && Instant::now() < capture_deadline;
    let connection = handoff::Rendezvous::listen(attempt)?.accept_while(&still_live)?;
    let observed = connection.observe(capture_deadline, &still_live)?;
    *browser.lock().unwrap_or_else(|error| error.into_inner()) = Some(observed);
    let editor = ObservedEditor { window, deadline, watch, browser };
    editor.still_foreground().then_some(editor).ok_or_else(denied)
}

pub(in crate::auto_paste::editor) fn open_window_process(pid: u32) -> Option<OwnedHandle> {
    if pid == 0 {
        return None;
    }
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid) };
    (!raw.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn foreground_edge() -> Option<WindowIdentity> {
    let hwnd = unsafe { GetForegroundWindow() };
    let mut pid = 0;
    let thread_id = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    let process = open_window_process(pid)?;
    let raw = process.as_raw_handle();
    let window = WindowIdentity { hwnd: hwnd as usize, pid, thread_id, process_created: creation_time(raw)? };
    (approved_edge_image(raw) && unsafe { WaitForSingleObject(raw, 0) == WAIT_TIMEOUT }
        && matches_foreground(window)).then_some(window)
}

pub(in crate::auto_paste::editor) fn matches_foreground(window: WindowIdentity) -> bool {
    foreground_window_matches(window, false)
}

pub(in crate::auto_paste::editor) fn matches_copy_foreground(window: WindowIdentity) -> bool {
    foreground_window_matches(window, true)
}

fn foreground_window_matches(window: WindowIdentity, allow_owned: bool) -> bool {
    let hwnd = window.hwnd as HWND;
    if hwnd.is_null() || window.pid == 0 || window.thread_id == 0 {
        return false;
    }
    let mut pid = 0;
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    thread == window.thread_id && pid == window.pid && unsafe {
        eligible_foreground_shape(hwnd, GetAncestor(hwnd, GA_ROOT), IsWindowVisible(hwnd) != 0,
            GetWindow(hwnd, GW_OWNER), GetForegroundWindow(), allow_owned)
    }
}

fn eligible_foreground_shape(hwnd: HWND, root: HWND, visible: bool, owner: HWND, foreground: HWND, allow_owned: bool) -> bool {
    visible && root == hwnd && foreground == hwnd && (allow_owned || owner.is_null())
}

#[cfg(test)]
#[test]
fn foreground_shape_allows_owned_dialog_only_on_the_copy_route() {
    let dialog = 1 as HWND;
    let owner = 2 as HWND;
    assert!(eligible_foreground_shape(dialog, dialog, true, owner, dialog, true));
    assert!(!eligible_foreground_shape(dialog, dialog, true, owner, dialog, false));
    assert!(!eligible_foreground_shape(dialog, dialog, true, owner, owner, true));
    assert!(!eligible_foreground_shape(dialog, dialog, false, owner, dialog, true));
    assert!(!eligible_foreground_shape(dialog, owner, true, owner, dialog, true));
}

pub(crate) fn arm<'a>(
    expected: CaptureExpectation,
    launch_args: &[String],
    stdin: BorrowedHandle<'a>,
    stdout: BorrowedHandle<'a>,
) -> Option<AwaitHello<EdgeWindow<'a>>> {
    if Instant::now() >= expected.deadline || !expected.matches_launch(launch_args) ||
        browser_pipe_pid(stdin, stdout) != Some(expected.window.pid) {
        return None;
    }
    let witness = EdgeWindow::pin(expected.window, stdin, stdout)?;
    Some(AwaitHello { expected, witness })
}

pub(crate) struct EdgeWindow<'a> {
    target: WindowIdentity,
    process: OwnedHandle,
    stdin: BorrowedHandle<'a>,
    stdout: BorrowedHandle<'a>,
}

impl<'a> EdgeWindow<'a> {
    fn pin(target: WindowIdentity, stdin: BorrowedHandle<'a>, stdout: BorrowedHandle<'a>) -> Option<Self> {
        let process = open_window_process(target.pid)?;
        let raw = process.as_raw_handle();
        if creation_time(raw)? != target.process_created || !approved_edge_image(raw) {
            return None;
        }
        Some(Self { target, process, stdin, stdout })
    }

    fn matches_foreground(&self) -> bool {
        matches_foreground(self.target)
            && unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }
}

impl ForegroundWitness for EdgeWindow<'_> {
    fn confirms_foreground(&self) -> bool {
        if browser_pipe_pid(self.stdin, self.stdout) != Some(self.target.pid) || !self.matches_foreground() {
            return false;
        }
        let mut windows = EdgeWindows { target: self.target, saw_target: false };
        // EnumWindows calls back synchronously with the same pointer.
        let complete = unsafe { EnumWindows(Some(check_edge_window), (&mut windows as *mut EdgeWindows) as LPARAM) };
        complete != 0 && windows.saw_target && self.matches_foreground()
    }
}

fn browser_pipe_pid(stdin: BorrowedHandle<'_>, stdout: BorrowedHandle<'_>) -> Option<u32> {
    if stdin.as_raw_handle() == stdout.as_raw_handle() {
        return None;
    }
    let stdin_pid = pipe_server_pid(stdin)?;
    (pipe_server_pid(stdout) == Some(stdin_pid)).then_some(stdin_pid)
}

fn pipe_server_pid(pipe: BorrowedHandle<'_>) -> Option<u32> {
    let mut pid = 0;
    let found = unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) };
    (found != 0 && pid != 0).then_some(pid)
}

pub(in crate::auto_paste::editor) fn creation_time(process: HANDLE) -> Option<u64> {
    let mut created = Default::default();
    let mut exit = Default::default();
    let mut kernel = Default::default();
    let mut user = Default::default();
    let found = unsafe { GetProcessTimes(process, &mut created, &mut exit, &mut kernel, &mut user) };
    (found != 0).then_some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

pub(in crate::auto_paste::editor) fn process_image(process: HANDLE) -> Option<String> {
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    if unsafe { QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len) } == 0 {
        return None;
    }
    String::from_utf16(&path[..len as usize]).ok()
}

pub(in crate::auto_paste::editor) fn process_matches_image(process: HANDLE, expected: &str) -> bool {
    let live = || unsafe { WaitForSingleObject(process, 0) == WAIT_TIMEOUT };
    live() && process_image(process).is_some_and(|path| {
        let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
        super::super::pairing::uppercase_drive(path) == expected
    }) && live()
}

fn approved_edge_image(process: HANDLE) -> bool {
    process_image(process).is_some_and(|path| {
        [
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        ].iter().any(|approved| path.eq_ignore_ascii_case(approved))
    })
}

struct EdgeWindows {
    target: WindowIdentity,
    saw_target: bool,
}

unsafe extern "system" fn check_edge_window(hwnd: HWND, context: LPARAM) -> i32 {
    let windows = unsafe { &mut *(context as *mut EdgeWindows) };
    let mut pid = 0;
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid != windows.target.pid || unsafe { IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() } {
        return 1;
    }
    if hwnd as usize != windows.target.hwnd || thread != windows.target.thread_id {
        return 0;
    }
    windows.saw_target = true;
    1
}
