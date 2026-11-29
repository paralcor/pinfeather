use super::{arm, browser_pipe_pid, creation_time, pipe_server_pid, process_image, EdgeWindow, ReturnFailure};
use crate::auto_paste::editor::broker::{browser_launch, AwaitHello, CaptureExpectation};
use crate::auto_paste::editor::transport::{MAX_CONTROL_FRAME, MAX_OPERATION_FRAME};
use serde::{Deserialize, Serialize};
use std::{
    io,
    mem::size_of_val,
    os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        DuplicateHandle, DUPLICATE_SAME_ACCESS, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND,
        ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING,
        ERROR_PIPE_NOT_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
    },
    Security::{
        AddAccessAllowedAce, GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor,
        IsValidSid, SetSecurityDescriptorDacl, TokenLogonSid, ACL, ACL_REVISION, SECURITY_ATTRIBUTES,
        SECURITY_DESCRIPTOR, TOKEN_GROUPS, TOKEN_QUERY,
    },
    Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_GENERIC_READ,
        FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
        SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    },
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PeekNamedPipe, SetNamedPipeHandleState,
            PIPE_NOWAIT, PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE,
        },
        Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, WaitForSingleObject,
            PROCESS_DUP_HANDLE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        },
    },
};

mod observation;

const VERSION: u8 = 1;
const OFFER_ACCEPTED: u8 = 1;
const OBSERVE_EDITOR: u8 = 2;
const OBSERVE_EDITOR_COMMIT: u8 = 3;
const MAX_OFFER: usize = 512;
const STARTUP: Duration = Duration::from_secs(2);
const STANDBY: Duration = Duration::from_secs(60);
const MAX_LIFETIME: Duration = Duration::from_secs(30);
pub(super) const OBSERVATION_LEASE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(10);
const STANDBY_POLL: Duration = Duration::from_millis(100);
const PIPE_CLIENT_ACCESS: u32 = FILE_GENERIC_READ | FILE_WRITE_DATA | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
    version: u8,
    args: [String; 2],
    process_created: u64,
    input: usize,
    output: usize,
}

impl Offer {
    fn valid(&self) -> bool {
        self.version == VERSION && self.process_created != 0 && self.input != self.output
            && valid_source_handle(self.input) && valid_source_handle(self.output)
            && browser_launch(&self.args).is_some()
    }
}

fn valid_source_handle(value: usize) -> bool {
    // Windows kernel handles shared between processes use the low 32 bits.
    // Pseudo handles and null must never be accepted as source handles.
    value > 0 && value <= i32::MAX as usize && value % 4 == 0
}

fn pipe_name(browser_pid: u32) -> Vec<u16> {
    format!(r"\\.\pipe\Pinfeather.EditorHandoff.v1.{browser_pid}")
        .encode_utf16().chain([0]).collect()
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "editor handoff refused")
}

fn wait_interval(deadline: Instant) -> io::Result<()> {
    wait_for_poll(deadline, POLL)
}

fn wait_for_poll(deadline: Instant, interval: Duration) -> io::Result<()> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    thread::sleep(remaining.min(interval));
    Ok(())
}

fn require_time(deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(())
}

fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn code(error: &io::Error) -> u32 {
    error.raw_os_error().unwrap_or_default() as u32
}

// The running image is pinned, with no fallback to matching just the basename.
fn pin_peer(pid: u32, rights: u32) -> io::Result<OwnedHandle> {
    if pid == 0 || pid == std::process::id() {
        return Err(denied());
    }
    let process = owned(unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | rights, 0, pid)
    })?;
    let ours = process_image(unsafe { GetCurrentProcess() }).ok_or_else(denied)?;
    let theirs = process_image(process.as_raw_handle()).ok_or_else(denied)?;
    if !ours.eq_ignore_ascii_case(&theirs) || !still_running(&process) {
        return Err(denied());
    }
    Ok(process)
}

