//! One explicit LAN peer. Commands serialize transitions, while the worker
//! owns its socket until joined. Never hold service locks across Mailbox calls.
mod link;
mod network;
mod transport;
mod vault;
mod worker;

pub(crate) use link::{Envelope, MAX_BODY_BYTES};
use serde::{Deserialize, Serialize};
use std::io::{self, ErrorKind};
use std::net::SocketAddrV4;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use vault::{Mode, Profile, Vault};

pub(crate) trait Mailbox: Send + Sync {
    // Only fresh, mutually confirmed pairing may replace a previous queue.
    fn bind(&self, pair: &str) -> io::Result<()>;
    fn activate(&self, pair: &str, active: bool) -> io::Result<()>;
    fn revoke(&self, pair: &str) -> io::Result<()>;
    fn next(&self, pair: &str) -> io::Result<Option<Envelope>>;
    fn accept(&self, pair: &str, msg: Envelope) -> io::Result<()>;
    fn ack(&self, pair: &str, seq: u64) -> io::Result<()>;
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Action {
    Listen { address: String },
    Connect { address: String },
    Confirm { code: String },
    Pause {},
    Resume {},
    Revoke {},
    Cancel {},
    Relocate { address: String },
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Role {
    Listen,
    Connect,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub(crate) phase: &'static str,
    pub(crate) role: Option<Role>,
    pub(crate) address: Option<String>,
    pub(crate) code: Option<String>,
    pub(crate) paired: bool,
    pub(crate) local_confirmed: bool,
    pub(crate) peer_confirmed: bool,
    pub(crate) remaining_seconds: Option<u64>,
    pub(crate) actions: Vec<&'static str>,
    pub(crate) error: Option<&'static str>,
}

impl Status {
    fn for_target(role: Role, address: SocketAddrV4, paired: bool) -> Self {
        Self {
            phase: "connecting", role: Some(role), address: Some(address.to_string()),
            paired, ..Self::default()
        }
    }

    fn actions(&self) -> Vec<&'static str> {
        match self.phase {
            "unpaired" => vec!["listen", "connect"],
            "verifying" if !self.local_confirmed => vec!["confirm", "cancel"],
            "verifying" => vec!["cancel"],
            "listening" | "connecting" if !self.paired => vec!["cancel"],
            "listening" | "connecting" | "reconnecting" | "connected" =>
                vec!["pause", "relocate", "revoke"],
            "paused" => vec!["resume", "relocate", "revoke"],
            "error" if self.paired || self.error == Some("config") => vec!["revoke"],
            "error" => vec!["listen", "connect", "cancel"],
            _ => vec![],
        }
    }
}

struct State {
    view: Status,
    expires: Option<Instant>,
    active: Option<String>,
}

impl State {
    fn set(&mut self, phase: &'static str, error: Option<&'static str>) {
        self.view.phase = phase;
        self.view.error = error;
        self.expires = None;
        self.view.code = None;
        self.view.local_confirmed = false;
        self.view.peer_confirmed = false;
    }
}

struct Core {
    mailbox: Arc<dyn Mailbox>,
    state: Mutex<State>,
    vault: Mutex<Vault>,
    test: bool,
}

impl Core {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn device(&self) -> Option<Profile> {
        self.vault.lock().unwrap().device.clone()
    }

    fn save(&self, profile: Option<Profile>) -> io::Result<()> {
        let result = self.vault.lock().unwrap().save(profile);
        if result.is_err() {
            self.fail("config");
        }
        result
    }

    fn fail(&self, error: &'static str) {
        let mut state = self.state();
        state.active = None;
        state.set("error", Some(error));
    }

    fn storage<T>(&self, result: io::Result<T>) -> io::Result<T> {
        if result.is_err() {
            self.fail("storage");
        }
        result
    }
}

struct Worker {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

pub(crate) struct Service {
    core: Arc<Core>,
    worker: Mutex<Option<Worker>>,
    busy: AtomicBool,
    closed: AtomicBool,
}

impl Service {
    pub(crate) fn open(data_dir: PathBuf, mailbox: Arc<dyn Mailbox>) -> Self {
        Self::load(data_dir, mailbox, false)
    }

