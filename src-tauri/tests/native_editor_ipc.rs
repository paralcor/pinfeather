#![cfg(all(windows, feature = "test-fixtures"))]

use pinfeather_lib::{auto_paste::EditorResult, connect_native_editor_fixture, paste_native_editor_fixture};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, BufReader},
    os::windows::{io::{AsRawHandle, OwnedHandle}, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    ptr::{null, null_mut},
    sync::{mpsc, OnceLock},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED, HWND},
    Storage::FileSystem::{ReadFile, WriteFile},
    System::{SystemInformation::GetTickCount64, Threading::CREATE_NO_WINDOW},
    UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, PostMessageW, WM_CLOSE, WS_POPUP},
};

const SESSION: &str = "0123456789abcdef0123456789abcdef";
const OPERATION: &str = "abcdef0123456789abcdef0123456789";
const TIMEOUT: Duration = Duration::from_secs(5);

fn root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let dir = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").expect("isolated test root"))
            .join(format!("native-editor-ipc-{}", uuid::Uuid::new_v4()));
        assert!(dir.is_absolute());
        std::fs::create_dir(&dir).unwrap();
        dir
    })
}

fn executable() -> PathBuf {
    let exe = PathBuf::from(std::env::var_os("PINFEATHER_NATIVE_EDITOR_EXE").expect("set the path to the freshly built editor"));
    assert!(exe.is_absolute() && exe.is_file());
    exe
}

struct Editor {
    child: Child,
    lines: mpsc::Receiver<String>,
    pump: Option<thread::JoinHandle<()>>,
    hwnd: usize,
    focus: usize,
}

impl Editor {
    fn start(peer: &Path, late: bool, select_all: bool) -> Self {
        let mut command = Command::new(executable());
        command.arg("--self-test").current_dir(root()).creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null()).stdout(Stdio::piped())
            .env("PINFEATHER_EDITOR_SELF_TEST_PEER", peer)
            .env_remove("PINFEATHER_EDITOR_SELF_TEST_LATE_LOCK")
            .env_remove("PINFEATHER_EDITOR_SELF_TEST_SELECT_ALL");
        if late { command.env("PINFEATHER_EDITOR_SELF_TEST_LATE_LOCK", "1"); }
        if select_all { command.env("PINFEATHER_EDITOR_SELF_TEST_SELECT_ALL", "1"); }
        let mut child = command.spawn().expect("start hidden editor fixture");
        let stdout = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        let pump = thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break; };
                if send.send(line).is_err() { break; }
            }
        });
        let mut editor = Self { child, lines, pump: Some(pump), hwnd: 0, focus: 0 };
        let line = editor.line();
        let (window, focus) = line.split_once(' ').expect("fixture announced hidden HWNDs");
        editor.hwnd = window.parse().unwrap();
        editor.focus = focus.parse().unwrap();
        assert_ne!(editor.hwnd, 0);
        assert_ne!(editor.focus, 0);
        editor
    }

    fn line(&self) -> String {
        self.lines.recv_timeout(TIMEOUT).expect("editor fixture output")
    }

    fn connect(&self) -> OwnedHandle {
        connect_native_editor_fixture(self.child.id(), executable().to_str().unwrap(), Instant::now() + TIMEOUT)
            .expect("authenticated editor pipe")
    }

    fn close(mut self) -> Value {
        assert_ne!(unsafe { PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0) }, 0);
        let summary = serde_json::from_str::<Value>(&self.line()).expect("fixture state summary");
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "graceful editor exit {status}");
                break;
            }
            assert!(Instant::now() < deadline, "editor failed to exit");
            thread::sleep(Duration::from_millis(5));
        }
        self.pump.take().unwrap().join().unwrap();
        assert_eq!(summary["b_unchanged"], true);
        summary
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        if self.pump.is_some() {
            // Reap the process owned by this fixture even when an assertion fails.
            if self.child.try_wait().ok().flatten().is_none() {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
            let _ = self.pump.take().unwrap().join();
        }
    }
}

struct Panel(HWND);
impl Panel {
    fn hidden() -> Self {
        let class = "STATIC".encode_utf16().chain([0]).collect::<Vec<_>>();
        let window = unsafe {
            CreateWindowExW(0, class.as_ptr(), null(), WS_POPUP, 0, 0, 100, 100,
                            null_mut(), null_mut(), null_mut(), null())
        };
        assert!(!window.is_null());
        Self(window)
    }
}
impl Drop for Panel {
    fn drop(&mut self) { unsafe { DestroyWindow(self.0); } }
}

