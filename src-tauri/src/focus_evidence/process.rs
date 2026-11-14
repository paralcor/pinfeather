use std::{io::{Read,Write},os::windows::{io::{AsRawHandle,FromRawHandle,OwnedHandle},process::CommandExt},process::{Child,Command,Stdio},time::{Instant,Duration}};
use windows_sys::Win32::{System::{JobObjects::*,Pipes::PeekNamedPipe},Foundation::GetLastError};
pub(super) struct Process{child:Option<Child>,job:Option<OwnedHandle>,assigned:bool,out:Vec<u8>,err:usize,stdout_eof:bool,stderr_eof:bool}
impl Process {
    #[cfg(test)]
    pub fn spawn(command:&mut Command)->Self{Self::spawn_named(command,None)}
    pub fn spawn_named(command:&mut Command,name:Option<&str>)->Self{
        let mut p=Self{child:None,job:None,assigned:false,out:Vec::new(),err:0,stdout_eof:false,stderr_eof:false};
        let wide:Vec<u16>=name.unwrap_or("").encode_utf16().chain(Some(0)).collect();
        let raw=unsafe{CreateJobObjectW(std::ptr::null(),if name.is_some(){wide.as_ptr()}else{std::ptr::null()})};if raw.is_null(){return p;}p.job=Some(unsafe{OwnedHandle::from_raw_handle(raw)});if name.is_some()&&unsafe{GetLastError()}==183{return p;}
        let mut limits:JOBOBJECT_EXTENDED_LIMIT_INFORMATION=unsafe{std::mem::zeroed()};limits.BasicLimitInformation.LimitFlags=JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE|JOB_OBJECT_LIMIT_ACTIVE_PROCESS;limits.BasicLimitInformation.ActiveProcessLimit=1;
        if unsafe{SetInformationJobObject(raw,JobObjectExtendedLimitInformation,(&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),std::mem::size_of_val(&limits) as u32)}==0{return p;}
        if let Ok(child)=command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(0x08000000).spawn(){
            p.assigned=unsafe{AssignProcessToJobObject(raw,child.as_raw_handle())}!=0;p.child=Some(child);
        }p
    }
    pub fn assigned(&self)->bool{self.assigned}
    pub fn write(&mut self,b:&[u8])->Result<(),&'static str>{self.child.as_mut().and_then(|c|c.stdin.as_mut()).ok_or("pipe_missing")?.write_all(b).map_err(|_|"pipe_failed")}
    pub fn close_input(&mut self){if let Some(c)=self.child.as_mut(){c.stdin.take();}}
    // Called only before abort_reap. A forced-reap exit code is never a child report.
    pub fn natural_exit(&mut self,deadline:Instant)->Option<i32>{loop{
        if let Some(status)=self.child.as_mut()?.try_wait().ok()?{return status.code();}
        if Instant::now()>=deadline{return None;}std::thread::sleep(Duration::from_millis(2));
    }}
    fn poll(&mut self)->Result<(),&'static str>{
        let child=self.child.as_mut().ok_or("child_missing")?;
        if let Some(stdout)=child.stdout.as_mut(){let b=available(stdout,&mut self.stdout_eof,(256+super::FINAL_LIMIT+1-self.out.len()) as u32)?;self.out.extend(b);if self.out.len()>256+super::FINAL_LIMIT{return Err("stdout_overflow");}}
        if let Some(stderr)=child.stderr.as_mut(){self.err+=available(stderr,&mut self.stderr_eof,513)?.len();if self.err>512{return Err("stderr_overflow");}}
        // Child diagnostics are intentionally never exported, including malformed bytes.
        if self.err!=0{return Err("unexpected_stderr");}Ok(())
    }
    pub fn line(&mut self,deadline:Instant,limit:usize)->Result<Vec<u8>,&'static str>{loop{
        self.poll()?;
        if let Some(i)=self.out.iter().position(|b|*b==b'\n'){if i+1>limit{return Err("frame_overflow");}return Ok(self.out.drain(..=i).collect());}
        if self.out.len()>limit{return Err("frame_overflow");}if self.stdout_eof{return Err("stdout_eof");}if Instant::now()>=deadline{return Err("pipe_deadline");}std::thread::sleep(Duration::from_millis(2));
    }}
    fn inactive(&self)->bool{let Some(job)=&self.job else{return self.child.is_none();};let mut info:JOBOBJECT_BASIC_ACCOUNTING_INFORMATION=unsafe{std::mem::zeroed()};(unsafe{QueryInformationJobObject(job.as_raw_handle(),JobObjectBasicAccountingInformation,(&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),std::mem::size_of_val(&info) as u32,std::ptr::null_mut())})!=0&&info.ActiveProcesses==0}
    pub fn exited_clean(&mut self,deadline:Instant)->bool{loop{
        if self.poll().is_err()||!self.out.is_empty(){return false;}
        if self.child.as_mut().is_some_and(|c|c.try_wait().is_ok_and(|s|s.is_some_and(|s|s.success())))&&self.stdout_eof&&self.stderr_eof&&self.inactive(){return true;}
        if Instant::now()>=deadline{return false;}std::thread::sleep(Duration::from_millis(2));
    }}
    pub fn abort_reap(&mut self,deadline:Instant)->bool{
        self.close_input();if let Some(c)=self.child.as_mut(){let _=c.kill();}else{return true;}
        loop{let exited=self.child.as_mut().is_some_and(|c|c.try_wait().is_ok_and(|s|s.is_some()));
            // No reader threads exist. Closing our read handles cannot leave a blocked join.
            if exited&&self.inactive(){if let Some(c)=self.child.as_mut(){c.stdout.take();c.stderr.take();}return true;}
            if Instant::now()>=deadline{return false;}std::thread::sleep(Duration::from_millis(2));
        }
    }
}
fn available<T:AsRawHandle+Read>(pipe:&mut T,eof:&mut bool,limit:u32)->Result<Vec<u8>,&'static str>{
    if *eof{return Ok(Vec::new());}let mut count=0;
    if unsafe{PeekNamedPipe(pipe.as_raw_handle(),std::ptr::null_mut(),0,std::ptr::null_mut(),&mut count,std::ptr::null_mut())}==0{
        if unsafe{GetLastError()}==109{*eof=true;return Ok(Vec::new());}return Err("peek_failed");
    }if count==0{return Ok(Vec::new());}let mut b=vec![0;count.min(limit) as usize];let n=pipe.read(&mut b).map_err(|_|"pipe_failed")?;b.truncate(n);Ok(b)
}
pub(super) fn in_job()->bool{let mut yes=0;(unsafe{IsProcessInJob(windows_sys::Win32::System::Threading::GetCurrentProcess(),std::ptr::null_mut(),&mut yes)})!=0&&yes!=0}

