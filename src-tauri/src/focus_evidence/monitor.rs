//! Private monitor authority. File IO is restricted to admission; cancellation is Wait(0).
use crate::session_check::grant;
use serde::Deserialize;
use std::{io::Read,os::windows::io::{AsRawHandle,FromRawHandle,OwnedHandle},path::Path,sync::{Mutex,atomic::{AtomicBool,Ordering}}};
use windows_sys::Win32::{Foundation::{FILETIME,GetLastError,WAIT_TIMEOUT},System::Threading::*};

pub(crate) const MAX_AGE_MS:u64=3000;
#[derive(Clone,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Producer {pub producer_pid:u32,pub producer_created:u64,pub max_age_ms:u64}
impl Producer {
    pub(crate) fn valid(&self)->bool{self.producer_pid>0&&self.producer_created>0&&self.max_age_ms==MAX_AGE_MS}
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    schema:u8,kind:String,status:String,owner_session:String,round_id:String,scope_sha256:String,candidate_sha256:String,
    parent_pid:u32,parent_created:u64,generation:String,nonce:String,producer_pid:u32,producer_created:u64,
    sequence:u64,updated_ms:u64,expires_at:u64,error_stage:String,error_category:String,error_type:String,
}
pub(crate) struct Binding<'a> {pub grant:&'a grant::Grant,pub parent_pid:u32,pub parent_created:u64,pub generation:&'a str,pub nonce:&'a str}
pub(crate) struct Monitor {event:OwnedHandle,producer:OwnedHandle,parent:OwnedHandle,failed:AtomicBool,seen:Mutex<Option<(u64,Vec<u8>)>>}
fn process(pid:u32,created:u64)->Result<OwnedHandle,&'static str>{
    let raw=unsafe{OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION|0x00100000,0,pid)};
    if raw.is_null(){return Err("monitor_process_unavailable");}let handle=unsafe{OwnedHandle::from_raw_handle(raw)};
    let mut c:FILETIME=unsafe{std::mem::zeroed()};let mut e=c;let mut k=c;let mut u=c;
    if unsafe{WaitForSingleObject(raw,0)}!=WAIT_TIMEOUT||unsafe{GetProcessTimes(raw,&mut c,&mut e,&mut k,&mut u)}==0||((c.dwHighDateTime as u64)<<32)|c.dwLowDateTime as u64!=created{return Err("monitor_process_mismatch");}
    Ok(handle)
}
pub(crate) fn event_name(nonce:&str)->String{format!("Local\\PinfeatherFocusMonitor-{nonce}")}
impl Monitor {
    pub(crate) fn connect(producer:&Producer,parent_pid:u32,parent_created:u64,nonce:&str,create:bool)->Result<Self,&'static str>{
        if !producer.valid()||!super::token(nonce){return Err("monitor_binding_invalid");}
        let producer=process(producer.producer_pid,producer.producer_created)?;let parent=process(parent_pid,parent_created)?;
        let name:Vec<u16>=event_name(nonce).encode_utf16().chain(Some(0)).collect();
        let raw=if create{unsafe{CreateEventW(std::ptr::null(),1,0,name.as_ptr())}}else{unsafe{OpenEventW(0x00100000|0x0002,0,name.as_ptr())}};
        let existed=create&&unsafe{GetLastError()}==183;
        if raw.is_null(){return Err("monitor_stop_unavailable");}let event=unsafe{OwnedHandle::from_raw_handle(raw)};
        if existed{return Err("monitor_epoch_consumed");}
        let value=Self{event,producer,parent,failed:AtomicBool::new(false),seen:Mutex::new(None)};
        if value.requested(){return Err("monitor_stopped");}Ok(value)
    }
    pub(crate) fn fail(&self){self.failed.store(true,Ordering::Release);unsafe{SetEvent(self.event.as_raw_handle());}}
    #[cfg(test)]
    pub(crate) fn synthetic()->Self{let pid=std::process::id();let created=super::process::creation(pid).unwrap();Self::connect(&Producer{producer_pid:pid,producer_created:created,max_age_ms:MAX_AGE_MS},pid,created,&uuid::Uuid::new_v4().simple().to_string(),true).unwrap()}
    pub(crate) fn requested(&self)->bool{
        if self.failed.load(Ordering::Acquire){return true;}
        // WAIT_FAILED, unexpected results, process death and a signalled event all fail closed.
        if [&self.event,&self.producer,&self.parent].iter().any(|h|unsafe{WaitForSingleObject(h.as_raw_handle(),0)}!=WAIT_TIMEOUT){self.fail();return true;}false
    }
    pub(crate) fn admit(&self,path:&Path,binding:&Binding<'_>,producer:&Producer,min_sequence:u64,now_ms:u64)->Result<u64,&'static str>{
        let result=(||{
            if self.requested(){return Err("monitor_stopped");}
            grant::no_reparse(path)?;let mut bytes=Vec::new();
            std::fs::File::open(path).map_err(|_|"monitor_unavailable")?.take(8193).read_to_end(&mut bytes).map_err(|_|"monitor_unavailable")?;
            if bytes.len()>8192{return Err("monitor_oversized");}
            let s:Snapshot=serde_json::from_slice(&bytes).map_err(|_|"monitor_invalid")?;
            let g=binding.grant;
            if s.schema!=1||s.kind!="focus_evidence_monitor"||s.status!="healthy"||!s.error_stage.is_empty()||!s.error_category.is_empty()||!s.error_type.is_empty()||s.owner_session!=g.owner_session||s.round_id!=g.round_id||s.scope_sha256!=g.scope_sha256||s.candidate_sha256!=g.candidate_sha256||s.parent_pid!=binding.parent_pid||s.parent_created!=binding.parent_created||s.generation!=binding.generation||s.nonce!=binding.nonce||s.producer_pid!=producer.producer_pid||s.producer_created!=producer.producer_created||s.expires_at!=g.expires_at||now_ms/1000>=s.expires_at||s.updated_ms>now_ms||now_ms-s.updated_ms>MAX_AGE_MS||s.sequence==0||s.sequence<min_sequence{return Err("monitor_not_healthy");}
            let mut seen=self.seen.lock().map_err(|_|"monitor_state_poisoned")?;
            if seen.as_ref().is_some_and(|(sequence,old)|s.sequence<*sequence||(s.sequence==*sequence&&old!=&bytes)){return Err("monitor_replayed");}
            *seen=Some((s.sequence,bytes));
            if self.requested(){return Err("monitor_stopped");}Ok(s.sequence)
        })();
        if result.is_err(){self.fail();}result
    }
}
impl crate::auto_paste::CancellationRequest for Monitor {fn requested(&self)->bool{self.requested()}}
pub(crate) fn now_ms()->Result<u64,&'static str>{std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().and_then(|d|u64::try_from(d.as_millis()).ok()).ok_or("clock_unavailable")}

