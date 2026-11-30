#![cfg(windows)]

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct Host(Child);

impl Host {
    fn start(data: &Path, extra: &[&str]) -> Self {
        Self(
            Command::new(env!("CARGO_BIN_EXE_pinfeather"))
                .arg("--data-dir")
                .arg(data)
                .arg("--start-paused")
                .args(extra)
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }

    fn wait(&mut self, timeout: Duration) -> Option<i32> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status.code();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    fn stderr(&mut self) -> String {
        let mut stderr = String::new();
        self.0.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
        stderr
    }

    fn measured(data: &Path, output: &Path) -> Self {
        let mut frequency = 0;
        let mut cold = 0;
        assert_ne!(unsafe {
            windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut frequency)
        }, 0);
        assert_ne!(unsafe {
            windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut cold)
        }, 0);
        Self::start(data, &[
            "--measure-run-id", "synthetic",
            "--measure-output", output.to_str().unwrap(),
            "--measure-cold-start-qpc", &cold.to_string(),
            "--measure-qpc-frequency", &frequency.to_string(),
        ])
    }

    fn wait_for_native_entry(&mut self, output: &Path) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !fs::read_to_string(output).is_ok_and(|text| text.contains("native_entry_")) {
            assert!(self.0.try_wait().unwrap().is_none() && Instant::now() < deadline,
                "host did not reach native entry: {:?}", fs::read_to_string(output));
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn wait_for_storage(data: &Path) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !data.join("history.sqlite3").exists() {
        assert!(Instant::now() < deadline, "host did not start storage");
        std::thread::sleep(Duration::from_millis(20));
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn root() -> PathBuf {
    let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap())
        .join(format!("host-activation-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn special_duplicate_exits_before_creating_measurement_output() {
    let root = root();
    let data = root.join("profile");
    let _host = Host::start(&data, &[]);
    wait_for_storage(&data);
    let output = root.join("measurement.jsonl");
    let mut duplicate = Host::measured(&data, &output);
    let exit = duplicate.wait(Duration::from_secs(15));
    assert!(
        exit.is_some_and(|code| code != 0) && !output.exists(),
        "special duplicate exit={exit:?}, measurement_created={}",
        output.exists()
    );
    assert!(duplicate.stderr().contains("special modes require a separate directory"));
    for args in [
        &["--enable-auto-paste-p1"][..],
        &["--enable-native-editor-v1", r"D:\Synthetic\pinfeather-editor.exe"][..],
        &["--observe-jupyterlab-editor-v1", "abcdefghijklmnopabcdefghijklmnop", "http://127.0.0.1:8888"][..],
    ] {
        let mut duplicate = Host::start(&data, args);
        assert_eq!(duplicate.wait(Duration::from_secs(5)), Some(1));
        assert!(duplicate.stderr().contains("special modes require a separate directory"), "{args:?}");
    }
}

#[test]
fn distinct_profiles_both_start_storage() {
    let root = root();
    let first = root.join("first");
    let second = root.join("second");
    let mut one = Host::start(&first, &[]);
    let mut two = Host::start(&second, &[]);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !(first.join("history.sqlite3").exists() && second.join("history.sqlite3").exists()) {
        let exits = (one.0.try_wait().unwrap(), two.0.try_wait().unwrap());
        assert!(
            exits == (None, None) && Instant::now() < deadline,
            "both profiles should initialize storage, observed {exits:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(one.0.try_wait().unwrap().is_none());
    assert!(two.0.try_wait().unwrap().is_none());
}

#[test]
fn ordinary_duplicate_gets_a_window_result_and_a_fresh_launch_can_replace_the_host() {
    let data = root().join("profile");
    let host = Host::start(&data, &[]);
    wait_for_storage(&data);
    let mut duplicate = Host::start(&data, &[]);
    let exit = duplicate.wait(Duration::from_secs(12));
    assert!(exit.is_some(), "secondary exceeded its activation budget");
    let stderr = duplicate.stderr();
    assert!(
        exit == Some(0) || (exit == Some(1) && stderr.contains("VisibleUnfocused")),
        "expected the incumbent's window result, got exit={exit:?}: {stderr}"
    );

    drop(host);
    // A replacement must get far enough through the normal entry point to initialize WebView.
    let output = data.parent().unwrap().join("restart.jsonl");
    Host::measured(&data, &output).wait_for_native_entry(&output);
}

#[test]
fn two_simultaneous_product_launches_only_write_the_winners_measurement() {
    let root = root();
    let profile = root.join("new-profile");
    let one = root.join("one.jsonl");
    let two = root.join("two.jsonl");
    let mut a = Host::measured(&profile, &one);
    let mut b = Host::measured(&profile, &two);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let a_exit = a.0.try_wait().unwrap();
        let b_exit = b.0.try_wait().unwrap();
        match (a_exit, b_exit) {
            (Some(loser), None) => {
                assert_eq!(loser.code(), Some(1));
                assert!(a.stderr().contains("special modes require a separate directory"));
                assert!(!one.exists());
                b.wait_for_native_entry(&two);
                return;
            }
            (None, Some(loser)) => {
                assert_eq!(loser.code(), Some(1));
                assert!(b.stderr().contains("special modes require a separate directory"));
                assert!(!two.exists());
                a.wait_for_native_entry(&one);
                return;
            }
            _ => assert!(a_exit.is_none() && Instant::now() < deadline, "expected one winner"),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn bare_launch_still_requires_a_data_directory() {
    let output = Command::new(env!("CARGO_BIN_EXE_pinfeather")).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8(output.stderr).unwrap().contains("--data-dir"));
}
