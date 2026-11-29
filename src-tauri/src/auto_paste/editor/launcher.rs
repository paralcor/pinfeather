use super::{
    broker::windows::{open_window_process, process_matches_image},
    pairing::{wide_z, LaunchPathError, Pair, Pairing, PairingStatus},
};
use crate::residency::Residency;
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
    ptr::null,
    sync::{Arc, Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        CreateProcessW, GetExitCodeProcess, ResumeThread, TerminateProcess, WaitForSingleObject,
        CREATE_SUSPENDED, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW,
    },
    UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetForegroundWindow, GetPropW, GetWindow, GetWindowThreadProcessId,
        IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindowAsync, GW_OWNER, SW_RESTORE,
    },
};

const READY_PROPERTY: *const u16 = windows_sys::core::w!("Pinfeather.PairReady");
const WINDOW_CLASS: &str = "PinfeatherNativeEditor";
const STARTUP_BUDGET: Duration = Duration::from_secs(3);
const FOCUS_BUDGET: Duration = Duration::from_millis(200);
const POLL: Duration = Duration::from_millis(20);
const HANDED_OFF: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum OpenResult {
    Focused,
    AlreadyOpenUnfocused,
    StartingNotReady,
    Conflict,
    Busy,
    ChangedSinceDiscovery,
    Stopped,
    StartFailed,
    Unavailable { reason: PairingStatus },
    PathUnavailable { reason: PairingStatus },
}

#[derive(serde::Serialize)]
pub(crate) struct NativeEditorState {
    status: PairingStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    window: Option<WindowState>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum WindowState {
    NotFound,
    Ready,
    Conflict,
    Unknown,
}

#[derive(Default)]
struct Flight {
    result: Mutex<Option<OpenResult>>,
    completed: Condvar,
}

#[derive(Default)]
struct Admission {
    sealed: bool,
    flight: Option<Arc<Flight>>,
}

pub(crate) struct NativeEditorLauncher {
    pairing: Pairing,
    admission: Mutex<Admission>,
}

impl NativeEditorLauncher {
    pub(crate) fn new(pairing: Pairing) -> Self {
        Self { pairing, admission: Mutex::default() }
    }

    pub(crate) fn seal(&self) {
        self.admission.lock().unwrap_or_else(|error| error.into_inner()).sealed = true;
    }

    pub(crate) fn sealed(&self) -> bool {
        self.admission.lock().unwrap_or_else(|error| error.into_inner()).sealed
    }

    pub(crate) fn state(&self) -> NativeEditorState {
        let window = self.pairing.pair().map(|pair| match ready_window(pair) {
            SearchResult::None => WindowState::NotFound,
            SearchResult::Unique(window) => match pair.lock_process_image(window.process.as_raw_handle()) {
                Ok(_) => WindowState::Ready,
                Err(_) => WindowState::Unknown,
            },
            SearchResult::Conflict => WindowState::Conflict,
            SearchResult::Failed => WindowState::Unknown,
        });
        NativeEditorState { status: self.pairing.status(), window }
    }

    pub(crate) fn open(&self, residency: &Residency) -> OpenResult {
        self.open_with(|| residency.running(), || match self.pairing.pair() {
            Some(pair) => open_pair(pair),
            None => OpenResult::Unavailable { reason: self.pairing.status() },
        })
    }