    #[cfg(test)]
    pub(crate) fn open_loopback(data_dir: PathBuf, mailbox: Arc<dyn Mailbox>) -> Self {
        let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap());
        assert!(root.is_absolute() && data_dir.is_absolute());
        assert!(data_dir.canonicalize().unwrap().starts_with(root.canonicalize().unwrap()));
        Self::load(data_dir, mailbox, true)
    }

    fn load(data_dir: PathBuf, mailbox: Arc<dyn Mailbox>, test: bool) -> Self {
        let (vault, valid) = Vault::load(data_dir, test);
        let service = Self {
            core: Arc::new(Core {
                mailbox,
                state: Mutex::new(State {
                    view: Status { phase: "unpaired", ..Status::default() },
                    active: None, expires: None,
                }),
                vault: Mutex::new(vault),
                test,
            }),
            worker: Mutex::new(None),
            busy: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        };
        if !valid {
            service.core.fail("config");
        } else if let Some(profile) = service.core.device() {
            // Errors are also published through status. Never fall back to pairing.
            let _ = service.restore(profile);
        }
        service
    }

    fn restore(&self, profile: Profile) -> io::Result<()> {
        let core = &self.core;
        core.state().view = Status::for_target(profile.role, profile.address, true);
        match profile.mode {
            Mode::Pending | Mode::Revoking => core.fail("binding"),
            Mode::Paused => {
                core.storage(core.mailbox.activate(&profile.pair, false))?;
                core.state().set("paused", None);
            }
            Mode::Active => {
                core.storage(core.mailbox.activate(&profile.pair, true))?;
                core.state().active = Some(profile.pair.clone());
                self.start(profile.role, profile.address, Some(profile))?;
            }
        }
        Ok(())
    }

    pub(crate) fn status(&self) -> Status {
        let state = self.core.state();
        let mut view = state.view.clone();
        view.remaining_seconds = state.expires.map(|until| {
            until.saturating_duration_since(Instant::now()).as_secs_f64().ceil() as u64
        });
        view.actions = view.actions();
        if self.closed.load(Ordering::Acquire) {
            view.actions.clear();
        }
        view
    }

    pub(crate) fn active_pair(&self) -> Option<String> {
        if self.closed.load(Ordering::Acquire) {
            return None;
        }
        self.core.state().active.clone()
    }

    pub(crate) fn apply(&self, action: Action) -> io::Result<Status> {
        if self.busy.swap(true, Ordering::AcqRel) {
            return Err(ErrorKind::WouldBlock.into());
        }
        struct Release<'a>(&'a AtomicBool);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _release = Release(&self.busy);
        if self.closed.load(Ordering::Acquire) {
            return Err(ErrorKind::NotConnected.into());
        }
        self.transition(action)?;
        Ok(self.status())
    }

