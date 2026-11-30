use super::*;
use crate::auto_paste::editor::{
    broker::{ForegroundWitness, WindowIdentity},
    transport::control_body,
    EditorCommit, EditorReply, EditorResult, EditorTarget,
};
use crate::auto_paste::{Cancellation, Coordinator};
use serde_json::{json, Value};
use std::{
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::Mutex,
};
use windows_sys::Win32::{
    Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_READ_DATA, FILE_WRITE_DATA, PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND},
    System::{Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS}, Threading::CREATE_NO_WINDOW},
};

const EXTENSION: &str = "abcdefghijklmnopabcdefghijklmnop";
const OTHER_EXTENSION: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SITE: &str = "http://127.0.0.1:8888";
const BINDING: &str = "11111111111111111111111111111111";
const SESSION: &str = "0123456789abcdef0123456789abcdef";
static FIXTURE: Mutex<()> = Mutex::new(());

fn expectation(pid: u32, timeout: Duration) -> CaptureExpectation {
    CaptureExpectation::new(
        EXTENSION, SITE,
        WindowIdentity { hwnd: 42, pid, thread_id: 1, process_created: 2 },
        SESSION.into(), Instant::now() + timeout,
    ).unwrap()
}

fn browser_pipe(server_access: u32, client_access: u32) -> (OwnedHandle, OwnedHandle) {
    let name: Vec<_> = format!(r"\\.\pipe\Pinfeather.EditorFixture.{}", uuid::Uuid::new_v4())
        .encode_utf16().chain([0]).collect();
    let server = owned(unsafe {
        CreateNamedPipeW(name.as_ptr(), server_access | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS, 1, 16384, 16384, 0, null())
    }).unwrap();
    let client = owned(unsafe {
        CreateFileW(name.as_ptr(), client_access | PROCESS_SYNCHRONIZE, 0,
            null(), OPEN_EXISTING, 0, null_mut())
    }).unwrap();
    (server, client)
}

struct RelayChild {
    child: Child,
    browser_pipes: [OwnedHandle; 2],
}

impl RelayChild {
    fn start(extension: &str, expect_success: bool) -> Self {
        let (server_in, input) = browser_pipe(PIPE_ACCESS_OUTBOUND, FILE_READ_DATA);
        let (server_out, output) = browser_pipe(PIPE_ACCESS_INBOUND, FILE_WRITE_DATA);
        let (_, test_path) = concat!(module_path!(), "::relay_child").split_once("::").unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--nocapture", "--exact", test_path])
            .env("PINFEATHER_BRIDGE_TEST_EXTENSION", extension)
            .env("PINFEATHER_BRIDGE_TEST_EXPECT", if expect_success { "yes" } else { "no" })
            .stdin(Stdio::from(input))
            .stdout(Stdio::from(output))
            .stderr(Stdio::inherit())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn().unwrap();
        Self { child, browser_pipes: [server_in, server_out] }
    }

    fn assert_reaped(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "relay fixture {status}");
                return;
            }
            wait_interval(deadline).expect("relay should exit within its startup budget");
        }
    }
}