fn frame(body: &[u8]) -> Vec<u8> {
    [(body.len() as u32).to_le_bytes().as_slice(), body].concat()
}

fn write(pipe: &OwnedHandle, bytes: &[u8]) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let mut count = 0;
        let ok = unsafe { WriteFile(pipe.as_raw_handle(), bytes.as_ptr(), bytes.len() as u32, &mut count, null_mut()) };
        assert_ne!(ok, 0, "{:?}", io::Error::last_os_error());
        if count != 0 {
            assert_eq!(count as usize, bytes.len());
            return;
        }
        assert!(Instant::now() < deadline, "editor pipe write stalled");
        thread::sleep(Duration::from_millis(5));
    }
}

fn send(pipe: &OwnedHandle, body: Value) { write(pipe, &frame(body.to_string().as_bytes())); }

fn receive(pipe: &OwnedHandle) -> io::Result<Value> {
    let deadline = Instant::now() + TIMEOUT;
    let mut bytes = [0; 1028];
    loop {
        let mut count = 0;
        let ok = unsafe { ReadFile(pipe.as_raw_handle(), bytes.as_mut_ptr(), bytes.len() as u32, &mut count, null_mut()) };
        if ok != 0 {
            assert!(count > 4);
            let length = u32::from_le_bytes(bytes[..4].try_into().unwrap());
            assert_eq!(length, count - 4);
            return Ok(serde_json::from_slice(&bytes[4..count as usize]).unwrap());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_NO_DATA as i32) { return Err(error); }
        assert!(Instant::now() < deadline, "editor pipe read stalled");
        thread::sleep(Duration::from_millis(5));
    }
}

fn expect_closed(pipe: &OwnedHandle) {
    let error = receive(pipe).expect_err("expected the pipe to disconnect");
    assert!(matches!(error.raw_os_error().map(|code| code as u32), Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED)), "{error:?}");
}

