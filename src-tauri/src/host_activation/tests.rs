use super::*;
use crate::{
    measurement::NativeState,
    residency::{CleanupError, Residency, ResidencyEffects, ResidencySnapshot},
};
use std::{
    fs,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Mutex,
    thread,
    time::Instant,
};
use window::MainWindow;

pub(super) fn test_root() -> PathBuf {
    let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap())
        .join(format!("activation-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    root
}

pub(super) fn primary(path: &Path) -> Primary {
    match start(path, false, BUDGET).unwrap() {
        Launch::Primary(primary) => primary,
        Launch::Activated => panic!("fixture lost uncontended election"),
    }
}

pub(super) fn ready(primary: &Primary, dispatch: impl Fn(WakeTicket, mpsc::SyncSender<WakeStatus>) -> bool + Send + Sync + 'static) {
    assert!(primary.ready_slot().set(Box::new(dispatch)).is_ok());
}

fn ticket(budget: Duration) -> WakeTicket {
    WakeTicket { deadline: Deadline::after(budget).unwrap(), cancelled: Arc::new(AtomicBool::new(false)) }
}

struct Window {
    calls: Mutex<Vec<&'static str>>,
    failure: Option<&'static str>,
    state: Option<NativeState>,
}

impl Window {
    fn new(failure: Option<&'static str>, state: Option<NativeState>) -> Self {
        Self { calls: Mutex::new(Vec::new()), failure, state }
    }

    fn record(&self, step: &'static str) -> bool {
        self.calls.lock().unwrap().push(step);
        self.failure != Some(step)
    }
}

impl MainWindow for Window {
    fn unminimize(&self) -> bool { self.record("unminimize") }
    fn show(&self) -> bool { self.record("show") }
    fn set_focus(&self) -> bool { self.record("set_focus") }
    fn state(&self) -> Option<NativeState> {
        self.record("verify");
        self.state
    }
}

const FOCUSED: NativeState = NativeState { exists: true, visible: true, minimized: false, focused: true };

#[test]
fn activation_checks_each_effect_and_actual_window_state() {
    use WakeStatus::*;
    let cases = [
        (None, Some(FOCUSED), Activated, 4),
        (Some("unminimize"), Some(FOCUSED), WindowUnavailable, 1),
        (Some("show"), Some(FOCUSED), WindowUnavailable, 2),
        (Some("set_focus"), Some(FOCUSED), WindowUnavailable, 4),
        (Some("set_focus"), Some(NativeState { focused: false, ..FOCUSED }), VisibleUnfocused, 4),
        (None, Some(NativeState { focused: false, ..FOCUSED }), VisibleUnfocused, 4),
        (None, Some(NativeState { visible: false, ..FOCUSED }), WindowUnavailable, 4),
        (None, Some(NativeState { minimized: true, ..FOCUSED }), WindowUnavailable, 4),
        (None, Some(NativeState { exists: false, ..FOCUSED }), WindowUnavailable, 4),
        (None, None, WindowUnavailable, 4),
    ];
    let ordered = ["unminimize", "show", "set_focus", "verify"];
    for (failure, state, expected, calls) in cases {
        let window = Window::new(failure, state);
        assert_eq!(Residency::new().activate_main(&ticket(BUDGET), Some(&window)), expected);
        assert_eq!(*window.calls.lock().unwrap(), ordered[..calls]);
    }
}

#[test]
fn starting_waits_on_the_incumbent_until_ready() {
    let path = test_root().join("starting");
    let owner = primary(&path);
    let (done, result) = mpsc::channel();
    let secondary = thread::spawn(move || {
        done.send(start(&path, false, BUDGET).map(|r| matches!(r, Launch::Activated))).unwrap();
    });
    // A connected endpoint reports Starting before a handler is published.
    assert!(matches!(result.recv_timeout(Duration::from_millis(150)), Err(mpsc::RecvTimeoutError::Timeout)));
    assert!(fs::read_dir(owner.data_dir()).unwrap().next().is_none());
    ready(&owner, |ticket, reply| {
        assert!(ticket.live());
        reply.send(WakeStatus::Activated).is_ok()
    });
    assert!(result.recv_timeout(Duration::from_secs(2)).unwrap().unwrap());
    secondary.join().unwrap();
}

#[test]
fn starting_and_queued_ui_share_the_clients_deadline() {
    let path = test_root().join("timeout");
    let owner = primary(&path);
    let (queued, request) = mpsc::channel();
    let started = Instant::now();
    let secondary = thread::spawn(move || start(&path, false, BUDGET));
    assert!(matches!(request.recv_timeout(Duration::from_millis(150)), Err(mpsc::RecvTimeoutError::Timeout)));
    ready(&owner, move |ticket, reply| queued.send((ticket, reply)).is_ok());
    let (ticket, reply) = request.recv_timeout(Duration::from_secs(5)).unwrap();
    let result = secondary.join().unwrap();
    assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::TimedOut || error.kind() == io::ErrorKind::BrokenPipe));
    assert!(started.elapsed() >= BUDGET - Duration::from_millis(100));
    assert!(started.elapsed() < BUDGET + Duration::from_secs(2));
    let window = Window::new(None, Some(FOCUSED));
    assert_eq!(Residency::new().activate_main(&ticket, Some(&window)), WakeStatus::Expired);
    assert!(window.calls.lock().unwrap().is_empty());
    assert!(reply.send(WakeStatus::Activated).is_err());
}