impl Drop for RelayChild {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
#[ignore = "child entry for the browser handoff fixtures"]
fn relay_child() {
    let extension = std::env::var("PINFEATHER_BRIDGE_TEST_EXTENSION").unwrap();
    let expect_success = std::env::var("PINFEATHER_BRIDGE_TEST_EXPECT").unwrap() == "yes";
    let result = run([format!("chrome-extension://{extension}/"), "--parent-window=0".into()]);
    assert_eq!(result.is_ok(), expect_success, "relay result {result:?}");
}

#[test]
fn windows_adopts_only_the_original_browser_pipes_and_closes_the_relay() {
    let _fixture = FIXTURE.lock().unwrap_or_else(|error| error.into_inner());
    let pid = std::process::id();
    let listener = Rendezvous::listen(expectation(pid, STARTUP)).unwrap();
    assert!(Rendezvous::listen(expectation(pid, STARTUP)).is_err());
    let mut child = RelayChild::start(EXTENSION, true);
    let mut connection = listener.accept().unwrap();
    let (input, output) = connection.handles();
    assert_eq!(browser_pipe_pid(input, output), Some(pid));
    let probe = b"fixture bytes";
    write_message(child.browser_pipes[0].as_raw_handle(), probe).unwrap();
    let mut buffer = [0; 32];
    let mut read = 0;
    assert_ne!(unsafe { ReadFile(input.as_raw_handle(), buffer.as_mut_ptr(), probe.len() as u32, &mut read, null_mut()) }, 0);
    assert_eq!(&buffer[..read as usize], probe);
    write_message(output.as_raw_handle(), probe).unwrap();
    let mut output_bytes = [0; 1024];
    let fixture_output = child.browser_pipes[1].as_raw_handle();
    assert_ne!(unsafe { ReadFile(fixture_output, output_bytes.as_mut_ptr(), output_bytes.len() as u32, &mut read, null_mut()) }, 0);
    assert!(output_bytes[..read as usize].ends_with(probe));
    assert!(child.child.try_wait().unwrap().is_none(), "relay must remain live while its handles are owned");
    assert!(connection.arm().is_none(), "the synthetic process cannot qualify as Edge");
    assert!(connection.arm().is_none(), "a rendezvous must be consumed once");
    drop(connection);
    child.assert_reaped();
    assert!(Rendezvous::listen(expectation(pid, STARTUP)).is_ok());
}

#[test]
fn windows_rejects_an_unpaired_extension_and_missing_receiver() {
    let _fixture = FIXTURE.lock().unwrap_or_else(|error| error.into_inner());
    let pid = std::process::id();
    let listener = Rendezvous::listen(expectation(pid, STARTUP)).unwrap();
    let mut wrong = RelayChild::start(OTHER_EXTENSION, false);
    let result = listener.accept();
    assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::PermissionDenied));
    wrong.assert_reaped();

    let mut unpaired = RelayChild::start(EXTENSION, false);
    unpaired.assert_reaped();
}

#[test]
fn windows_admission_times_out_and_releases_the_receiver_name() {
    let _fixture = FIXTURE.lock().unwrap_or_else(|error| error.into_inner());
    let pid = std::process::id();
    let listener = Rendezvous::listen(expectation(pid, Duration::from_millis(60))).unwrap();
    let started = Instant::now();
    assert!(matches!(listener.accept(), Err(error) if error.kind() == io::ErrorKind::TimedOut));
    assert!(started.elapsed() < STARTUP);
    assert!(Rendezvous::listen(expectation(pid, STARTUP)).is_ok());
}

struct FixtureForeground;

impl ForegroundWitness for FixtureForeground {
    fn confirms_foreground(&self) -> bool { true }
}

fn frame(message: Value) -> Vec<u8> {
    let body = serde_json::to_vec(&message).unwrap();
    let mut frame = (body.len() as u32).to_le_bytes().to_vec();
    frame.extend(body);
    frame
}

fn read_fixture_frame(pipe: HANDLE, deadline: Instant) -> Value {
    let fill = |mut bytes: &mut [u8]| {
        while !bytes.is_empty() {
            let count = read_message(pipe, bytes, deadline, &|| true).unwrap().len();
            assert_ne!(count, 0);
            bytes = &mut bytes[count..];
        }
    };
    let mut header = [0; 4];
    fill(&mut header);
    let length = u32::from_le_bytes(header) as usize;
    assert!((1..MAX_OPERATION_FRAME).contains(&length));
    let mut body = vec![0; length];
    fill(&mut body);
    serde_json::from_slice(&body).unwrap()
}