fn still_running(process: &OwnedHandle) -> bool {
    unsafe { WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

// This short local control pipe uses nonblocking message I/O. The relay only
// exchanges browser stdio frames when the app explicitly asks to observe.
pub(crate) fn run(args: [String; 2]) -> io::Result<()> {
    let input = io::stdin();
    let output = io::stdout();
    let input = input.as_handle();
    let output = output.as_handle();
    let started = Instant::now();
    let browser = browser_pipe_pid(input, output).ok_or_else(denied)?;
    let offer = Offer {
        version: VERSION,
        args,
        process_created: creation_time(unsafe { GetCurrentProcess() }).ok_or_else(denied)?,
        input: input.as_raw_handle() as usize,
        output: output.as_raw_handle() as usize,
    };
    if !offer.valid() {
        return Err(denied());
    }
    let bytes = serde_json::to_vec(&offer)?;
    if bytes.len() > MAX_OFFER {
        return Err(denied());
    }

    let (pipe, standby) = open_client(browser, input, started)?;
    let connected = Instant::now();
    let startup = if standby { connected + STARTUP } else { started + STARTUP };
    let server_pid = pipe_server_pid(pipe.as_handle()).ok_or_else(denied)?;
    let server = pin_peer(server_pid, 0)?;
    let mode = PIPE_NOWAIT | PIPE_READMODE_MESSAGE;
    let raw = pipe.as_raw_handle();
    if unsafe { SetNamedPipeHandleState(raw, &mode, null(), null()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    require_time(startup)?;
    write_message(raw, &bytes)?;

    // The app acknowledges adopted handles once. Its subsequent close
    // ends this connection. The lifetime limit also covers an abandoned app.
    let mut accepted = false;
    loop {
        let deadline = if accepted { connected + MAX_LIFETIME } else { startup };
        require_time(deadline)?;
        let mut byte = 0;
        let mut received = 0;
        if unsafe { ReadFile(raw, &mut byte, 1, &mut received, null_mut()) } != 0 {
            if accepted && received == 1 && matches!(byte, OBSERVE_EDITOR | OBSERVE_EDITOR_COMMIT) {
                require_time(startup)?;
                return observation::relay(
                    pipe, input, output, startup, connected + OBSERVATION_LEASE, standby, byte == OBSERVE_EDITOR_COMMIT,
                );
            }
            if accepted || received != 1 || byte != OFFER_ACCEPTED {
                return Err(denied());
            }
            require_time(startup)?;
            accepted = true;
            continue;
        }
        let error = io::Error::last_os_error();
        match code(&error) {
            ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED if accepted => return Ok(()),
            ERROR_NO_DATA if still_running(&server) => wait_interval(deadline)?,
            _ => return Err(error),
        }
    }
}

fn open_client(browser: u32, input: BorrowedHandle<'_>, started: Instant) -> io::Result<(OwnedHandle, bool)> {
    let name = pipe_name(browser);
    let mut deadline = started + STARTUP;
    let mut standby = false;
    loop {
        require_time(deadline)?;
        let open = owned(unsafe {
            CreateFileW(name.as_ptr(), PIPE_CLIENT_ACCESS, 0, null(), OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, null_mut())
        });
        match open {
            Err(error) if matches!(code(&error), ERROR_FILE_NOT_FOUND | ERROR_PIPE_BUSY) => {
                let raw = input.as_raw_handle();
                let mut bytes = [0; MAX_CONTROL_FRAME + 1];
                let mut length = 0;
                // Before handoff this is the sole reader of the browser input.
                if unsafe { PeekNamedPipe(raw, bytes.as_mut_ptr().cast(), bytes.len() as u32,
                    &mut length, null_mut(), null_mut()) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                if standby && length != 0 {
                    return Err(denied());
                }
                if !standby && observation::is_standby(&bytes[..length as usize]) {
                    // Read only the preface just seen by this sole reader.
                    let mut consumed = 0;
                    if unsafe { ReadFile(raw, bytes.as_mut_ptr(), length, &mut consumed, null_mut()) } == 0
                        || consumed != length
                    {
                        return Err(denied());
                    }
                    standby = true;
                    deadline = started + STANDBY;
                }
                wait_for_poll(deadline, if standby { STANDBY_POLL } else { POLL })?;
            }
            Ok(pipe) => return Ok((pipe, standby)),
            Err(error) => return Err(error),
        }
    }
}

pub(crate) struct Rendezvous {
    pipe: OwnedHandle,
    expected: CaptureExpectation,
    deadline: Instant,
}

impl Rendezvous {
    pub(crate) fn listen(expected: CaptureExpectation) -> io::Result<Self> {
        let deadline = expected.deadline.min(Instant::now() + STARTUP);
        require_time(deadline)?;
        let name = pipe_name(expected.window.pid);
        Ok(Self { pipe: create_local_pipe(&name)?, expected, deadline })
    }

    // The caller owns the short-lived foreground capture and runs this wait
    // away from the UI thread. One offer consumes the rendezvous.
    #[cfg(test)]
    pub(crate) fn accept(self) -> io::Result<BrowserConnection> {
        self.accept_while(&|| true)
    }

    pub(crate) fn accept_while(self, live: &impl Fn() -> bool) -> io::Result<BrowserConnection> {
        let raw = self.pipe.as_raw_handle();
        loop {
            require_live(self.deadline, live)?;
            if unsafe { ConnectNamedPipe(raw, null_mut()) } == 0 {
                let error = io::Error::last_os_error();
                match code(&error) {
                    ERROR_PIPE_CONNECTED => break,
                    ERROR_PIPE_LISTENING => (),
                    _ => return Err(error),
                }
            }
            wait_interval(self.deadline)?;
        }
        let mut pid = 0;
        if unsafe { GetNamedPipeClientProcessId(raw, &mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let relay = pin_peer(pid, PROCESS_DUP_HANDLE)?;
        let mut bytes = [0; MAX_OFFER];
        let packet = read_message(raw, &mut bytes, self.deadline, live)?;
        let offer: Offer = serde_json::from_slice(packet)?;
        if !offer.valid() {
            return Err(denied());
        }
        if !self.expected.matches_launch(&offer.args)
            || creation_time(relay.as_raw_handle()) != Some(offer.process_created)
            || !still_running(&relay)
        {
            return Err(denied());
        }
        let input = duplicate(&relay, offer.input)?;
        let output = duplicate(&relay, offer.output)?;
        if browser_pipe_pid(input.as_handle(), output.as_handle()) != Some(self.expected.window.pid) {
            return Err(denied());
        }
        require_live(self.deadline, live)?;
        write_message(raw, &[OFFER_ACCEPTED])?;
        Ok(BrowserConnection {
            relay, input, output, args: offer.args, expected: Some(self.expected), pipe: self.pipe,
        })
    }
}

fn write_message(pipe: HANDLE, bytes: &[u8]) -> io::Result<()> {
    let mut written = 0;
    let success = unsafe { WriteFile(pipe, bytes.as_ptr(), bytes.len() as u32, &mut written, null_mut()) };
    if success == 0 {
        return Err(io::Error::last_os_error());
    }
    if written as usize != bytes.len() {
        return Err(io::ErrorKind::WriteZero.into());
    }
    Ok(())
}

pub(crate) struct BrowserConnection {
    relay: OwnedHandle,
    input: OwnedHandle,
    output: OwnedHandle,
    args: [String; 2],
    expected: Option<CaptureExpectation>,
    pipe: OwnedHandle,
}

impl BrowserConnection {
    pub(crate) fn arm(&mut self) -> Option<AwaitHello<EdgeWindow<'_>>> {
        let expected = self.expected.take()?;
        if !still_running(&self.relay) {
            return None;
        }
        let (input, output) = self.handles();
        arm(expected, &self.args, input, output)
    }

    pub(crate) fn handles(&self) -> (BorrowedHandle<'_>, BorrowedHandle<'_>) {
        (self.input.as_handle(), self.output.as_handle())
    }

    pub(super) fn observe(mut self, capture_deadline: Instant, live: &impl Fn() -> bool) -> io::Result<BrowserObservation> {
        let pipe = self.pipe.as_raw_handle();
        let armed = self.arm().ok_or_else(denied)?;
        let check = observation::observe(pipe, armed, capture_deadline, live)?;
        Ok(BrowserObservation { pipe: self.pipe, check })
    }
}

pub(super) struct BrowserObservation {
    pipe: OwnedHandle,
    check: observation::ReturnCheck,
}

impl BrowserObservation {
    pub(super) fn verify_return(self, deadline: Instant, live: &impl Fn() -> bool) -> Result<(), ReturnFailure> {
        self.check.verify(self.pipe.as_raw_handle(), deadline, live)
    }
}

fn require_live(deadline: Instant, live: &impl Fn() -> bool) -> io::Result<()> {
    require_time(deadline)?;
    if !live() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    require_time(deadline)
}

fn read_message<'a>(
    pipe: HANDLE, bytes: &'a mut [u8], deadline: Instant, live: &impl Fn() -> bool,
) -> io::Result<&'a [u8]> {
    let mut length = 0;
    loop {
        require_live(deadline, live)?;
        let success = unsafe { ReadFile(pipe, bytes.as_mut_ptr(), bytes.len() as u32, &mut length, null_mut()) };
        if success != 0 {
            require_live(deadline, live)?;
            return bytes.get(..length as usize).ok_or_else(denied);
        }
        let error = io::Error::last_os_error();
        if code(&error) != ERROR_NO_DATA {
            return Err(error);
        }
        wait_interval(deadline)?;
    }
}

fn duplicate(process: &OwnedHandle, source: usize) -> io::Result<OwnedHandle> {
    let mut result = null_mut();
    let ok = unsafe {
        DuplicateHandle(process.as_raw_handle(), source as HANDLE, GetCurrentProcess(),
            &mut result, 0, 0, DUPLICATE_SAME_ACCESS)
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    owned(result)
}

fn create_local_pipe(name: &[u16]) -> io::Result<OwnedHandle> {
    let mut raw_token = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = owned(raw_token)?;
    let mut groups = [0usize; 64];
    let mut needed = 0;
    if unsafe { GetTokenInformation(token.as_raw_handle(), TokenLogonSid, groups.as_mut_ptr().cast(),
        size_of_val(&groups) as u32, &mut needed) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // A Windows logon SID is a single group with a bounded binary SID.
    let groups = unsafe { &*groups.as_ptr().cast::<TOKEN_GROUPS>() };
    if groups.GroupCount != 1 || groups.Groups[0].Sid.is_null() || unsafe { IsValidSid(groups.Groups[0].Sid) } == 0 {
        return Err(denied());
    }
    let mut acl = [0u32; 32];
    let acl_size = size_of_val(&acl) as u32;
    let acl = acl.as_mut_ptr().cast::<ACL>();
    let mut descriptor = SECURITY_DESCRIPTOR::default();
    let descriptor = (&mut descriptor as *mut SECURITY_DESCRIPTOR).cast();
    if unsafe {
        InitializeAcl(acl, acl_size, ACL_REVISION) == 0
            || AddAccessAllowedAce(acl, ACL_REVISION, PIPE_CLIENT_ACCESS, groups.Groups[0].Sid) == 0
            || InitializeSecurityDescriptor(descriptor, 1) == 0
            || SetSecurityDescriptorDacl(descriptor, 1, acl, 0) == 0
    } {
        return Err(io::Error::last_os_error());
    }
    let security = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    owned(unsafe {
        CreateNamedPipeW(name.as_ptr(), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1, MAX_OPERATION_FRAME as u32, MAX_CONTROL_FRAME as u32, 0, &security)
    })
}

#[cfg(test)]
pub(crate) mod tests;