#[test]
fn desktop_secondary_leaves_starting_profile_empty() {
    use crate::config::{parse_args, LaunchMode};

    let root = test_root();
    let path = root.join("profile");
    let owner = primary(&path);
    let output = root.join("measurement.jsonl");
    let data = ["--data-dir", path.to_str().unwrap(), "--start-paused"];
    let frequency = Deadline::frequency().unwrap().to_string();
    let measure = [
        "--measure-run-id", "synthetic", "--measure-output", output.to_str().unwrap(),
        "--measure-cold-start-qpc", "1", "--measure-qpc-frequency", &frequency,
    ];
    let LaunchMode::Host(special) = parse_args(data.into_iter().chain(measure).map(str::to_owned)).unwrap() else {
        panic!("expected desktop args");
    };
    assert!(launch(&special).is_err_and(|error| error.contains("special modes")));
    assert!(!output.exists());

    let LaunchMode::Host(ordinary) = parse_args(data.map(str::to_owned)).unwrap() else {
        panic!("expected desktop args");
    };
    ready(&owner, |_, reply| reply.send(WakeStatus::Activated).is_ok());
    assert!(matches!(launch(&ordinary), Ok(Launch::Activated)));
    assert!(fs::read_dir(path).unwrap().next().is_none(), "secondary entered desktop initialization");
}

#[test]
fn shutdown_cancels_listener_before_releasing_election_token() {
    let path = test_root().join("shutdown");
    let owner = primary(&path);
    let (queued, request) = mpsc::channel();
    ready(&owner, move |ticket, reply| queued.send((ticket, reply)).is_ok());
    let secondary_path = path.clone();
    let secondary = thread::spawn(move || start(&secondary_path, false, BUDGET));
    let (ticket, reply) = request.recv_timeout(Duration::from_secs(2)).unwrap();
    let (lease, mut stop) = owner.into_exit_owner();
    stop();
    assert!(secondary.join().unwrap().is_err());
    assert!(!ticket.live());
    assert!(reply.send(WakeStatus::Activated).is_err());
    assert!(start(&path, false, BUDGET).is_err());
    drop(lease);
    let _replacement = primary(&path);
}

struct Exit {
    entered: mpsc::Sender<()>,
    finish: Mutex<mpsc::Receiver<bool>>,
}

impl ResidencyEffects for Exit {
    fn tray_available(&self) -> Result<bool, String> { Ok(false) }
    fn show_main(&self) -> Result<(), String> { Ok(()) }
    fn hide_main(&self) -> Result<(), String> { Ok(()) }
    fn seal(&self, _: Instant) {}
    fn cleanup(&self, _: Instant) -> Result<(), CleanupError> {
        self.entered.send(()).unwrap();
        if self.finish.lock().unwrap().recv_timeout(Duration::from_secs(3)).unwrap() {
            Ok(())
        } else {
            Err(CleanupError { message: "synthetic cleanup failure".into(), terminal: false })
        }
    }
    fn publish(&self, _: &ResidencySnapshot) {}
    fn exit(&self) {}
}