pub(super) fn job_name(nonce:&str)->String{format!("Local\\PinfeatherFocus-{nonce}")}
pub(super) fn in_owned_job(nonce:&str)->bool{
    let name:Vec<u16>=job_name(nonce).encode_utf16().chain(Some(0)).collect();let raw=unsafe{OpenJobObjectW(0x0004,0,name.as_ptr())};if raw.is_null(){return false;}
    let job=unsafe{OwnedHandle::from_raw_handle(raw)};let mut yes=0;
    (unsafe{IsProcessInJob(windows_sys::Win32::System::Threading::GetCurrentProcess(),job.as_raw_handle(),&mut yes)})!=0&&yes!=0
}
pub(super) fn creation(pid:u32)->Option<u64>{
    use windows_sys::Win32::{System::Threading::*,Foundation::*};
    let raw=unsafe{OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION|0x00100000,0,pid)};if raw.is_null(){return None;}let process=unsafe{OwnedHandle::from_raw_handle(raw)};
    let mut created:FILETIME=unsafe{std::mem::zeroed()};let mut exit=created;let mut kernel=created;let mut user=created;
    if unsafe{WaitForSingleObject(raw,0)}!=WAIT_TIMEOUT||unsafe{GetProcessTimes(raw,&mut created,&mut exit,&mut kernel,&mut user)}==0{return None;}
    let _=process;Some(((created.dwHighDateTime as u64)<<32)|created.dwLowDateTime as u64)
}
#[repr(C)]struct BasicProcess {reserved1:*mut std::ffi::c_void,peb:*mut std::ffi::c_void,reserved2:[*mut std::ffi::c_void;2],pid:usize,parent:usize}
#[link(name="ntdll")]unsafe extern "system"{fn NtQueryInformationProcess(process:*mut std::ffi::c_void,class:u32,info:*mut BasicProcess,length:u32,returned:*mut u32)->i32;}
fn same_image(pid:u32)->bool{
    use windows_sys::Win32::System::Threading::*;
    let raw=unsafe{OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION,0,pid)};if raw.is_null(){return false;}let process=unsafe{OwnedHandle::from_raw_handle(raw)};
    let mut path=vec![0u16;32768];let mut len=path.len() as u32;
    if unsafe{QueryFullProcessImageNameW(process.as_raw_handle(),0,path.as_mut_ptr(),&mut len)}==0{return false;}
    std::env::current_exe().is_ok_and(|own|own.to_string_lossy().to_lowercase()==String::from_utf16_lossy(&path[..len as usize]).to_lowercase())
}
pub(super) fn approved_parent(pid:u32,created:u64)->bool{
    let mut info:BasicProcess=unsafe{std::mem::zeroed()};
    (unsafe{NtQueryInformationProcess(windows_sys::Win32::System::Threading::GetCurrentProcess(),0,&mut info,std::mem::size_of::<BasicProcess>() as u32,std::ptr::null_mut())})>=0&&info.parent==pid as usize&&creation(pid)==Some(created)&&same_image(pid)
}