#[cfg(feature = "test-fixtures")]
pub(crate) fn with_offline_browser_editor(
    panel_session: &str,
    run_panel: impl FnOnce(std::sync::Arc<dyn EditorTarget>),
) {
    use std::{io::BufRead, sync::{mpsc, Arc}};

    struct LinkedEditor {
        pipe: OwnedHandle,
        check: Mutex<Option<observation::ReturnCheck>>,
        panel_session: String,
    }

    impl EditorTarget for LinkedEditor {
        fn restore(&self, cancel: &Cancellation) -> bool { cancel.valid() }

        fn commit(&self, request: EditorCommit<'_>) -> Option<EditorReply> {
            if request.session != self.panel_session { return None; }
            let check = self.check.lock().unwrap().take()?;
            let request = EditorCommit { session: SESSION, ..request };
            Some(check.verify_and_commit(self.pipe.as_raw_handle(), request.cancellation.deadline(), &|| true, request))
        }
    }

    let extension = std::env::var("PINFEATHER_OFFLINE_BROWSER_EXTENSION").unwrap();
    let site = std::env::var("PINFEATHER_OFFLINE_BROWSER_SITE").unwrap();
    let (send, receive) = mpsc::channel::<Value>();
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break; };
            let message = serde_json::from_str(&line).expect("offline browser frame");
            if send.send(message).is_err() { break; }
        }
    });
    let pid = std::process::id();
    let lease_deadline = Instant::now() + OBSERVATION_LEASE;
    let expectation = || CaptureExpectation::new(
        &extension, &site, WindowIdentity { hwnd: 42, pid, thread_id: 1, process_created: 2 },
        SESSION.into(), lease_deadline,
    ).unwrap();
    let listener = Rendezvous::listen(expectation()).unwrap();
    let mut child = RelayChild::start(&extension, true);
    let connection = listener.accept().unwrap();
    let [to_relay, from_relay] = &child.browser_pipes;
    let deadline = Instant::now() + Duration::from_secs(5);
    thread::scope(|scope| {
        let browser = scope.spawn(move || {
            let inbound = to_relay.as_raw_handle();
            let outbound = from_relay.as_raw_handle();
            let mut harness = [0; 1024];
            read_message(outbound, &mut harness, deadline, &|| true).unwrap();
            let forward = || {
                let reply = receive.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .expect("headless browser reply");
                let ready = reply["result"] == "ready";
                write_message(inbound, &frame(reply)).unwrap();
                ready
            };
            forward(); // Browser standby announcement.
            loop {
                let message = read_fixture_frame(outbound, deadline);
                println!("PINFEATHER_OFFLINE_FRAME {message}");
                match message["kind"].as_str() {
                    Some("capture_requested" | "bind") => { forward(); }
                    Some("verify_return") if !forward() => break,
                    Some("verify_return") => {}
                    Some("start" | "chunk") => {}
                    Some("finish") => { forward(); break; }
                    _ => panic!("unexpected offline frame kind"),
                }
            }
        });
        let armed = AwaitHello { expected: expectation(), witness: FixtureForeground };
        let check = observation::observe_for_commit(connection.pipe.as_raw_handle(), armed, deadline, &|| true).unwrap();
        run_panel(Arc::new(LinkedEditor {
            pipe: connection.pipe,
            check: Mutex::new(Some(check)),
            panel_session: panel_session.to_owned(),
        }));
        browser.join().unwrap();
    });
    child.assert_reaped();
}

#[test]
fn windows_relays_a_read_only_capture_over_the_browser_pipes() {
    browser_capture(false, ReturnCase::NoCheck);
}

#[test]
fn windows_standby_attaches_after_the_original_startup_deadline() {
    browser_capture(true, ReturnCase::NoCheck);
}

#[test]
fn windows_relays_a_return_check_over_the_same_read_only_connection() {
    browser_capture(false, ReturnCase::ReadyAfterStartup);
}

#[cfg(feature = "test-fixtures")]
#[test]
fn windows_relays_at_most_one_commit_after_a_verified_return() {
    browser_capture(true, ReturnCase::Commit);
    browser_capture(true, ReturnCase::CommitReceiptLost);
    browser_capture(true, ReturnCase::CommitReturnRefused);
}