fn wait_phase(residency: &Residency, wanted: &str) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while residency.snapshot().phase != wanted {
        assert!(Instant::now() < deadline, "never entered {wanted}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn queued_ui_rechecks_stopping_failed_and_exited_before_any_effect() {
    let path = test_root().join("phases");
    let owner = primary(&path);
    let (queued, requests) = mpsc::channel();
    ready(&owner, move |ticket, reply| queued.send((ticket, reply)).is_ok());
    let invoke = || {
        let path = path.clone();
        thread::spawn(move || start(&path, false, BUDGET))
    };
    let residency = Residency::new();
    let window = Window::new(None, Some(FOCUSED));
    let (entered, cleanup) = mpsc::channel();
    let (complete, finish) = mpsc::channel();
    let effects = Arc::new(Exit { entered, finish: Mutex::new(finish) });

    let contender = invoke();
    let (ticket, reply) = requests.recv_timeout(Duration::from_secs(2)).unwrap();
    residency.request_exit(effects.clone()).unwrap();
    cleanup.recv_timeout(Duration::from_secs(2)).unwrap();
    reply.send(residency.activate_main(&ticket, Some(&window))).unwrap();
    assert!(matches!(contender.join().unwrap(), Err(error) if error.to_string() == "Stopping"));
    complete.send(false).unwrap();
    wait_phase(&residency, "failed");
    let contender = invoke();
    let (ticket, reply) = requests.recv_timeout(Duration::from_secs(2)).unwrap();
    reply.send(residency.activate_main(&ticket, Some(&window))).unwrap();
    assert!(matches!(contender.join().unwrap(), Err(error) if error.to_string() == "ExitFailed"));

    residency.request_exit(effects).unwrap();
    cleanup.recv_timeout(Duration::from_secs(2)).unwrap();
    complete.send(true).unwrap();
    wait_phase(&residency, "exited");
    let contender = invoke();
    let (ticket, reply) = requests.recv_timeout(Duration::from_secs(2)).unwrap();
    reply.send(residency.activate_main(&ticket, Some(&window))).unwrap();
    assert!(matches!(contender.join().unwrap(), Err(error) if error.to_string() == "Stopping"));
    assert!(window.calls.lock().unwrap().is_empty());
}

#[test]
fn client_propagates_visible_unfocused_as_failure() {
    let path = test_root().join("focus");
    let owner = primary(&path);
    ready(&owner, |_, reply| reply.send(WakeStatus::VisibleUnfocused).is_ok());
    assert!(matches!(start(&path, false, BUDGET), Err(error) if error.to_string() == "VisibleUnfocused"));
}

#[test]
fn restore_pins_new_directory_and_parent_until_publication() {
    let parent = test_root();
    let dest = parent.join("restore");
    let leases = profile::create_restore_directory(&dest).unwrap();
    assert!(fs::rename(&dest, parent.join("other")).is_err());
    assert!(fs::rename(&parent, parent.with_extension("moved")).is_err());
    drop(leases);
    fs::rename(&dest, parent.join("other")).unwrap();
    fs::rename(&parent, parent.with_extension("moved")).unwrap();
}

#[test]
fn restore_accepts_preview_separators_but_not_parent_traversal() {
    use crate::store::Store;
    let root = test_root();
    let source = root.join("source.sqlite3");
    drop(Store::open(&source).unwrap());
    let bytes = fs::read(&source).unwrap();
    let original = root.join("new");
    assert!(Store::restore_to_new_directory(&source, &root.join(r"missing\..\new")).is_err());
    assert!(!original.exists());
    let forward = original.to_str().unwrap().replace('\\', "/");
    Store::restore_to_new_directory(&source, Path::new(&forward)).unwrap();
    assert!(original.join("history.sqlite3").is_file());
    Store::restore_to_new_directory(&source, &root.join("second\\")).unwrap();
    assert!(root.join("second").join("history.sqlite3").is_file());
    assert_eq!(fs::read(source).unwrap(), bytes);
}

#[test]
fn restore_refuses_a_junction_above_the_destination_before_writing() {
    use crate::store::Store;
    let root = test_root();
    let source = root.join("backup.sqlite3");
    drop(Store::open(&source).unwrap());
    let original = fs::read(&source).unwrap();
    let other = root.join("other");
    fs::create_dir(&other).unwrap();
    let alias = root.join("alias");
    assert!(Command::new("cmd.exe").args(["/d", "/c", "mklink", "/J"])
        .args([&alias, &other]).output().unwrap().status.success());
    let result = Store::restore_to_new_directory(&source, &alias.join("restore"));
    fs::remove_dir(&alias).unwrap();
    assert!(result.is_err());
    assert_eq!(fs::read(source).unwrap(), original);
    assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
}

#[test]
fn preview_start_refuses_a_junction_before_opening_history() {
    use crate::config::{parse_args, LaunchMode};
    let root = test_root();
    let original = root.join("daily");
    fs::create_dir(&original).unwrap();
    let history = original.join("history.sqlite3");
    fs::write(&history, b"original").unwrap();
    let alias = root.join("preview");
    assert!(Command::new("cmd.exe").args(["/d", "/c", "mklink", "/J"])
        .args([&alias, &original]).output().unwrap().status.success());
    let preview = |path: &Path| {
        let LaunchMode::Host(args) = parse_args(["--preview-data-dir".into(),path.display().to_string()]).unwrap()
            else {panic!("not host")};
        assert!(args.start_paused && args.isolated_preview);
        launch(&args)
    };
    assert!(preview(&alias).is_err());
    assert!(preview(&alias.join("sub")).is_err());
    assert!(!original.join("sub").exists());
    assert_eq!(fs::read(history).unwrap(), b"original");
    let fresh = root.join("fresh");
    assert!(matches!(preview(&fresh),Ok(Launch::Primary(_))));
    fs::hard_link(original.join("history.sqlite3"),fresh.join("history.sqlite3")).unwrap();
    assert!(preview(&fresh).is_err());
}

#[test]
fn directory_id_collapses_case_trailing_separator_and_junction() {
    let root = test_root();
    let path = root.join("Original");
    let owner = primary(&path);
    let alias = root.join("alias");
    let output = Command::new("cmd.exe").args(["/d", "/c", "mklink", "/J"])
        .args([&alias, &path]).output().unwrap();
    assert!(output.status.success(), "mklink /J failed: {output:?}");
    let variant = PathBuf::from(format!("{}\\", root.join("ORIGINAL").display()));
    for candidate in [&path, &alias, &variant] {
        assert_eq!(Profile::open(candidate).unwrap().digest, owner.lease.profile.digest);
        assert!(matches!(start(candidate, true, BUDGET), Err(error) if error.to_string().contains("special modes")));
    }
    assert_ne!(primary(&root.join("other")).lease.profile.digest, owner.lease.profile.digest);
    assert!(Profile::open(Path::new(r"\\invalid\unverified\synthetic")).is_err());
}

const FIXTURE_PATH: &str = "PINFEATHER_ACTIVATION_FIXTURE_PATH";
const FIXTURE_RESULT: &str = "PINFEATHER_ACTIVATION_FIXTURE_RESULT";
const FIXTURE_GO: &str = "PINFEATHER_ACTIVATION_FIXTURE_GO";

#[test]
#[ignore = "child entry for real process election fixtures"]
fn activation_process_fixture() {
    let path = std::env::var_os(FIXTURE_PATH).expect("activation fixture profile");
    let result = PathBuf::from(std::env::var_os(FIXTURE_RESULT).unwrap());
    if let Some(go) = std::env::var_os(FIXTURE_GO) {
        let go = PathBuf::from(go);
        fs::write(result.with_extension("ready"), []).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while !go.exists() {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(5));
        }
    }
    match start(Path::new(&path), true, BUDGET) {
        Ok(Launch::Primary(_owner)) => {
            fs::write(result, "primary").unwrap();
            // The test parent owns process termination. This fallback bounds
            // fixture lifetime even if the test runner is killed.
            thread::sleep(Duration::from_secs(30));
        }
        Err(error) if error.to_string().contains("special modes") => {
            fs::write(result, "secondary").unwrap();
        }
        _ => panic!("unexpected election outcome"),
    }
}

