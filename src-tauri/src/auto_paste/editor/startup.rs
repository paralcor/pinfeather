use super::{broker::windows::process_matches_image, launcher::OpenResult, pairing::{wide_z, Pair}};
use std::{
    mem::{size_of, size_of_val},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, SetLastError, ERROR_ALREADY_EXISTS, HANDLE},
    Security::SECURITY_ATTRIBUTES,
    Storage::FileSystem::SYNCHRONIZE,
    System::{
        JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Threading::{
            CreateEventExW, CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
            ResumeThread, UpdateProcThreadAttribute, CREATE_SUSPENDED, EXTENDED_STARTUPINFO_PRESENT,
            LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            PROC_THREAD_ATTRIBUTE_JOB_LIST, STARTF_USESTDHANDLES, STARTUPINFOEXW,
        },
    },
};

#[derive(Debug)]
pub(super) struct StartingEditor {
    // This remains the startup owner's only Job handle until the editor claims handoff.
    _job: OwnedHandle,
    pub(super) process: OwnedHandle,
}

pub(super) fn launch(pair: &Pair, image: &str) -> Result<StartingEditor, OpenResult> {
    let reservation = reserve_pair(&pair.startup_reservation)?;
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let job = startup_job(&nonce)?;
    let command_line = format!("\"{image}\" --serve --pinfeather-exe \"{}\" --startup-job-v1 {nonce} {:016x}",
        pair.host, reservation.as_raw_handle() as usize);
    let (process, thread) = create_suspended(image, &command_line, reservation.as_raw_handle(), job.as_raw_handle())?;
    // The child holds the pair reservation even while suspended. No competitor ever opens its Job.
    drop(reservation);
    if !process_matches_image(process.as_raw_handle(), image) || unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
        return Err(OpenResult::StartFailed);
    }
    Ok(StartingEditor { _job: job, process })
}

fn reserve_pair(name: &str) -> Result<OwnedHandle, OpenResult> {
    let name = wide_z(name);
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    unsafe {
        SetLastError(0);
        let handle = CreateEventExW(&security, name.as_ptr(), 0, SYNCHRONIZE);
        let last = GetLastError();
        if handle.is_null() {
            return Err(OpenResult::StartFailed);
        }
        let handle = OwnedHandle::from_raw_handle(handle);
        if last == ERROR_ALREADY_EXISTS {
            return Err(OpenResult::StartingNotReady);
        }
        Ok(handle)
    }
}

fn startup_job(nonce: &str) -> Result<OwnedHandle, OpenResult> {
    let name = wide_z(&format!(r"Local\Pinfeather.Editor.StartupJob.v1.{nonce}"));
    unsafe {
        SetLastError(0);
        let handle = CreateJobObjectW(null(), name.as_ptr());
        let last = GetLastError();
        if handle.is_null() {
            return Err(OpenResult::StartFailed);
        }
        let handle = OwnedHandle::from_raw_handle(handle);
        if last == ERROR_ALREADY_EXISTS {
            return Err(OpenResult::StartFailed);
        }
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(handle.as_raw_handle(), JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), size_of_val(&limits) as u32) == 0
        {
            return Err(OpenResult::StartFailed);
        }
        Ok(handle)
    }
}

fn create_suspended(image: &str, command_line: &str, reservation: HANDLE, job: HANDLE) -> Result<(OwnedHandle, OwnedHandle), OpenResult> {
    let path = wide_z(image);
    let mut command_line = wide_z(command_line);
    let folder = Path::new(image).parent().and_then(Path::to_str).ok_or(OpenResult::StartFailed)?;
    let folder = wide_z(folder);
    unsafe {
        let mut bytes = 0;
        InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes);
        let mut buffer = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let attributes = buffer.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
        if InitializeProcThreadAttributeList(attributes, 2, 0, &mut bytes) == 0 {
            return Err(OpenResult::StartFailed);
        }
        let handles = [reservation];
        let jobs = [job];
        let startup = STARTUPINFOEXW {
            StartupInfo: windows_sys::Win32::System::Threading::STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES,
                ..Default::default()
            },
            lpAttributeList: attributes,
        };
        let mut info = PROCESS_INFORMATION::default();
        let created = UpdateProcThreadAttribute(attributes, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handles.as_ptr().cast(), size_of_val(&handles), null_mut(), null_mut()) != 0 &&
            UpdateProcThreadAttribute(attributes, 0, PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                jobs.as_ptr().cast(), size_of_val(&jobs), null_mut(), null_mut()) != 0 &&
            CreateProcessW(path.as_ptr(), command_line.as_mut_ptr(), null(), null(), 1,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED, null(), folder.as_ptr(), &startup.StartupInfo, &mut info) != 0;
        DeleteProcThreadAttributeList(attributes);
        if !created {
            return Err(OpenResult::StartFailed);
        }
        Ok((OwnedHandle::from_raw_handle(info.hProcess), OwnedHandle::from_raw_handle(info.hThread)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::{Foundation::WAIT_OBJECT_0, System::{
        JobObjects::{IsProcessInJob, OpenJobObjectW},
        Threading::{CreateMutexW, WaitForSingleObject},
    }};

    const JOB_OBJECT_QUERY: u32 = 0x0004; // winnt.h

    #[test]
    fn creates_suspended_in_job_holds_reservation_and_retires_on_job_close() {
        let name = format!(r"Local\Pinfeather.Editor.Reservation.Test.{}", uuid::Uuid::new_v4());
        let gate = reserve_pair(&name).unwrap();
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let job = startup_job(&nonce).unwrap();
        let image = std::env::current_exe().unwrap();
        let image = image.to_str().unwrap();
        let (process, _thread) = create_suspended(image, &format!("\"{image}\""), gate.as_raw_handle(), job.as_raw_handle()).unwrap();
        let mut member = 0;
        assert_ne!(unsafe { IsProcessInJob(process.as_raw_handle(), job.as_raw_handle(), &mut member) }, 0);
        assert_ne!(member, 0);
        drop(gate);
        assert_eq!(reserve_pair(&name).unwrap_err(), OpenResult::StartingNotReady);
        let job_name = wide_z(&format!(r"Local\Pinfeather.Editor.StartupJob.v1.{nonce}"));
        let query = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, job_name.as_ptr()) };
        assert!(!query.is_null(), "the editor must be able to open its live startup Job");
        drop(unsafe { OwnedHandle::from_raw_handle(query) });
        drop(job);
        let reopened = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, job_name.as_ptr()) };
        if !reopened.is_null() {
            drop(unsafe { OwnedHandle::from_raw_handle(reopened) });
            panic!("a retired startup Job cannot be reopened by name");
        }
        assert_eq!(unsafe { WaitForSingleObject(process.as_raw_handle(), 3000) }, WAIT_OBJECT_0);
        reserve_pair(&name).unwrap();
    }

    #[test]
    fn rejects_an_object_of_the_wrong_type_at_the_reservation_name() {
        let name = format!(r"Local\Pinfeather.Editor.Reservation.Test.{}", uuid::Uuid::new_v4());
        let handle = unsafe { CreateMutexW(null(), 0, wide_z(&name).as_ptr()) };
        assert!(!handle.is_null());
        let _same_name = unsafe { OwnedHandle::from_raw_handle(handle) };
        assert_eq!(reserve_pair(&name).unwrap_err(), OpenResult::StartFailed);
    }

    #[test]
    fn duplicate_job_nonce_is_refused() {
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let _original = startup_job(&nonce).unwrap();
        assert_eq!(startup_job(&nonce).unwrap_err(), OpenResult::StartFailed);
    }
}