#[test]
fn windows_rejects_a_return_denial_or_uncorrelated_receipt() {
    browser_capture(false, ReturnCase::Refused);
    browser_capture(false, ReturnCase::WrongSession);
}

#[test]
fn windows_return_timeout_releases_a_relay_with_a_partial_browser_reply() {
    browser_capture(false, ReturnCase::Partial);
}

#[test]
fn windows_standby_releases_on_browser_disconnect_without_a_receiver() {
    let _fixture = FIXTURE.lock().unwrap_or_else(|error| error.into_inner());
    let mut child = RelayChild::start(EXTENSION, false);
    let idle = frame(json!({"version":1,"kind":"standby"}));
    let input = child.browser_pipes[0].as_raw_handle();
    write_message(input, &idle).unwrap();
    let mut harness = [0; 1024];
    read_message(child.browser_pipes[1].as_raw_handle(), &mut harness, Instant::now() + STARTUP, &|| true).unwrap();
    thread::sleep(STARTUP + Duration::from_millis(250));
    assert!(child.child.try_wait().unwrap().is_none());
    assert_ne!(unsafe { windows_sys::Win32::System::Pipes::DisconnectNamedPipe(input) }, 0);
    child.assert_reaped();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReturnCase { NoCheck, ReadyAfterStartup, Refused, WrongSession, Partial, Commit, CommitReceiptLost, CommitReturnRefused }

#[cfg(feature = "test-fixtures")]
struct FixtureEditor<'a> {
    pipe: &'a OwnedHandle,
    check: Mutex<Option<observation::ReturnCheck>>,
    deadline: Instant,
}

#[cfg(feature = "test-fixtures")]
impl EditorTarget for FixtureEditor<'_> {
    fn restore(&self, cancel: &Cancellation) -> bool { cancel.valid() }

    fn commit(&self, request: EditorCommit<'_>) -> Option<EditorReply> {
        let check = self.check.lock().unwrap().take()?;
        Some(check.verify_and_commit(self.pipe.as_raw_handle(), self.deadline, &|| true, request))
    }
}