pub(super) struct FixtureProcess {
    child: Child,
    result: PathBuf,
}

impl FixtureProcess {
    pub(super) fn start(profile: &Path, result: PathBuf, go: Option<&Path>) -> Self {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--ignored", "--exact", "host_activation::tests::activation_process_fixture", "--test-threads=1"])
            .env(FIXTURE_PATH, profile).env(FIXTURE_RESULT, &result)
            .stdout(Stdio::null());
        if let Some(go) = go {
            command.env(FIXTURE_GO, go);
        } else {
            command.env_remove(FIXTURE_GO);
        }
        Self { child: command.spawn().unwrap(), result }
    }

    pub(super) fn result(&mut self) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match fs::read_to_string(&self.result).as_deref() {
                Ok(status @ ("primary" | "secondary")) => return status.into(),
                _ => {}
            }
            assert!(self.child.try_wait().unwrap().is_none() && Instant::now() < deadline, "fixture did not report");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for FixtureProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn concurrent_processes_create_a_new_root_and_only_one_passes_election() {
    let root = test_root();
    let profile = root.join("new").join("profile");
    let go = root.join("go");
    let mut a = FixtureProcess::start(&profile, root.join("a"), Some(&go));
    let mut b = FixtureProcess::start(&profile, root.join("b"), Some(&go));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !(root.join("a.ready").exists() && root.join("b.ready").exists()) {
        assert!(Instant::now() < deadline, "election fixtures did not reach the barrier");
        thread::sleep(Duration::from_millis(5));
    }
    fs::write(go, []).unwrap();
    let mut outcomes = [a.result(), b.result()];
    outcomes.sort();
    assert_eq!(outcomes, ["primary", "secondary"]);
    assert!(fs::read_dir(profile).unwrap().next().is_none());
}