fn handoff(editor: &Editor, panel: &Panel) -> (OwnedHandle, String) {
    let pipe = editor.connect();
    send(&pipe, json!({
        "version":1,"kind":"capture","session":SESSION,
        "hwnd":editor.hwnd,"focus_hwnd":editor.focus,"lease_ms":15000
    }));
    let answer = receive(&pipe).unwrap();
    let binding = answer["binding"].as_str().expect("editor returned a binding").to_owned();
    assert_eq!(answer, json!({
        "version":1,"kind":"capture_result","session":SESSION,
        "binding":binding,"editor_id":"A","result":"ready"
    }));
    assert_eq!(binding.len(), 32);
    assert!(binding.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    send(&pipe, json!({
        "version":1,"kind":"handoff_panel","session":SESSION,"binding":binding,"panel_hwnd":panel.0 as usize
    }));
    assert_eq!(receive(&pipe).unwrap(), json!({
        "version":1,"kind":"handoff_result","session":SESSION,"binding":binding,"result":"ready"
    }));
    (pipe, binding)
}

fn start(pipe: &OwnedHandle, binding: &str, len: usize) -> u64 {
    let due = unsafe { GetTickCount64() } + 3000;
    send(pipe, json!({
        "version":1,"kind":"start","session":SESSION,"binding":binding,
        "operation_id":OPERATION,"byte_length":len,"deadline_tick_ms":due
    }));
    due
}

fn terminal(pipe: &OwnedHandle, binding: &str, text: &str, expected: &str) -> u64 {
    let due = start(pipe, binding, text.len());
    send(pipe, json!({
        "version":1,"kind":"chunk","session":SESSION,"binding":binding,"operation_id":OPERATION,"index":0,"text":text
    }));
    send(pipe, json!({"version":1,"kind":"finish","session":SESSION,"binding":binding,"operation_id":OPERATION}));
    assert_eq!(receive(pipe).unwrap(), json!({
        "version":1,"kind":"result","session":SESSION,"binding":binding,"operation_id":OPERATION,"result":expected
    }));
    due
}

#[test]
fn authenticated_both_ways_and_wrong_paths_rejected() {
    let peer = std::env::current_exe().unwrap();
    let editor = Editor::start(&peer, false, false);
    let wrong_editor = executable().with_file_name("unpaired-editor.exe");
    let wrong = connect_native_editor_fixture(editor.child.id(), wrong_editor.to_str().unwrap(), Instant::now() + TIMEOUT)
        .unwrap_err();
    assert_eq!(wrong.kind(), io::ErrorKind::PermissionDenied);
    let panel = Panel::hidden();
    let (pipe, _) = handoff(&editor, &panel);
    drop(pipe);
    assert_eq!(editor.close()["zero_writes"], true);

    let editor = Editor::start(&peer.with_file_name("unpaired-host.exe"), false, false);
    let pipe = editor.connect();
    expect_closed(&pipe);
    drop(pipe);
    assert_eq!(editor.close()["zero_writes"], true);
}

#[test]
fn commit_admission_after_host_deadline_is_zero_write() {
    let editor = Editor::start(&std::env::current_exe().unwrap(), true, false);
    let panel = Panel::hidden();
    let (pipe, binding) = handoff(&editor, &panel);
    let due = terminal(&pipe, &binding, "late", "refused");
    drop(pipe);
    assert_eq!(editor.line(), "late_lock");
    let after = unsafe { GetTickCount64() };
    assert!(after >= due && after < due + 3000, "write lock was not granted just after the host deadline");
    let summary = editor.close();
    assert_eq!(summary["late_lock"], true);
    assert_eq!(summary["zero_writes"], true);
}

#[test]
fn native_client_delayed_read_verifies_full_text_caret_and_reverse_selection_undo() {
    let editor = Editor::start(&std::env::current_exe().unwrap(), false, true);
    let panel = Panel::hidden();
    let body = "🪶".repeat(256);
    assert_eq!(body.encode_utf16().count(), 512);
    let result = paste_native_editor_fixture(editor.child.id(), executable().to_str().unwrap(),
        (editor.hwnd, editor.focus), panel.0 as usize, &body, Duration::from_millis(100)).unwrap();
    assert_eq!(result, EditorResult::Committed);
    let summary = editor.close();
    assert_eq!(summary["committed_text"], true);
    assert_eq!(summary["committed_caret"], true);
    assert_eq!(summary["zero_writes"], false);
    assert_eq!(summary["one_undo"], true);
}

#[test]
fn oversized_c0_total_length_and_same_text_are_refused() {
    let peer = std::env::current_exe().unwrap();
    let panel = Panel::hidden();
    let large = "🪶".repeat(256) + "x";
    assert_eq!(large.encode_utf16().count(), 513);
    let overflow = "x".repeat(511);
    for (text, select_all) in [
        (large.as_str(), true), (overflow.as_str(), false), ("x\r", false),
        ("x\n", false), ("x\t", false), ("BCD", false),
    ] {
        let editor = Editor::start(&peer, false, select_all);
        let (pipe, binding) = handoff(&editor, &panel);
        terminal(&pipe, &binding, text, "refused");
        drop(pipe);
        assert_eq!(editor.close()["zero_writes"], true);
    }
}

#[test]
fn malformed_utf8_disconnects_and_an_escaped_lone_surrogate_is_refused() {
    let peer = std::env::current_exe().unwrap();
    let panel = Panel::hidden();
    let editor = Editor::start(&peer, false, false);
    let (pipe, binding) = handoff(&editor, &panel);
    start(&pipe, &binding, 1);
    write(&pipe, &frame(&[0xff]));
    expect_closed(&pipe);
    drop(pipe);
    assert_eq!(editor.close()["zero_writes"], true);

    let editor = Editor::start(&peer, false, false);
    let (pipe, binding) = handoff(&editor, &panel);
    start(&pipe, &binding, 3);
    let chunk = format!(r#"{{"version":1,"kind":"chunk","session":"{SESSION}","binding":"{binding}","operation_id":"{OPERATION}","index":0,"text":"\ud800"}}"#);
    write(&pipe, &frame(chunk.as_bytes()));
    send(&pipe, json!({"version":1,"kind":"finish","session":SESSION,"binding":binding,"operation_id":OPERATION}));
    assert_eq!(receive(&pipe).unwrap()["result"], "refused");
    drop(pipe);
    assert_eq!(editor.close()["zero_writes"], true);
}

#[test]
fn closing_with_an_idle_authenticated_client_reaps_the_pipe() {
    let editor = Editor::start(&std::env::current_exe().unwrap(), false, false);
    let pipe = editor.connect();
    assert_eq!(editor.close()["zero_writes"], true);
    expect_closed(&pipe);
}
