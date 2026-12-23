//! Single-session desktop host election and activation.
mod pipe;
pub(crate) mod profile;
pub(crate) mod window;

use crate::{
    config::HostArgs,
    measurement::{Clock, Qpc},
    platform::local_pipe::owned,
};
use profile::Profile;
use std::{
    io,
    os::windows::io::{AsRawHandle, OwnedHandle},
    path::Path,
    ptr::null,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, OnceLock,
    },
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{GetLastError, SetLastError, ERROR_ALREADY_EXISTS, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
};

const BUDGET: Duration = Duration::from_secs(10);
const STOP_BUDGET: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
struct Deadline(u64);

impl Deadline {
    fn frequency() -> io::Result<u64> {
        static FREQUENCY: OnceLock<u64> = OnceLock::new();
        if let Some(&frequency) = FREQUENCY.get() {
            return Ok(frequency);
        }
        let frequency = Qpc.frequency().map_err(|_| io::Error::other("QPC frequency unavailable"))?;
        Ok(*FREQUENCY.get_or_init(|| frequency))
    }

    fn now() -> io::Result<u64> {
        Qpc.now().map_err(|_| io::Error::other("QPC clock unavailable"))
    }

    fn after(duration: Duration) -> io::Result<Self> {
        let ticks = duration.as_nanos() * u128::from(Self::frequency()?) / 1_000_000_000;
        Ok(Self(Self::now()? + ticks as u64))
    }

    fn remaining(self) -> io::Result<Duration> {
        let ticks = self.0.checked_sub(Self::now()?).filter(|&ticks| ticks > 0)
            .ok_or(io::ErrorKind::TimedOut)?;
        let ns = u128::from(ticks) * 1_000_000_000 / u128::from(Self::frequency()?);
        Ok(Duration::from_nanos(ns as u64))
    }

    fn earlier(self, other: Self) -> Self {
        Self(self.0.min(other.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum WakeStatus {
    Starting = 1,
    Activated = 2,
    VisibleUnfocused = 3,
    Stopping = 4,
    ExitFailed = 5,
    Expired = 6,
    WindowUnavailable = 7,
}

pub(crate) struct WakeTicket {
    deadline: Deadline,
    cancelled: Arc<AtomicBool>,
}

impl WakeTicket {
    pub(crate) fn live(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire) && self.deadline.remaining().is_ok()
    }
}

type Dispatch = dyn Fn(WakeTicket, mpsc::SyncSender<WakeStatus>) -> bool + Send + Sync;
pub(crate) type Ready = Arc<OnceLock<Box<Dispatch>>>;

pub(crate) enum Launch {
    Primary(Primary),
    Activated,
}

pub(crate) struct Primary {
    listener: pipe::Listener,
    lease: InstanceLease,
}

impl Primary {
    pub(crate) fn data_dir(&self) -> &Path {
        self.lease.data_dir()
    }

    pub(crate) fn ready_slot(&self) -> Ready {
        self.listener.ready.clone()
    }

    pub(crate) fn into_exit_owner(self) -> (InstanceLease, impl FnMut()) {
        let Self { mut listener, lease } = self;
        (lease, move || listener.stop())
    }
}

struct ElectionGate(OwnedHandle);

impl ElectionGate {
    fn acquire(key: &str, deadline: Deadline) -> io::Result<Self> {
        let name = wide(&format!(r"Local\Pinfeather.Host.v1.{key}.Election"));
        let handle = owned(unsafe { CreateMutexW(null(), 0, name.as_ptr()) })?;
        let millis = deadline.remaining()?.as_millis() as u32 + 1;
        match unsafe { WaitForSingleObject(handle.as_raw_handle(), millis) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(handle)),
            WAIT_TIMEOUT => Err(io::ErrorKind::TimedOut.into()),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

impl Drop for ElectionGate {
    fn drop(&mut self) {
        unsafe { ReleaseMutex(self.0.as_raw_handle()) };
    }
}

fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain([0]).collect()
}

fn elect(key: &str) -> io::Result<Option<OwnedHandle>> {
    let name = wide(&format!(r"Local\Pinfeather.Host.v1.{key}"));
    unsafe { SetLastError(0) };
    let raw = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    // Read GetLastError before any other Win32 call. An existing object is an
    // observation only; the secondary never holds it while looking for the server.
    let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let token = owned(raw)?;
    if existed {
        drop(token);
        Ok(None)
    } else {
        Ok(Some(token))
    }
}

pub(crate) fn launch(args: &HostArgs) -> Result<Launch, String> {
    let special = args.measurement.is_some()
        || args.editor_observation.is_some()
        || args.enable_auto_paste_p1
        || args.native_editor.is_some();
    let profile = if args.isolated_preview {
        Profile::open_preview(&args.data_dir)
    } else {
        Profile::open(&args.data_dir)
    }.map_err(|e|format!("--data-dir {}: {e}", args.data_dir.display()))?;
    start_profile(profile, special, BUDGET).map_err(|error| format!("host activation: {error}"))
}

#[cfg(test)]
fn start(path: &Path, special: bool, budget: Duration) -> io::Result<Launch> {
    let profile = Profile::open(path)
        .map_err(|error| io::Error::other(format!("--data-dir {}: {error}", path.display())))?;
    start_profile(profile, special, budget)
}

fn start_profile(profile: Profile, special: bool, budget: Duration) -> io::Result<Launch> {
    let deadline = Deadline::after(budget)?;
    let gate = ElectionGate::acquire(&profile.digest, deadline)?;
    deadline.remaining()?;
    let token = elect(&profile.digest)?;
    if token.is_none() && special {
        return Err(io::Error::other("a host already uses this --data-dir; special modes require a separate directory"));
    }
    let session = pipe::session(std::process::id())?;
    let name = pipe_name(&profile.digest, session);
    if let Some(token) = token {
        // Publish a Starting endpoint while the election is serialized. A
        // secondary opens its connection under the same gate, so even a crash
        // between observing the token and opening the pipe cannot reroute it.
        let listener = pipe::Listener::start(&name)?;
        return Ok(Launch::Primary(Primary { listener, lease: InstanceLease { _token: token, profile } }));
    }
    let client = pipe::Client::connect(&name, deadline)?;
    drop(gate);
    client.activate(session, deadline)?;
    Ok(Launch::Activated)
}

fn pipe_name(key: &str, session: u32) -> Vec<u16> {
    wide(&format!(r"\\.\pipe\Pinfeather.Host.v1.{session}.{key}"))
}

pub(crate) struct InstanceLease {
    _token: OwnedHandle,
    profile: Profile,
}

impl InstanceLease {
    #[cfg(feature = "test-fixtures")]
    pub(crate) fn acquire(path: &Path) -> io::Result<Option<Self>> {
        let profile = Profile::open(path)?;
        let _gate = ElectionGate::acquire(&profile.digest, Deadline::after(BUDGET)?)?;
        Ok(elect(&profile.digest)?.map(|token| Self { _token: token, profile }))
    }

    pub(crate) fn data_dir(&self) -> &Path {
        &self.profile.path
    }
}

#[cfg(test)]
mod tests;
