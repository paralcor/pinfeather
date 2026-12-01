//! Retire the bootstrap cohort if its host dies before building the WebViews.
use crate::host_activation::profile::Profile;
use std::{
    env, io,
    mem::{offset_of, size_of, size_of_val},
    os::windows::{ffi::OsStrExt, io::{AsRawHandle, FromRawHandle, OwnedHandle}},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CompareObjectHandles, DuplicateHandle, GetHandleInformation, GetLastError, SetLastError,
        ERROR_ALREADY_EXISTS, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, HANDLE, HANDLE_FLAG_INHERIT,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::SYNCHRONIZE,
    System::{
        JobObjects::{AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
            JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
            JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION},
        Threading::{CreateEventExW, CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess,
            GetExitCodeProcess, GetProcessId, InitializeProcThreadAttributeList, OpenProcess, QueryFullProcessImageNameW,
            SetEvent, UpdateProcThreadAttribute, WaitForMultipleObjects, WaitForSingleObject,
            CREATE_EVENT_MANUAL_RESET, CREATE_NO_WINDOW, EVENT_MODIFY_STATE, EXTENDED_STARTUPINFO_PRESENT,
            INFINITE, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, STARTUPINFOEXW},
    },
};

pub(crate) const GUARD_FLAG: &str = "--webview-startup-guard-v1";
const START_TIMEOUT: u32 = 4000;
const DISARM_TIMEOUT: u32 = 1000;
const RETIRE_BUDGET: Duration = Duration::from_secs(5);
const FENCE_BUDGET: Duration = Duration::from_secs(6);
const POLL: Duration = Duration::from_millis(20);
const RETIRE_ATTEMPTS: u8 = 3;
const JOB_QUERY_TERMINATE: u32 = 0x0004 | 0x0008; // JOB_OBJECT_QUERY | JOB_OBJECT_TERMINATE

pub(crate) struct Guard {
    child: OwnedHandle,
    disarm: OwnedHandle,
    _fence: OwnedHandle,
    _profile: Profile,
}

impl Guard {
    pub(crate) fn arm(data_directory: &Path) -> io::Result<Self> {
        // The loader's documented per-process override uses a different UDF.
        let directory = env::var_os("WEBVIEW2_USER_DATA_FOLDER")
            .filter(|value| !value.is_empty())
            .map_or_else(|| data_directory.to_path_buf(), PathBuf::from);
        let profile = Profile::open(&std::path::absolute(directory)?)?;
        let fence = reserve_profile(&profile.digest, FENCE_BUDGET)?;
        let ready = event()?;
        let disarm = event()?;
        let root = unsafe { GetCurrentProcess() };
        let job = owned(unsafe { CreateJobObjectW(null(), null()) })?;
        let inherited = [
            inherit(root, SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION)?,
            inherit(job.as_raw_handle(), JOB_QUERY_TERMINATE)?,
            inherit(ready.as_raw_handle(), SYNCHRONIZE | EVENT_MODIFY_STATE)?,
            inherit(disarm.as_raw_handle(), SYNCHRONIZE)?,
            inherit(fence.as_raw_handle(), SYNCHRONIZE | EVENT_MODIFY_STATE)?,
        ];
        // Spawn outside the new Job and before spawning any startup descendants.
        // The guard can exit on root death even if this process stops before enrolling.
        let child = spawn_guard(&env::current_exe()?, inherited.each_ref().map(AsRawHandle::as_raw_handle))?;
        drop(inherited);
        let armed = (|| {
            if unsafe { AssignProcessToJobObject(job.as_raw_handle(), root) } == 0 {
                return Err(io::Error::other(format!(
                    "cannot enroll host in the WebView startup Job (possibly an incompatible enclosing Job): {}",
                    io::Error::last_os_error()
                )));
            }
            await_ready(&ready, &child)
        })();
        if let Err(error) = armed {
            // No WebView has been launched. Let a partially started guard release its handles.
            unsafe { SetEvent(disarm.as_raw_handle()) };
            unsafe { WaitForSingleObject(child.as_raw_handle(), DISARM_TIMEOUT) };
            return Err(error);
        }
        Ok(Self { child, disarm, _fence: fence, _profile: profile })
    }