#[cfg(test)]mod tests {
    use super::*;
    use std::{process::{Command,Stdio},os::windows::process::CommandExt,sync::Arc,time::{Instant,Duration}};
    fn own()->(u32,u64){let pid=std::process::id();(pid,super::super::process::creation(pid).unwrap())}
    fn connect()->Monitor{let(pid,created)=own();Monitor::connect(&Producer{producer_pid:pid,producer_created:created,max_age_ms:MAX_AGE_MS},pid,created,&uuid::Uuid::new_v4().simple().to_string(),true).unwrap()}
    #[test]fn focus_monitor_exact_instance_event_is_one_shot_and_open_requires_existing_owner(){
        let(pid,created)=own();let producer=Producer{producer_pid:pid,producer_created:created,max_age_ms:MAX_AGE_MS};let nonce=uuid::Uuid::new_v4().simple().to_string();
        assert!(Monitor::connect(&producer,pid,created,&nonce,false).is_err());let parent=Monitor::connect(&producer,pid,created,&nonce,true).unwrap();
        assert!(Monitor::connect(&producer,pid,created,&nonce,true).is_err());let child=Monitor::connect(&producer,pid,created,&nonce,false).unwrap();drop(parent);
        assert!(!child.requested(),"child retains kernel ownership until its own drop");child.fail();assert!(child.requested());
        let reused=Producer{producer_created:created+1,..producer};assert!(Monitor::connect(&reused,pid,created,&uuid::Uuid::new_v4().simple().to_string(),true).is_err());
    }
    #[test]fn focus_monitor_held_producer_death_requests_cancellation_without_metadata_polling(){
        let mut child=Command::new(std::env::var_os("PINFEATHER_TEST_NODE").unwrap()).args(["-e","process.stdin.resume()"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(0x08000000).spawn().unwrap();
        let producer=Producer{producer_pid:child.id(),producer_created:super::super::process::creation(child.id()).unwrap(),max_age_ms:MAX_AGE_MS};let(pid,created)=own();
        let monitor=Monitor::connect(&producer,pid,created,&uuid::Uuid::new_v4().simple().to_string(),true).unwrap();assert!(!monitor.requested());
        child.stdin.take();assert!(child.wait().unwrap().success());assert!(monitor.requested());assert!(monitor.requested());
        assert!(Monitor::connect(&producer,pid,created,&uuid::Uuid::new_v4().simple().to_string(),true).is_err());
    }
    #[test]fn focus_monitor_cancellation_source_short_circuits_clock_target_and_latches(){
        struct NoClock;impl crate::auto_paste::Clock for NoClock{fn now(&self)->Instant{panic!("clock must not be sampled after monitor stop")}}
        struct NoTarget;impl crate::auto_paste::TargetValidity for NoTarget{fn valid(&self)->bool{panic!("target must not be sampled after monitor stop")}}
        let monitor=Arc::new(connect());let token=crate::auto_paste::Cancellation::with_test_clock(Instant::now()+Duration::from_secs(3),Arc::new(NoClock));
        assert!(token.bind_request(monitor.clone()));assert!(token.bind_target(Arc::new(NoTarget)));monitor.fail();
        assert_eq!(token.check_validity(),Err(crate::auto_paste::ValidityFailure::CancelRequested));assert_eq!(token.check_validity(),Err(crate::auto_paste::ValidityFailure::CancelRequested));
    }
}
