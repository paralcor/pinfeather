use super::{AwaitHello, CaptureExpectation, EditorPairing, ForegroundWitness, WindowIdentity};
use std::{
    io,
    os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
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

pub(crate) struct ObservedEditor {
    window: WindowIdentity,
    deadline: Instant,
}

impl ObservedEditor {
    pub(crate) fn still_foreground(&self) -> bool {
        Instant::now() < self.deadline && foreground_edge() == Some(self.window)
    }
}

pub(crate) fn observe_editor(
    pairing: &EditorPairing, live: &impl Fn() -> bool,
) -> io::Result<ObservedEditor> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let deadline = Instant::now() + Duration::from_secs(2);
    let window = foreground_edge().ok_or_else(denied)?;
    let attempt = pairing.expect(window, uuid::Uuid::new_v4().simple().to_string(), deadline)
        .ok_or_else(denied)?;
    let still_live = || live() && matches_foreground(window);
    let connection = handoff::Rendezvous::listen(attempt)?.accept_while(&still_live)?;
    connection.observe(&still_live)?;
    Ok(ObservedEditor { window, deadline })
}

fn open_window_process(pid: u32) -> Option<OwnedHandle> {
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

fn matches_foreground(window: WindowIdentity) -> bool {
    let hwnd = window.hwnd as HWND;
    if hwnd.is_null() || window.pid == 0 || window.thread_id == 0 {
        return false;
    }
    let mut pid = 0;
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    thread == window.thread_id && pid == window.pid && unsafe {
        IsWindowVisible(hwnd) != 0 && GetAncestor(hwnd, GA_ROOT) == hwnd &&
        GetWindow(hwnd, GW_OWNER).is_null() && GetForegroundWindow() == hwnd
    }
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

fn creation_time(process: HANDLE) -> Option<u64> {
    let mut created = Default::default();
    let mut exit = Default::default();
    let mut kernel = Default::default();
    let mut user = Default::default();
    let found = unsafe { GetProcessTimes(process, &mut created, &mut exit, &mut kernel, &mut user) };
    (found != 0).then_some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn process_image(process: HANDLE) -> Option<String> {
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    if unsafe { QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len) } == 0 {
        return None;
    }
    String::from_utf16(&path[..len as usize]).ok()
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