    fn transition(&self, action: Action) -> io::Result<()> {
        let core = &self.core;
        let (name, input) = match &action {
            Action::Listen { address } => ("listen", Some(address)),
            Action::Connect { address } => ("connect", Some(address)),
            Action::Relocate { address } => ("relocate", Some(address)),
            Action::Confirm { .. } => ("confirm", None),
            Action::Pause {} => ("pause", None),
            Action::Resume {} => ("resume", None),
            Action::Cancel {} => ("cancel", None),
            Action::Revoke {} => ("revoke", None),
        };
        let address = input.map(|s| network::parse(s, core.test)).transpose()?;
        let damaged;
        {
            let mut state = core.state();
            if !state.view.actions().contains(&name) {
                return Err(ErrorKind::InvalidInput.into());
            }
            if let Action::Confirm { code } = action {
                if state.view.code.as_ref() != Some(&code)
                    || !state.expires.is_some_and(|until| Instant::now() < until)
                {
                    return Err(ErrorKind::PermissionDenied.into());
                }
                state.view.local_confirmed = true;
                return Ok(());
            }
            damaged = state.view.error == Some("config") && !state.view.paired;
            state.active = None;
            state.set("stopping", None);
        }

        // No old worker may mutate storage after a successful transition.
        if let Err(error) = self.stop_worker(Instant::now() + Duration::from_secs(3)) {
            // Keep a timed-out pause or revocation inert across restart. The
            // worker remains owned until a later successful join.
            if matches!(action, Action::Pause {} | Action::Revoke {}) {
                if let Some(mut profile) = core.device() {
                    profile.mode = if name == "pause" { Mode::Paused } else { Mode::Revoking };
                    core.save(Some(profile))?;
                }
            }
            return Err(error);
        }
        match action {
            Action::Listen { .. } | Action::Connect { .. } => {
                let role = if name == "listen" { Role::Listen } else { Role::Connect };
                self.start(role, address.unwrap(), None)?;
            }
            Action::Cancel {} => {
                core.state().view = Status { phase: "unpaired", ..Status::default() };
            }
            Action::Revoke {} => {
                if let Some(mut profile) = core.device() {
                    profile.mode = Mode::Revoking;
                    let saved = core.save(Some(profile.clone()));
                    let disabled = core.mailbox.activate(&profile.pair, false);
                    saved?;
                    core.storage(disabled)?;
                    core.storage(core.mailbox.revoke(&profile.pair))?;
                } else if damaged && core.vault.lock().unwrap().can_reset_corrupt() {
                    // Only explicit recovery of an unreadable record can clear all queues.
                    if let Err(error) = core.mailbox.revoke("") {
                        core.fail("config");
                        return Err(error);
                    }
                } else {
                    core.fail("config");
                    return Err(ErrorKind::InvalidData.into());
                }
                core.save(None)?;
                core.state().view = Status { phase: "unpaired", ..Status::default() };
            }
            Action::Pause {} | Action::Resume {} | Action::Relocate { .. } => {
                let mut profile = core.device().ok_or(ErrorKind::NotConnected)?;
                match action {
                    Action::Pause {} => profile.mode = Mode::Paused,
                    Action::Resume {} => profile.mode = Mode::Active,
                    _ => profile.address = address.unwrap(),
                }
                if let Err(error) = core.save(Some(profile.clone())) {
                    let _ = core.mailbox.activate(&profile.pair, false);
                    return Err(error);
                }
                self.restore(profile)?;
            }
            Action::Confirm { .. } => unreachable!(),
        }
        Ok(())
    }

    fn start(&self, role: Role, address: SocketAddrV4, saved: Option<Profile>) -> io::Result<()> {
        let mut slot = self.worker.lock().unwrap();
        if self.closed.load(Ordering::Acquire) || slot.is_some() {
            return Err(ErrorKind::Interrupted.into());
        }
        let core = Arc::clone(&self.core);
        core.state().view = Status::for_target(role, address, saved.is_some());
        let stop = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&stop);
        let handle = thread::Builder::new().name("pinfeather-lan".into()).spawn(move || {
            let guard = Arc::clone(&core);
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                worker::run(core, signal, role, address, saved)
            })).is_err() {
                guard.fail("thread");
            }
        });
        match handle {
            Ok(handle) => {
                *slot = Some(Worker { stop, handle });
                Ok(())
            }
            Err(error) => {
                self.core.fail("thread");
                Err(error)
            }
        }
    }

    fn request_stop(&self) {
        if let Some(worker) = self.worker.lock().unwrap().as_ref() {
            worker.stop.store(true, Ordering::Release);
            worker.handle.thread().unpark();
        }
    }

    fn stop_worker(&self, deadline: Instant) -> io::Result<()> {
        self.request_stop();
        loop {
            {
                let mut slot = self.worker.lock().unwrap();
                let Some(worker) = slot.as_ref() else { return Ok(()) };
                if worker.handle.is_finished() {
                    let worker = slot.take().unwrap();
                    return worker.handle.join().map_err(|_| {
                        self.core.fail("thread");
                        io::Error::other("LAN worker failed")
                    });
                }
            }
            self.wait_tick(deadline)?;
        }
    }

    fn wait_tick(&self, deadline: Instant) -> io::Result<()> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            self.core.fail("shutdown");
            return Err(ErrorKind::TimedOut.into());
        }
        thread::sleep(remaining.min(Duration::from_millis(10)));
        Ok(())
    }

    pub(crate) fn shutdown(&self, deadline: Instant) -> io::Result<()> {
        self.closed.store(true, Ordering::Release);
        self.request_stop();
        while self.busy.load(Ordering::Acquire) {
            self.wait_tick(deadline)?;
        }
        {
            let mut state = self.core.state();
            state.active = None;
            state.set("stopping", None);
        }
        self.stop_worker(deadline)?;
        self.core.state().set("stopped", None);
        Ok(())
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.request_stop();
    }
}

#[cfg(test)]
mod tests;