    pub(crate) fn check_live(&self) -> io::Result<()> {
        require_live(&self.child)
    }

    pub(crate) fn disarm(self) -> io::Result<()> {
        self.check_live()?;
        if unsafe { SetEvent(self.disarm.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let process = self.child.as_raw_handle();
        if unsafe { WaitForSingleObject(process, DISARM_TIMEOUT) } != WAIT_OBJECT_0 {
            return Err(io::Error::other("startup guard did not acknowledge disarm"));
        }
        let mut code = 0;
        if unsafe { GetExitCodeProcess(process, &mut code) } == 0 || code != 0 {
            return Err(io::Error::other("startup guard did not exit cleanly"));
        }
        Ok(())
    }
}

fn await_ready(ready: &OwnedHandle, child: &OwnedHandle) -> io::Result<()> {
    let handles = [ready.as_raw_handle(), child.as_raw_handle()];
    match wait_either(&handles, START_TIMEOUT) {
        WAIT_OBJECT_0 => require_live(child),
        status if status == WAIT_OBJECT_0 + 1 => Err(io::Error::other("startup guard exited before arming")),
        WAIT_TIMEOUT => Err(io::Error::new(io::ErrorKind::TimedOut, "startup guard did not arm")),
        _ => Err(io::Error::last_os_error()),
    }
}

fn require_live(child: &OwnedHandle) -> io::Result<()> {
    match unsafe { WaitForSingleObject(child.as_raw_handle(), 0) } {
        WAIT_TIMEOUT => Ok(()),
        WAIT_OBJECT_0 => Err(io::Error::other("startup guard exited before disarm")),
        _ => Err(io::Error::last_os_error()),
    }
}

fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn event() -> io::Result<OwnedHandle> {
    owned(unsafe { CreateEventExW(null(), null(), CREATE_EVENT_MANUAL_RESET, SYNCHRONIZE | EVENT_MODIFY_STATE) })
}

fn reserve_profile(key: &str, budget: Duration) -> io::Result<OwnedHandle> {
    let name: Vec<u16> = format!(r"Local\Pinfeather.WebViewStartup.v1.{key}").encode_utf16().chain([0]).collect();
    let deadline = Instant::now() + budget;
    loop {
        unsafe { SetLastError(0) };
        let raw = unsafe { CreateEventExW(null(), name.as_ptr(), CREATE_EVENT_MANUAL_RESET, SYNCHRONIZE | EVENT_MODIFY_STATE) };
        let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let fence = owned(raw)?;
        if !existed {
            return Ok(fence);
        }
        match unsafe { WaitForSingleObject(fence.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => return Err(io::Error::other("previous WebView startup Job retirement could not be confirmed")),
            WAIT_TIMEOUT => {},
            _ => return Err(io::Error::last_os_error()),
        }
        drop(fence);
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "previous WebView startup cleanup is still pending"));
        }
        thread::sleep(POLL);
    }
}