    fn open_with(&self, running: impl FnOnce() -> bool, attempt: impl FnOnce() -> OpenResult) -> OpenResult {
        let (flight, leader) = {
            let mut admission = self.admission.lock().unwrap_or_else(|error| error.into_inner());
            if admission.sealed || !running() {
                return OpenResult::Stopped;
            }
            match &admission.flight {
                Some(active) => (active.clone(), false),
                None => {
                    let active = Arc::new(Flight::default());
                    admission.flight = Some(active.clone());
                    (active, true)
                }
            }
        };
        if !leader {
            let result = flight.result.lock().unwrap_or_else(|error| error.into_inner());
            let done = flight.completed.wait_while(result, |result| result.is_none())
                .unwrap_or_else(|error| error.into_inner());
            return done.expect("flight published a result");
        }
        // Even a panicking worker must release concurrent callers and the admission slot.
        let result = catch_unwind(AssertUnwindSafe(attempt)).unwrap_or(OpenResult::StartFailed);
        let mut admission = self.admission.lock().unwrap_or_else(|error| error.into_inner());
        *flight.result.lock().unwrap_or_else(|error| error.into_inner()) = Some(result);
        admission.flight = None;
        flight.completed.notify_all();
        result
    }
}

struct ReadyWindow {
    hwnd: HWND,
    pid: u32,
    thread_id: u32,
    process: OwnedHandle,
}

impl ReadyWindow {
    fn still_matches(&self, pair: &Pair) -> bool {
        let mut pid = 0;
        let thread_id = unsafe { GetWindowThreadProcessId(self.hwnd, &mut pid) };
        thread_id == self.thread_id && pid == self.pid &&
            has_ready_marker(self.hwnd, pair.ready_tag) &&
            process_matches_image(self.process.as_raw_handle(), &pair.editor)
    }
}

enum SearchResult<Window> {
    None,
    Unique(Window),
    Conflict,
    Failed,
}

fn has_ready_marker(window: HWND, tag: u64) -> bool {
    if unsafe {
        IsWindowVisible(window) == 0 || !GetWindow(window, GW_OWNER).is_null() ||
            GetPropW(window, READY_PROPERTY) as usize as u64 != tag
    } {
        return false;
    }
    let mut class = [0u16; 64];
    let length = unsafe { GetClassNameW(window, class.as_mut_ptr(), class.len() as i32) };
    length > 0 && class[..length as usize].iter().copied().eq(WINDOW_CLASS.encode_utf16())
}

fn ready_window(pair: &Pair) -> SearchResult<ReadyWindow> {
    struct Search<'a> {
        pair: &'a Pair,
        result: SearchResult<ReadyWindow>,
    }