fn browser_capture(standby: bool, return_case: ReturnCase) {
    let _fixture = FIXTURE.lock().unwrap_or_else(|error| error.into_inner());
    let pid = std::process::id();
    let expect_relay_success = return_case != ReturnCase::CommitReceiptLost;
    let mut child = if standby {
        let mut child = RelayChild::start(EXTENSION, expect_relay_success);
        let mut harness = [0; 1024];
        read_message(child.browser_pipes[1].as_raw_handle(), &mut harness, Instant::now() + STARTUP, &|| true).unwrap();
        let idle = frame(json!({"version":1,"kind":"standby"}));
        write_message(child.browser_pipes[0].as_raw_handle(), &idle).unwrap();
        thread::sleep(STARTUP + Duration::from_millis(250));
        assert!(child.child.try_wait().unwrap().is_none());
        Some(child)
    } else {
        None
    };
    let expected = expectation(pid, OBSERVATION_LEASE);
    let deadline = Instant::now() + STARTUP;
    let return_deadline = deadline + STARTUP;
    let listener = Rendezvous::listen(expectation(pid, STARTUP)).unwrap();
    let mut child = child.take().unwrap_or_else(|| RelayChild::start(EXTENSION, expect_relay_success));
    let connection = listener.accept().unwrap();
    let [to_relay, from_relay] = &child.browser_pipes;
    if !standby {
        let mut harness = [0; 1024];
        read_message(from_relay.as_raw_handle(), &mut harness, deadline, &|| true).unwrap();
    }
    let expected_text = if return_case == ReturnCase::Commit {
        "前缀\n🪶".repeat(8000)
    } else {
        "前缀\n🪶".to_owned()
    };
    thread::scope(|scope| {
        let browser = scope.spawn(|| {
            let mut bytes = [0; MAX_CONTROL_FRAME];
            if standby {
                let request = read_message(from_relay.as_raw_handle(), &mut bytes, deadline, &|| true).unwrap();
                let request: Value = serde_json::from_slice(control_body(request).unwrap()).unwrap();
                assert_eq!(request, json!({"version":1,"kind":"capture_requested"}));
            }
            let hello = frame(json!({"version":1,"kind":"hello","binding":BINDING,"origin":SITE,
                "tab_id":3,"window_id":4,"document_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}));
            write_message(to_relay.as_raw_handle(), &hello).unwrap();
            let bind = read_message(from_relay.as_raw_handle(), &mut bytes, deadline, &|| true).unwrap();
            let bind: Value = serde_json::from_slice(control_body(bind).unwrap()).unwrap();
            assert_eq!(bind["kind"], "bind");
            assert_eq!(bind["binding"], BINDING);
            assert_eq!(bind["session"], SESSION);
            assert!(bind.get("text").is_none());
            let ready = frame(json!({"version":1,"kind":"capture_result","binding":BINDING,
                "session":SESSION,"result":"ready"}));
            write_message(to_relay.as_raw_handle(), &ready).unwrap();
            if return_case != ReturnCase::NoCheck {
                let packet = read_message(from_relay.as_raw_handle(), &mut bytes, return_deadline, &|| true).unwrap();
                let request: Value = serde_json::from_slice(control_body(packet).unwrap()).unwrap();
                assert_eq!(request, json!({"version":1,"kind":"verify_return","binding":BINDING,"session":SESSION}));
                let session = if return_case == ReturnCase::WrongSession { BINDING } else { SESSION };
                let result = if matches!(return_case, ReturnCase::Refused | ReturnCase::CommitReturnRefused) { "refused" } else { "ready" };
                let response = frame(json!({"version":1,"kind":"return_result","binding":BINDING,
                    "session":session,"result":result}));
                let length = if return_case == ReturnCase::Partial { 5 } else { response.len() };
                write_message(to_relay.as_raw_handle(), &response[..length]).unwrap();
                if matches!(return_case, ReturnCase::Commit | ReturnCase::CommitReceiptLost) {
                    let pipe = from_relay.as_raw_handle();
                    let start = read_fixture_frame(pipe, return_deadline);
                    assert_eq!(start["kind"], "start");
                    assert_eq!(start["byte_length"], expected_text.len());
                    let operation = start["operation_id"].as_str().unwrap();
                    let mut received = String::new();
                    let chunks = if return_case == ReturnCase::Commit { 2 } else { 1 };
                    for index in 0..chunks {
                        let message = read_fixture_frame(pipe, return_deadline);
                        assert_eq!(message["kind"], "chunk");
                        assert_eq!(message["operation_id"], operation);
                        assert_eq!(message["index"], index);
                        received.push_str(message["text"].as_str().unwrap());
                    }
                    assert_eq!(received, expected_text);
                    let finish = read_fixture_frame(pipe, return_deadline);
                    assert_eq!(finish["kind"], "finish");
                    assert_eq!(finish["operation_id"], operation);
                    if return_case == ReturnCase::CommitReceiptLost {
                        assert_ne!(unsafe { windows_sys::Win32::System::Pipes::DisconnectNamedPipe(to_relay.as_raw_handle()) }, 0);
                    } else {
                        let response = frame(json!({"version":1,"kind":"result","binding":BINDING,
                            "session":SESSION,"operation_id":operation,"result":"committed"}));
                        write_message(to_relay.as_raw_handle(), &response).unwrap();
                    }
                }
            }
        });
        let armed = AwaitHello { expected, witness: FixtureForeground };
        let commit_case = matches!(return_case, ReturnCase::Commit | ReturnCase::CommitReceiptLost | ReturnCase::CommitReturnRefused);
        let pipe = connection.pipe.as_raw_handle();
        let check = if commit_case {
            observation::observe_for_commit(pipe, armed, deadline, &|| true)
        } else {
            observation::observe(pipe, armed, deadline, &|| true)
        }.unwrap();
        if return_case == ReturnCase::ReadyAfterStartup {
            // Prove the helper no longer exits with the old capture deadline.
            thread::sleep(deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(100));
            assert!(check.verify(connection.pipe.as_raw_handle(), return_deadline, &|| true).is_ok());
        } else if commit_case {
            #[cfg(feature = "test-fixtures")]
            {
                let coordinator = Coordinator::new(true);
                coordinator.bind_editor_fixture(SESSION);
                let operation = coordinator.admit_editor(SESSION, "first", "1").unwrap();
                let target = FixtureEditor { pipe: &connection.pipe, check: Mutex::new(Some(check)), deadline: return_deadline };
                let result = coordinator.run_editor(operation, &target, |clip, _| {
                    assert_eq!(clip, "1");
                    Some(expected_text.clone())
                }, |_| {
                    assert!(coordinator.admit_editor(SESSION, "during", "1").is_none());
                    true
                });
                let expected = match return_case {
                    ReturnCase::Commit => EditorResult::Committed,
                    ReturnCase::CommitReceiptLost => EditorResult::Unknown,
                    ReturnCase::CommitReturnRefused => EditorResult::Refused,
                    _ => unreachable!(),
                };
                assert_eq!(result.editor_result, Some(expected));
                assert!(coordinator.admit_editor(SESSION, "after", "1").is_none());
                if expected == EditorResult::Unknown {
                    coordinator.bind_editor_fixture("next");
                    assert!(coordinator.admit_editor("next", "retry", "1").is_none());
                }
            }
        } else if return_case != ReturnCase::NoCheck {
            let (kind, stage) = match return_case {
                ReturnCase::Partial => (io::ErrorKind::TimedOut, "return_reply_read"),
                ReturnCase::Refused => (io::ErrorKind::PermissionDenied, "editor_refused"),
                ReturnCase::WrongSession => (io::ErrorKind::PermissionDenied, "return_reply_uncorrelated"),
                _ => unreachable!(),
            };
            let timeout = if return_case == ReturnCase::Partial { Instant::now() + Duration::from_millis(250) } else { return_deadline };
            let error = check.verify(connection.pipe.as_raw_handle(), timeout, &|| true).unwrap_err();
            assert_eq!(error.kind, kind);
            assert_eq!(error.stage, stage);
        }
        browser.join().unwrap();
    });
    drop(connection);
    child.assert_reaped();
}

#[test]
fn windows_silent_browser_cannot_hold_the_read_only_session_open() {
    let _fixture = FIXTURE.lock().unwrap_or_else(|error| error.into_inner());
    let pid = std::process::id();
    let listener = Rendezvous::listen(expectation(pid, STARTUP)).unwrap();
    let mut child = RelayChild::start(EXTENSION, false);
    let connection = listener.accept().unwrap();
    let expected = expectation(pid, Duration::from_millis(90));
    let deadline = expected.deadline;
    let armed = AwaitHello { expected, witness: FixtureForeground };
    let failure = observation::observe(connection.pipe.as_raw_handle(), armed, deadline, &|| true).unwrap_err();
    assert_eq!(failure.kind(), io::ErrorKind::TimedOut);
    drop(connection);
    child.assert_reaped();
}

#[test]
fn windows_rejects_an_overlong_browser_header_without_reading_a_body() {
    let _fixture = FIXTURE.lock().unwrap_or_else(|error| error.into_inner());
    let pid = std::process::id();
    let expected = expectation(pid, STARTUP);
    let deadline = expected.deadline;
    let listener = Rendezvous::listen(expectation(pid, STARTUP)).unwrap();
    let mut child = RelayChild::start(EXTENSION, false);
    let connection = listener.accept().unwrap();
    write_message(child.browser_pipes[0].as_raw_handle(), &u32::MAX.to_le_bytes()).unwrap();
    let armed = AwaitHello { expected, witness: FixtureForeground };
    let failure = observation::observe(connection.pipe.as_raw_handle(), armed, deadline, &|| true).unwrap_err();
    assert!(matches!(code(&failure), ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED));
    drop(connection);
    child.assert_reaped();
}