fn inherit(handle: HANDLE, access: u32) -> io::Result<OwnedHandle> {
    let current = unsafe { GetCurrentProcess() };
    let mut inherited = null_mut();
    if unsafe { DuplicateHandle(current, handle, current, &mut inherited, access, 1, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    owned(inherited)
}

fn spawn_guard(image: &Path, handles: [HANDLE; 5]) -> io::Result<OwnedHandle> {
    let path: Vec<u16> = image.as_os_str().encode_wide().chain([0]).collect();
    let mut command = vec![b'"' as u16];
    command.extend(image.as_os_str().encode_wide());
    command.extend(format!("\" {GUARD_FLAG}").encode_utf16());
    for handle in handles {
        command.extend(format!(" {:016x}", handle as usize).encode_utf16());
    }
    command.push(0);
    unsafe {
        let mut bytes = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
        let mut buffer = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let attributes = buffer.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
        if InitializeProcThreadAttributeList(attributes, 1, 0, &mut bytes) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut start = STARTUPINFOEXW::default();
        start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        start.lpAttributeList = attributes;
        let mut info = PROCESS_INFORMATION::default();
        let created = UpdateProcThreadAttribute(attributes, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handles.as_ptr().cast(), size_of_val(&handles), null_mut(), null_mut()) != 0 &&
            CreateProcessW(path.as_ptr(), command.as_mut_ptr(), null(), null(), 1,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW, null(), null(), &start.StartupInfo, &mut info) != 0;
        let error = (!created).then(io::Error::last_os_error);
        DeleteProcThreadAttributeList(attributes);
        if let Some(error) = error { return Err(error); }
        drop(owned(info.hThread)?);
        owned(info.hProcess)
    }
}

pub(crate) fn parse(args: &[String]) -> Result<[usize; 5], String> {
    let malformed = || "invalid WebView startup guard arguments".to_string();
    if args.len() != 6 || args[0] != GUARD_FLAG {
        return Err(malformed());
    }
    let mut handles = [0; 5];
    for (index, field) in args[1..].iter().enumerate() {
        if field.len() != 16 || !field.bytes().all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch)) {
            return Err(malformed());
        }
        let value = usize::from_str_radix(field, 16).map_err(|_| malformed())?;
        if value == 0 || value == usize::MAX || handles[..index].contains(&value) {
            return Err(malformed());
        }
        handles[index] = value;
    }
    Ok(handles)
}

pub fn entry(handles: [usize; 5]) -> io::Result<()> {
    // The private mode only uses process-local inherited capabilities, with no PID or path arguments.
    let handles = handles.map(|handle| handle as HANDLE);
    verify_inherited(&handles)?;
    let [root, job, ready, disarm, fence] = handles.map(|handle| unsafe { OwnedHandle::from_raw_handle(handle) });
    let current = unsafe { GetCurrentProcess() };
    let root = root.as_raw_handle();
    let job = job.as_raw_handle();
    let ready = ready.as_raw_handle();
    let disarm = disarm.as_raw_handle();
    if unsafe { GetProcessId(root) } != parent_id()? || image(root)? != image(current)? || member(current, job)? {
        return Err(io::Error::other("startup guard parent or Job identity mismatch"));
    }
    if unsafe { WaitForSingleObject(ready, 0) } != WAIT_TIMEOUT {
        return Err(io::Error::other("startup guard readiness event was already signaled"));
    }

    let deadline = Instant::now() + Duration::from_millis(START_TIMEOUT.into());
    let watched = [disarm, root];
    loop {
        match wait_either(&watched, POLL.as_millis() as u32) {
            status if status == WAIT_OBJECT_0 || status == WAIT_OBJECT_0 + 1 => return Ok(()),
            WAIT_TIMEOUT if Instant::now() < deadline => {},
            WAIT_TIMEOUT => return Err(io::Error::other("host did not join the startup Job")),
            _ => return Err(io::Error::last_os_error()),
        }
        if member(root, job)? {
            validate_authority(account(job)?, passive_limits(job)?)?;
            if unsafe { SetEvent(ready) } == 0 { return Err(io::Error::last_os_error()); }
            break;
        }
    }
    match wait_either(&watched, INFINITE) {
        WAIT_OBJECT_0 => Ok(()),
        status if status == WAIT_OBJECT_0 + 1 => retire(job, fence.as_raw_handle()),
        _ => Err(io::Error::last_os_error()),
    }
}