    unsafe extern "system" fn visit(hwnd: HWND, parameter: LPARAM) -> i32 {
        let search = unsafe { &mut *(parameter as *mut Search<'_>) };
        if !has_ready_marker(hwnd, search.pair.ready_tag) {
            return 1;
        }
        let mut pid = 0;
        let thread_id = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        let Some(process) = (thread_id != 0).then(|| open_window_process(pid)).flatten() else {
            return 1;
        };
        let window = ReadyWindow { hwnd, pid, thread_id, process };
        if !window.still_matches(search.pair) {
            return 1;
        }
        if matches!(search.result, SearchResult::Unique(_)) {
            search.result = SearchResult::Conflict;
            return 0;
        }
        search.result = SearchResult::Unique(window);
        1
    }

    let mut search = Search { pair, result: SearchResult::None };
    let enumerated = unsafe { EnumWindows(Some(visit), (&mut search as *mut Search<'_>) as LPARAM) };
    if enumerated == 0 && !matches!(search.result, SearchResult::Conflict) {
        SearchResult::Failed
    } else {
        search.result
    }
}

fn focus(pair: &Pair, window: &ReadyWindow, deadline: Instant) -> Option<OpenResult> {
    let matches = || window.still_matches(pair);
    reuse_ready(pair, window.process.as_raw_handle(), matches, || {
        let deadline = deadline.min(Instant::now() + FOCUS_BUDGET);
        confirm_focus(matches, || unsafe {
            if IsIconic(window.hwnd) != 0 {
                ShowWindowAsync(window.hwnd, SW_RESTORE);
            }
            SetForegroundWindow(window.hwnd);
        }, || unsafe { GetForegroundWindow() == window.hwnd }, || sleep_until(deadline))
    })
}

fn reuse_ready(
    pair: &Pair,
    process: HANDLE,
    still_matches: impl Fn() -> bool,
    confirm: impl FnOnce() -> Option<OpenResult>,
) -> Option<OpenResult> {
    if !still_matches() {
        return None;
    }
    let _image = match pair.lock_process_image(process) {
        Ok(image) => image,
        Err(_) if !still_matches() => return None,
        Err(error) => return Some(path_error(error)),
    };
    confirm()
}

fn confirm_focus(
    still_matches: impl Fn() -> bool,
    activate: impl FnOnce(),
    is_foreground: impl Fn() -> bool,
    mut wait: impl FnMut() -> bool,
) -> Option<OpenResult> {
    if !still_matches() {
        return None;
    }
    activate();
    loop {
        if !still_matches() {
            return None;
        }
        if is_foreground() {
            return still_matches().then_some(OpenResult::Focused);
        }
        if !wait() {
            return still_matches().then_some(OpenResult::AlreadyOpenUnfocused);
        }
    }
}

fn sleep_until(deadline: Instant) -> bool {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return false;
    }
    thread::sleep(POLL.min(remaining));
    Instant::now() < deadline
}

fn open_pair(pair: &Pair) -> OpenResult {
    let deadline = Instant::now() + STARTUP_BUDGET;
    open_until(|| ready_window(pair), |window| focus(pair, window, deadline),
        || spawn(pair), |child| child_state(child.as_raw_handle()), || sleep_until(deadline))
}

fn open_until<Window, Child>(
    mut search: impl FnMut() -> SearchResult<Window>,
    mut focus: impl FnMut(&Window) -> Option<OpenResult>,
    mut spawn: impl FnMut() -> Result<Child, OpenResult>,
    mut child_state: impl FnMut(&Child) -> ChildState,
    mut wait: impl FnMut() -> bool,
) -> OpenResult {
    let mut tried_start = false;
    let mut child = None;
    loop {
        match search() {
            SearchResult::None if !tried_start => {
                child = match spawn() {
                    Ok(process) => Some(process),
                    Err(result) => return result,
                };
                tried_start = true;
            }
            SearchResult::None => {}
            SearchResult::Unique(window) => {
                if let Some(result) = focus(&window) {
                    return result;
                }
                // Continue monitoring any child we already started while looking for a ready window.
            }
            SearchResult::Conflict => return OpenResult::Conflict,
            SearchResult::Failed => return OpenResult::StartFailed,
        }
        if let Some(process) = child.as_ref() {
            match child_state(process) {
                ChildState::Running => {}
                ChildState::HandedOff => child = None,
                ChildState::Failed => return OpenResult::StartFailed,
            }
        }
        if !wait() {
            return OpenResult::StartingNotReady;
        }
    }
}

#[derive(PartialEq, Eq, Debug)]
enum ChildState {
    Running,
    HandedOff,
    Failed,
}

fn child_state(process: HANDLE) -> ChildState {
    match unsafe { WaitForSingleObject(process, 0) } {
        WAIT_TIMEOUT => ChildState::Running,
        WAIT_OBJECT_0 => {
            let mut code = 0;
            if unsafe { GetExitCodeProcess(process, &mut code) } != 0 {
                classify_exit(code)
            } else {
                ChildState::Failed
            }
        }
        _ => ChildState::Failed,
    }
}

fn classify_exit(code: u32) -> ChildState {
    if code == HANDED_OFF { ChildState::HandedOff } else { ChildState::Failed }
}

fn spawn(pair: &Pair) -> Result<OwnedHandle, OpenResult> {
    let locked = pair.lock_discovered_editor().map_err(path_error)?;
    let path = wide_z(&locked.path);
    let mut command_line = wide_z(&format!("\"{}\" --serve --pinfeather-exe \"{}\"", locked.path, pair.host));
    let folder = Path::new(&locked.path).parent().and_then(Path::to_str).ok_or(OpenResult::StartFailed)?;
    let folder = wide_z(folder);
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_USESTDHANDLES,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    if unsafe {
        CreateProcessW(path.as_ptr(), command_line.as_mut_ptr(), null(), null(), 0, CREATE_SUSPENDED,
            null(), folder.as_ptr(), &startup, &mut info)
    } == 0 {
        return Err(OpenResult::StartFailed);
    }
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    let thread = unsafe { OwnedHandle::from_raw_handle(info.hThread) };
    if !process_matches_image(info.hProcess, &locked.path) || unsafe { ResumeThread(info.hThread) } != 1 {
        unsafe { TerminateProcess(info.hProcess, 1); }
        return Err(OpenResult::StartFailed);
    }
    drop(thread);
    drop(locked);
    Ok(process)
}

fn path_error(error: LaunchPathError) -> OpenResult {
    match error {
        LaunchPathError::ChangedSinceDiscovery => OpenResult::ChangedSinceDiscovery,
        LaunchPathError::Unavailable(PairingStatus::Busy) => OpenResult::Busy,
        LaunchPathError::Unavailable(reason) => OpenResult::PathUnavailable { reason },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn launcher() -> Arc<NativeEditorLauncher> {
        let crate::config::LaunchMode::Host(args) = crate::config::parse_args(
            ["--data-dir", r"D:\Synthetic\Pinfeather", "--enable-auto-paste-p1"].map(str::to_owned),
        ).unwrap() else { panic!("expected host launch mode") };
        Arc::new(NativeEditorLauncher::new(super::super::pairing::discover(&args)))
    }

    #[test]
    fn concurrent_requests_share_the_attempt_even_without_a_ready_window() {
        let launcher = launcher();
        let (entered, waiting) = channel();
        let (release, blocked) = channel();
        let first = {
            let launcher = launcher.clone();
            thread::spawn(move || launcher.open_with(|| true, || {
                entered.send(()).unwrap();
                blocked.recv_timeout(Duration::from_secs(3)).unwrap();
                OpenResult::StartingNotReady
            }))
        };
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        let second = {
            let launcher = launcher.clone();
            thread::spawn(move || launcher.open_with(|| true, || OpenResult::StartFailed))
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while Arc::strong_count(launcher.admission.lock().unwrap().flight.as_ref().unwrap()) < 3 {
            assert!(sleep_until(deadline), "concurrent caller did not join the flight");
        }
        launcher.seal();
        assert!(launcher.sealed());
        assert_eq!(launcher.open_with(|| true, || panic!("sealed launcher ran")), OpenResult::Stopped);
        release.send(()).unwrap();
        assert_eq!(first.join().unwrap(), OpenResult::StartingNotReady);
        assert_eq!(second.join().unwrap(), OpenResult::StartingNotReady);
        assert!(launcher.admission.lock().unwrap().flight.is_none());
    }

    #[test]
    fn stopped_residency_rejects_without_a_seal_and_status_is_read_only() {
        let launcher = launcher();
        assert_eq!(launcher.open_with(|| false, || panic!("stopped residency ran")), OpenResult::Stopped);
        assert_eq!(serde_json::to_value(launcher.state()).unwrap(), serde_json::json!({"status":"disabled_by_mode"}));
        let residency = Residency::new();
        assert_eq!(launcher.open(&residency), OpenResult::Unavailable { reason: PairingStatus::DisabledByMode });
        assert_eq!(path_error(LaunchPathError::Unavailable(PairingStatus::Busy)), OpenResult::Busy);
    }

    #[test]
    fn create_process_rejects_bad_images_and_refuses_a_later_replacement() {
        use std::{fs, path::PathBuf};
        let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap())
            .join(format!("launcher-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let editor = root.join("pinfeather-editor.exe");
        fs::write(&editor, b"not an executable image").unwrap();
        let crate::config::LaunchMode::Host(args) = crate::config::parse_args([
            "--data-dir", root.to_str().unwrap(), "--enable-native-editor-v1", editor.to_str().unwrap(),
        ].map(str::to_owned)).unwrap() else { panic!("expected host launch mode") };
        let pairing = super::super::pairing::discover(&args);
        let pair = pairing.pair().expect("discover local file identity");
        assert_eq!(spawn(pair).unwrap_err(), OpenResult::StartFailed);
        fs::rename(&editor, root.join("old.exe")).unwrap();
        fs::write(&editor, b"replacement image").unwrap();
        assert_eq!(spawn(pair).unwrap_err(), OpenResult::ChangedSinceDiscovery);
    }

    #[test]
    fn replacement_started_outside_host_is_refused_for_reuse_and_capture() {
        use std::{fs, path::PathBuf, process::{Child, Command, Stdio}, os::windows::process::CommandExt};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        struct Reap(Child);
        impl Drop for Reap {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap())
            .join(format!("launcher-replacement-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let editor = root.join("pinfeather-editor.exe");
        fs::write(&editor, b"original executable identity").unwrap();
        let crate::config::LaunchMode::Host(args) = crate::config::parse_args([
            "--data-dir", root.to_str().unwrap(), "--enable-native-editor-v1", editor.to_str().unwrap(),
        ].map(str::to_owned)).unwrap() else { panic!("expected host launch mode") };
        let pairing = super::super::pairing::discover(&args);
        let pair = pairing.pair().expect("pin the original file identity");
        fs::rename(&editor, root.join("old.exe")).unwrap();
        fs::copy(std::env::var_os("PINFEATHER_TEST_NODE").unwrap(), &editor).unwrap();
        let running = Reap(Command::new(&editor).args(["-e", "process.stdin.resume()"])
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW).spawn().unwrap());
        let process = running.0.as_raw_handle();
        assert!(process_matches_image(process, &pair.editor), "replacement presents the expected path");
        assert_eq!(reuse_ready(pair, process, || true, || panic!("replacement reached foreground activation")),
            Some(OpenResult::ChangedSinceDiscovery));
        assert_eq!(super::super::native::lock_capture_image(pair, process).unwrap_err().code(),
            "changed_since_discovery");

        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        let _busy = fs::OpenOptions::new().read(true).share_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(&root).unwrap();
        assert_eq!(reuse_ready(pair, process, || true, || panic!("busy image reached foreground activation")),
            Some(OpenResult::Busy));
        assert_eq!(super::super::native::lock_capture_image(pair, process).unwrap_err().code(), "busy");
    }

    #[test]
    fn disappearing_windows_are_retried_instead_of_reporting_an_open_window() {
        use std::cell::Cell;

        assert_eq!(confirm_focus(|| false, || panic!("disposed window was activated"),
            || false, || panic!("disposed window was polled")), None);
        let valid = Cell::new(true);
        let activate = Cell::new(false);
        let wait = || { valid.set(false); true };
        assert_eq!(confirm_focus(|| valid.get(), || activate.set(true), || false, wait), None);
        assert!(activate.get());
        assert_eq!(confirm_focus(|| true, || {}, || false, || false), Some(OpenResult::AlreadyOpenUnfocused));
    }

    #[test]
    fn disappearing_candidate_keeps_the_only_child_and_its_early_exit() {
        use std::cell::Cell;
        for early_exit in [false, true] {
            let spawns = Cell::new(0);
            let checks = Cell::new(0);
            let mut windows = [SearchResult::None, SearchResult::Unique(()), SearchResult::None,
                SearchResult::None].into_iter();
            let result = open_until(|| windows.next().unwrap(), |_| None, || {
                spawns.set(spawns.get() + 1);
                Ok(17)
            }, |child| {
                assert_eq!(*child, 17);
                checks.set(checks.get() + 1);
                if early_exit && checks.get() == 2 { ChildState::Failed } else { ChildState::Running }
            }, || checks.get() < 4);
            assert_eq!(spawns.get(), 1);
            assert_eq!(checks.get(), if early_exit { 2 } else { 4 });
            assert_eq!(result, if early_exit { OpenResult::StartFailed } else { OpenResult::StartingNotReady });
        }
    }

    #[test]
    fn candidate_can_disappear_before_the_single_launch() {
        let mut windows = [SearchResult::Unique(()), SearchResult::None, SearchResult::Unique(())].into_iter();
        let mut confirmations = [None, Some(OpenResult::Focused)].into_iter();
        let mut spawns = 0;
        let result = open_until(|| windows.next().unwrap(), |_| confirmations.next().unwrap(),
            || { spawns += 1; Ok(()) }, |_| ChildState::Running, || true);
        assert_eq!(spawns, 1);
        assert_eq!(result, OpenResult::Focused);
    }

    #[test]
    fn only_editor_exit_three_indicates_handoff() {
        assert_eq!(classify_exit(3), ChildState::HandedOff);
        for code in [0, 1, 2, 4, 5] {
            assert_eq!(classify_exit(code), ChildState::Failed);
        }
    }
}