fn verify_inherited(handles: &[HANDLE; 5]) -> io::Result<()> {
    for (index, &handle) in handles.iter().enumerate() {
        let mut flags = 0;
        if unsafe { GetHandleInformation(handle, &mut flags) } == 0
            || flags & HANDLE_FLAG_INHERIT == 0
            || handles[..index].iter().any(|earlier| unsafe { CompareObjectHandles(*earlier, handle) } != 0)
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "startup guard requires distinct inherited capabilities"));
        }
    }
    Ok(())
}

fn passive_limits(job: HANDLE) -> io::Result<bool> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    if unsafe { QueryInformationJobObject(job, JobObjectExtendedLimitInformation,
        (&mut limits as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), size_of_val(&limits) as u32, null_mut()) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(limits.BasicLimitInformation.LimitFlags == 0)
}

fn wait_either(handles: &[HANDLE; 2], millis: u32) -> u32 {
    unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, millis) }
}

fn member(process: HANDLE, job: HANDLE) -> io::Result<bool> {
    let mut belongs = 0;
    if unsafe { IsProcessInJob(process, job, &mut belongs) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(belongs != 0)
}

fn account(job: HANDLE) -> io::Result<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> {
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    if unsafe { QueryInformationJobObject(job, JobObjectBasicAccountingInformation,
        (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(), size_of_val(&info) as u32, null_mut()) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn validate_authority(info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, passive: bool) -> io::Result<()> {
    if !passive || info.TotalProcesses != 1 || info.ActiveProcesses != 1 {
        return Err(io::Error::other("startup Job must be passive and contain only the current host"));
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum RetirementStep { Retired, Waiting, Refused }

#[derive(Default)]
struct RetirementAttempt {
    attempts: u8,
    submitted: bool,
    last_error: Option<io::Error>,
}

impl RetirementAttempt {
    fn advance(&mut self, active: io::Result<u32>, signaled: bool, terminate: impl FnOnce() -> io::Result<()>) -> RetirementStep {
        match active {
            Ok(0) => return if signaled { RetirementStep::Retired } else { RetirementStep::Waiting },
            Err(error) => {
                self.last_error = Some(io::Error::other(format!("cannot query startup Job accounting: {error}")));
                return RetirementStep::Waiting;
            }
            Ok(_) => {}
        }
        if self.submitted {
            self.last_error = None;
            return RetirementStep::Waiting;
        }
        if self.attempts == RETIRE_ATTEMPTS {
            return RetirementStep::Refused;
        }
        self.attempts += 1;
        match terminate() {
            Ok(()) => {
                self.submitted = true;
                self.last_error = None;
                RetirementStep::Waiting
            }
            Err(error) => {
                self.last_error = Some(io::Error::other(format!("startup Job termination refused: {error}")));
                if self.attempts == RETIRE_ATTEMPTS { RetirementStep::Refused } else { RetirementStep::Waiting }
            }
        }
    }
}

fn retire(job: HANDLE, fence: HANDLE) -> io::Result<()> {
    let deadline = Instant::now() + RETIRE_BUDGET;
    let mut attempt = RetirementAttempt::default();
    let mut members = Vec::new();
    let mut incomplete = None;
    loop {
        let signaled = all_signaled(&members);
        let outcome = attempt.advance(account(job).map(|info| info.ActiveProcesses), signaled, || {
            let mut binding = pin_job_members(job, &mut members);
            if binding.is_err() { binding = pin_job_members(job, &mut members); }
            submit_retirement(binding, &mut incomplete, || {
                if unsafe { TerminateJobObject(job, 1) } == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
            })
        });
        match outcome {
            RetirementStep::Retired => {
                if let Some(error) = incomplete {
                    eprintln!("pinfeather: WebView startup Job inactive with partial handle evidence: {error}");
                }
                return Ok(());
            }
            RetirementStep::Waiting if Instant::now() < deadline => thread::sleep(POLL),
            RetirementStep::Waiting | RetirementStep::Refused => break,
        }
    }
    let reason = attempt.last_error.unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "startup Job still has active members"));
    eprintln!("pinfeather: WebView startup retirement: {reason}");
    if let Some(error) = &incomplete {
        eprintln!("pinfeather: cannot confirm all startup Job member handles: {error}");
    }
    if unsafe { SetEvent(fence) } == 0 {
        eprintln!("pinfeather: failed to publish startup fence status: {}", io::Error::last_os_error());
    }
    // Preserve the fence after terminal failure until the Job is inactive and every pinned handle signals.
    while !account(job).is_ok_and(|info| info.ActiveProcesses == 0) || !all_signaled(&members) {
        thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}

fn submit_retirement(binding: io::Result<()>, incomplete: &mut Option<io::Error>,
    terminate: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    // The immutable Job is the termination capability. Per-process pinning only proves completion.
    if let Err(error) = binding { *incomplete = Some(error); }
    terminate()
}

fn all_signaled(members: &[OwnedHandle]) -> bool {
    members.iter().all(|handle| unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } == WAIT_OBJECT_0)
}

fn pin_job_members(job: HANDLE, held: &mut Vec<OwnedHandle>) -> io::Result<()> {
    // The old Job can account a terminating process as inactive before its original handle signals.
    // Bind members before sending the termination request. The individual handles grant only wait/query.
    for pid in job_process_ids(job)? {
        let raw = unsafe { OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        let handle = match owned(raw) {
            Ok(handle) => handle,
            Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => continue,
            Err(error) => return Err(error),
        };
        // A vanished member need not be held. A live PID must still refer to this exact Job.
        if unsafe { WaitForSingleObject(raw, 0) } == WAIT_OBJECT_0 { continue; }
        if !member(raw, job)? { return Err(io::Error::other("startup Job member changed while binding its process handle")); }
        if !held.iter().any(|earlier| unsafe { CompareObjectHandles(raw, earlier.as_raw_handle()) } != 0) {
            held.push(handle);
        }
    }
    Ok(())
}

fn job_process_ids(job: HANDLE) -> io::Result<Vec<u32>> {
    let header = offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList) / size_of::<usize>();
    for capacity in [16, 32, 64, 128, 256] {
        let mut buffer = vec![0usize; header + capacity];
        let result = unsafe { QueryInformationJobObject(job, JobObjectBasicProcessIdList,
            buffer.as_mut_ptr().cast(), size_of_val(buffer.as_slice()) as u32, null_mut()) };
        if result == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_MORE_DATA as i32) { continue; }
            return Err(error);
        }
        let list = unsafe { &*buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
        let count = list.NumberOfProcessIdsInList as usize;
        if count != list.NumberOfAssignedProcesses as usize || count > capacity { continue; }
        return buffer[header..header + count].iter().map(|&pid| {
            u32::try_from(pid).ok().filter(|&pid| pid != 0)
                .ok_or_else(|| io::Error::other("invalid startup Job process identity"))
        }).collect();
    }
    Err(io::Error::other("startup Job process list could not be confirmed"))
}

fn image(process: HANDLE) -> io::Result<Vec<u16>> {
    let mut name = vec![0; 32768];
    let mut length = name.len() as u32;
    if unsafe { QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut length) } == 0 {
        return Err(io::Error::last_os_error());
    }
    name.truncate(length as usize);
    Ok(name)
}

// The Toolhelp snapshot is used only to authenticate this process's own parent row.
#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    pid: u32,
    default_heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    priority: i32,
    flags: u32,
    image: [u16; 260],
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> HANDLE;
    fn Process32FirstW(snapshot: HANDLE, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: HANDLE, entry: *mut ProcessEntry) -> i32;
}

fn parent_id() -> io::Result<u32> {
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    let snapshot = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })?;
    let mut entry: ProcessEntry = unsafe { std::mem::zeroed() };
    entry.size = size_of_val(&entry) as u32;
    let mut found = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    while found != 0 {
        if entry.pid == std::process::id() {
            return Ok(entry.parent);
        }
        found = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    Err(io::Error::other("startup guard parent could not be authenticated"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_profile_is_fenced_until_the_last_owner_drops() {
        let key = uuid::Uuid::new_v4().simple().to_string();
        let first = reserve_profile(&key, Duration::ZERO).unwrap();
        let guard = inherit(first.as_raw_handle(), SYNCHRONIZE).unwrap();
        drop(first);
        assert_eq!(reserve_profile(&key, Duration::ZERO).unwrap_err().kind(), io::ErrorKind::TimedOut);
        let bystander = format!("{key}-other");
        reserve_profile(&bystander, Duration::ZERO).unwrap();
        drop(guard);
        reserve_profile(&key, Duration::ZERO).unwrap();
    }

    #[test]
    fn terminal_retirement_fence_refuses_new_start_until_released() {
        let key = uuid::Uuid::new_v4().simple().to_string();
        let fence = reserve_profile(&key, Duration::ZERO).unwrap();
        assert_ne!(unsafe { SetEvent(fence.as_raw_handle()) }, 0);
        for _ in 0..2 {
            let error = reserve_profile(&key, Duration::ZERO).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::Other);
            assert!(error.to_string().contains("retirement could not be confirmed"));
        }
        drop(fence);
        reserve_profile(&key, Duration::ZERO).unwrap();
    }

    #[test]
    fn retirement_recovers_from_transient_query_and_termination_failures() {
        let mut attempt = RetirementAttempt::default();
        assert_eq!(attempt.advance(Err(io::Error::other("query")), true, || panic!("no verified accounting")), RetirementStep::Waiting);
        assert_eq!(attempt.advance(Ok(1), true, || Err(io::Error::other("terminate"))), RetirementStep::Waiting);
        assert_eq!(attempt.advance(Ok(1), true, || Ok(())), RetirementStep::Waiting);
        assert_eq!(attempt.advance(Ok(1), false, || panic!("already submitted")), RetirementStep::Waiting);
        assert_eq!(attempt.advance(Ok(0), false, || panic!("original member has not signaled")), RetirementStep::Waiting);
        assert_eq!(attempt.advance(Ok(0), true, || panic!("already retired")), RetirementStep::Retired);
    }

    #[test]
    fn persistent_retirement_refusal_stops_termination_attempts() {
        let mut attempt = RetirementAttempt::default();
        for number in 1..=RETIRE_ATTEMPTS {
            let result = attempt.advance(Ok(1), true, || Err(io::Error::other("refused")));
            assert_eq!(result, if number == RETIRE_ATTEMPTS { RetirementStep::Refused } else { RetirementStep::Waiting });
        }
        assert!(attempt.last_error.as_ref().unwrap().to_string().contains("termination refused"));
        assert_eq!(attempt.advance(Ok(1), true, || panic!("retry limit")), RetirementStep::Refused);
        assert_eq!(attempt.advance(Ok(0), true, || panic!("late mutation")), RetirementStep::Retired);
    }

    #[test]
    fn incomplete_pinning_still_submits_exact_job_and_waits_for_retirement() {
        let mut attempt = RetirementAttempt::default();
        let mut incomplete = None;
        let mut submitted = false;
        let result = attempt.advance(Ok(1), true, || {
            submit_retirement(Err(io::Error::other("unavailable member handle")), &mut incomplete, || {
                submitted = true;
                Ok(())
            })
        });
        assert_eq!(result, RetirementStep::Waiting);
        assert!(submitted && incomplete.is_some());
        assert_eq!(attempt.advance(Ok(0), false, || panic!("late mutation")), RetirementStep::Waiting);
        assert_eq!(attempt.advance(Ok(0), true, || panic!("late mutation")), RetirementStep::Retired);
    }

    #[test]
    fn unsupported_or_shared_jobs_are_refused_before_arming() {
        for (total, active, passive, permitted) in [(0, 0, true, false), (1, 1, true, true),
            (1, 1, false, false), (2, 1, true, false), (2, 2, true, false)] {
            let info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION { TotalProcesses: total, ActiveProcesses: active,
                ..Default::default() };
            assert_eq!(validate_authority(info, passive).is_ok(), permitted);
        }
    }

    #[test]
    fn rejects_numeric_and_kernel_object_aliases() {
        let distinct = std::array::from_fn::<_, 5, _>(|_| {
            let event = event().unwrap();
            inherit(event.as_raw_handle(), SYNCHRONIZE).unwrap()
        });
        let handles = distinct.each_ref().map(AsRawHandle::as_raw_handle);
        verify_inherited(&handles).unwrap();
        let alias = inherit(handles[0], SYNCHRONIZE).unwrap();
        let mut aliased = handles;
        aliased[1] = alias.as_raw_handle();
        assert_ne!(aliased[0], aliased[1]);
        assert!(verify_inherited(&aliased).is_err());
        let mut fields = vec![GUARD_FLAG.to_owned()];
        fields.extend(handles.map(|handle| format!("{:016x}", handle as usize)));
        assert!(parse(&fields).is_ok());
        fields[1] = fields[2].clone();
        assert!(parse(&fields).is_err());
        fields[1] = "0000000000000000".into();
        assert!(parse(&fields).is_err());
        fields.push("--data-dir".into());
        assert!(parse(&fields).is_err());
    }

    #[test]
    fn disarm_wins_if_both_events_are_signaled() {
        let disarm = event().unwrap();
        let root_gone = event().unwrap();
        let handles = [disarm.as_raw_handle(), root_gone.as_raw_handle()];
        unsafe { SetEvent(handles[1]) };
        assert_eq!(wait_either(&handles, 0), WAIT_OBJECT_0 + 1);
        unsafe { SetEvent(handles[0]) };
        assert_eq!(wait_either(&handles, 0), WAIT_OBJECT_0);
    }

    #[test]
    fn a_stopped_guard_cannot_arm_even_if_ready_was_signaled() {
        let ready = event().unwrap();
        let child = event().unwrap();
        unsafe { SetEvent(ready.as_raw_handle()) };
        assert!(await_ready(&ready, &child).is_ok());
        unsafe { SetEvent(child.as_raw_handle()) };
        assert!(await_ready(&ready, &child).is_err());
    }

    #[test]
    fn owned_cohort_retires_only_after_captured_process_is_signaled() {
        use std::{os::windows::process::CommandExt, process::{Child, Command, Stdio}};

        struct Fixture(Child);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let start = || Fixture(Command::new(env::current_exe().unwrap())
            .args(["--exact", "webview_startup::tests::job_member_fixture"])
            .env("PINFEATHER_WEBVIEW_TEST_MEMBER", "1")
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW).spawn().unwrap());
        let member = start();
        let bystander = start();
        let job = owned(unsafe { CreateJobObjectW(null(), null()) }).unwrap();
        let job = job.as_raw_handle();
        assert_ne!(unsafe { AssignProcessToJobObject(job, member.0.as_raw_handle()) }, 0);
        assert_eq!(job_process_ids(job).unwrap(), [member.0.id()]);
        let mut held = Vec::new();
        pin_job_members(job, &mut held).unwrap();
        assert_eq!(held.len(), 1);
        assert_eq!(unsafe { CompareObjectHandles(held[0].as_raw_handle(), member.0.as_raw_handle()) }, 1);
        let fence = event().unwrap();
        retire(job, fence.as_raw_handle()).unwrap();
        assert!(all_signaled(&held));
        assert_eq!(unsafe { WaitForSingleObject(bystander.0.as_raw_handle(), 0) }, WAIT_TIMEOUT);
    }

    #[test]
    fn job_member_fixture() {
        if env::var_os("PINFEATHER_WEBVIEW_TEST_MEMBER").is_some() {
            thread::park_timeout(Duration::from_secs(30));
        }
    }
}
