//! Private evidence channel. No observation here can grant paste authority.
mod process;
mod trace;
mod startup;
pub use startup::ChildFailure;
pub(crate) use trace::{RestoreTiming, WinEventTiming};
pub(crate) mod instance;
pub(crate) mod permission;
pub(crate) mod monitor;
use serde::{Deserialize,Serialize};
use std::{io::{Read,Write},time::{Instant,Duration}};

pub const PARENT_FLAG:&str="--auto-paste-focus-evidence-v1";
pub const CHILD_FLAG:&str="--focus-evidence-child-v2";
const FINAL_LIMIT:usize=16384;
fn token(s:&str)->bool{s.len()==32&&s.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))}
#[derive(Serialize,Deserialize,Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Start {
    schema:u8,kind:String,generation:String,nonce:String,job_confirmed:bool,global_cache:bool,
    pid:u32,product_pid:u32,parent_created:u64,permission_sha256:String,grant_file:std::path::PathBuf,profile_dir:std::path::PathBuf,runtime:Vec<i32>,budget_ms:u32,
}
impl Start {
    fn valid(&self)->bool{self.schema==2&&self.kind=="focus_evidence_start"&&token(&self.generation)&&token(&self.nonce)&&self.job_confirmed&&self.global_cache&&self.pid>0&&self.pid<=i32::MAX as u32&&self.product_pid>0&&self.product_pid<=i32::MAX as u32&&self.product_pid!=self.pid&&(1..=64).contains(&self.runtime.len())&&(1..=1000).contains(&self.budget_ms)}
}
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {schema:u8,kind:String,generation:String,nonce:String}
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    schema:u8,kind:String,generation:String,nonce:String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    return_timing:Option<serde_json::Value>,
}
#[derive(Clone,Serialize,Deserialize,Debug,PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub result:String,pub initial_match:bool,pub equal:bool,pub different:bool,pub unavailable:bool,
    pub equal_after_different:bool,pub product:bool,pub other:bool,pub unknown_pid:bool,
    pub quality:String,pub coverage:String,pub pairing:String,pub authorizes_paste:bool,
}
impl Default for Evidence {fn default()->Self{Self{result:"not_started".into(),initial_match:false,equal:false,different:false,unavailable:false,equal_after_different:false,product:false,other:false,unknown_pid:false,quality:"unknown".into(),coverage:"not_proven".into(),pairing:"unpaired".into(),authorizes_paste:false}}}
impl Evidence {
    fn valid(&self)->bool{["recorded","unknown","failed"].contains(&self.result.as_str())&&["complete_local","unknown"].contains(&self.quality.as_str())&&self.coverage=="not_proven"&&self.pairing=="unpaired"&&!self.authorizes_paste&&(!self.equal_after_different||(self.equal&&self.different))&&(self.result!="recorded"||(self.initial_match&&(self.equal||self.different)&&!self.unavailable&&self.quality=="complete_local"))}
}
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Final {
    schema:u8,kind:String,generation:String,nonce:String,evidence:Evidence,unsubscribed:bool,trace:trace::Trace,
    #[serde(default,skip_serializing_if="Option::is_none")]
    return_phase:Option<serde_json::Value>,
}
impl Final {
    fn valid(&self)->bool{self.schema==2&&self.kind=="focus_evidence_final"&&token(&self.generation)&&token(&self.nonce)&&self.trace.valid(&self.evidence)}

    fn return_phase(&self, timing: RestoreTiming) -> Option<trace::PhaseEvidence> {
        if !self.unsubscribed {
            return None;
        }
        let phase: trace::PhaseEvidence = serde_json::from_value(self.return_phase.clone()?).ok()?;
        phase.valid(&self.trace, timing).then_some(phase)
    }
}
fn decode<T:serde::de::DeserializeOwned>(bytes:&[u8],limit:usize)->Result<T,&'static str>{
    if bytes.len()>limit||bytes.last()!=Some(&b'\n')||bytes[..bytes.len()-1].contains(&b'\n'){return Err("invalid_frame");}
    serde_json::from_slice(bytes).map_err(|_|"invalid_frame")
}
fn encode<T:Serialize>(value:&T,limit:usize)->Result<Vec<u8>,&'static str>{let mut b=serde_json::to_vec(value).map_err(|_|"encoding_failed")?;b.push(b'\n');if b.len()>limit{return Err("oversized_frame");}Ok(b)}
#[derive(Clone,Serialize,Debug,PartialEq)]
pub struct Cleanup {pub terminal:String,pub owned_resources_closed:bool,pub subscription_cleanup:String}
impl Default for Cleanup{fn default()->Self{Self{terminal:"not_started".into(),owned_resources_closed:true,subscription_cleanup:"not_started".into()}}}
fn cleanup_result(unsubscribed:bool,reaped:bool)->Cleanup{Cleanup{terminal:if reaped{if unsubscribed{"closed_confirmed"}else{"aborted_reaped"}}else{"retained_blocked"}.into(),owned_resources_closed:reaped,subscription_cleanup:if unsubscribed{"confirmed"}else{"unconfirmed"}.into()}}
#[repr(C)]
#[derive(Default)]
struct RawFacts {initial:u32,equal:u32,different:u32,unavailable:u32,returned:u32,product:u32,other:u32,unknown:u32,quality:u32,unsubscribed:u32}
#[repr(C)]
#[derive(Default,Clone,Copy)]
struct RawRow {sequence:u64,source:u32,relation:u32,control_type:u32,reserved:u32}
#[repr(C)]
struct Raw {facts:RawFacts,schema:u32,row_count:u32,callback_count:u64,rows:[RawRow;64]}
impl Default for Raw {fn default()->Self{Self{facts:RawFacts::default(),schema:0,row_count:0,callback_count:0,rows:[RawRow::default();64]}}}
unsafe extern "C" {
    #[cfg(all(test,feature="test-fixtures"))]
    fn pf_focus_start_v2(pid:u32,product_pid:u32,runtime:*const i32,len:u32,failure:*mut u32)->*mut std::ffi::c_void;
    fn pf_focus_start_timed(pid:u32,product_pid:u32,runtime:*const i32,len:u32,failure:*mut u32)->*mut std::ffi::c_void;
    fn pf_focus_stop_timed(owner:*mut std::ffi::c_void,out:*mut Raw,ticks:*mut u64);
}

pub struct Owner {
    process:process::Process,start:Start,ready:bool,invalidated:bool,pub evidence:Evidence,pub cleanup:Cleanup,
    pub(crate) callback_trace:Option<trace::Trace>,startup_failure:Option<startup::Failure>,
    restore_timing:Option<RestoreTiming>,return_phase:Option<trace::PhaseEvidence>,
}
impl Owner {
    pub(crate) fn prepare(target:&crate::auto_paste::Target,generation:&str,deadline:Instant,permission:&permission::Permission,args:&crate::config::SessionCheckArgs)->Result<Self,Self>{
        let mut command=std::process::Command::new(std::env::current_exe().unwrap_or_default());command.arg(CHILD_FLAG);
        let mut start=Self::start(target,generation,deadline);start.nonce=permission.nonce.clone();start.parent_created=permission.parent_created;start.permission_sha256=permission.fingerprint.clone();start.grant_file=args.grant_file.clone();start.profile_dir=args.profile_dir.clone();
        Self::prepare_start(&mut command,start,deadline,true).map(|mut owner| {
            owner.restore_timing = Some(RestoreTiming::default());
            owner
        })
    }
    #[cfg(test)]
    fn prepare_command(command:&mut std::process::Command,target:&crate::auto_paste::Target,generation:&str,deadline:Instant)->Result<Self,Self>{
        Self::prepare_start(command,Self::start(target,generation,deadline),deadline,false)
    }
    fn start(target:&crate::auto_paste::Target,generation:&str,deadline:Instant)->Start{Start{schema:2,kind:"focus_evidence_start".into(),generation:generation.into(),nonce:uuid::Uuid::new_v4().simple().to_string(),job_confirmed:true,global_cache:true,pid:target.pid,product_pid:std::process::id(),parent_created:0,permission_sha256:String::new(),grant_file:Default::default(),profile_dir:Default::default(),runtime:target.control.clone(),budget_ms:deadline.saturating_duration_since(Instant::now()).as_millis().min(1000) as u32}}
    fn prepare_start(command:&mut std::process::Command,start:Start,deadline:Instant,named:bool)->Result<Self,Self>{
        let name=process::job_name(&start.nonce);let process=process::Process::spawn_named(command,if named{Some(&name)}else{None});
        let mut owner=Self{process,start,ready:false,invalidated:false,evidence:Evidence::default(),cleanup:Cleanup::default(),callback_trace:None,startup_failure:None,restore_timing:None,return_phase:None};
        let mut stage=startup::Stage::StartValidation;
        let result=(||{
            if !owner.start.valid(){return Err("invalid_start");}
            stage=startup::Stage::Job;if !owner.process.assigned(){return Err("job_unavailable");}
            stage=startup::Stage::StartWrite;
            owner.process.write(&encode(&owner.start,1536)?)?;
            stage=startup::Stage::ReadyRead;
            let bytes=owner.process.line(deadline.checked_sub(Duration::from_millis(100)).unwrap_or(deadline),256)?;
            stage=startup::Stage::ReadyValidation;let r:Ready=decode(&bytes,256)?;
            if r.schema!=2||r.kind!="focus_evidence_ready"||r.generation!=owner.start.generation||r.nonce!=owner.start.nonce{return Err("invalid_ready");}Ok(())
        })();
        match result{Ok(())=>{owner.ready=true;Ok(owner)},Err(reason)=>{
            let observe_until=if stage==startup::Stage::ReadyRead&&reason=="stdout_eof"{deadline.checked_sub(Duration::from_millis(100)).unwrap_or(deadline)}else{Instant::now()};
            let child_exit=owner.process.natural_exit(observe_until);
            owner.evidence.result="failed".into();owner.close(deadline);
            let failure=startup::Failure::new(stage,reason,child_exit,&owner.cleanup);failure.emit();owner.startup_failure=Some(failure);Err(owner)
        }}
    }
    pub fn invalidate(&mut self){self.invalidated=true;if self.cleanup.terminal!="not_started"{self.evidence.result="unknown".into();self.evidence.quality="unknown".into();}}
    pub(crate) fn restore_timing(&mut self) -> Option<&mut RestoreTiming> {
        self.restore_timing.as_mut()
    }

    pub(crate) fn emit_return_phase(&self) {
        #[derive(Serialize)]
        struct Diagnostic<'a> {
            schema: u8,
            kind: &'static str,
            generation: &'a str,
            coverage: &'static str,
            authorizes_paste: bool,
            #[serde(flatten)]
            phase: trace::PhaseEvidence,
        }
        if self.restore_timing.is_none() {
            return;
        }
        let phase = if self.invalidated {
            trace::PhaseEvidence::default()
        } else {
            self.return_phase.unwrap_or_default()
        };
        let report = Diagnostic {
            schema: 1,
            kind: "focus_evidence_return_phase",
            generation: &self.start.generation,
            coverage: "not_proven",
            authorizes_paste: false,
            phase,
        };
        if let Ok(line) = encode(&report, 512) {
            let _ = std::io::stderr().lock().write_all(&line);
        }
    }

    pub(crate) fn emit_win_event_phase(&self, snapshot: WinEventTiming) {
        let Some(timing) = self.restore_timing else { return };
        if self.invalidated || self.cleanup.terminal != "closed_confirmed" {
            return;
        }
        let report = serde_json::json!({
            "schema": 1,
            "kind": "focus_evidence_win_event_phase",
            "generation": self.start.generation,
            "scope": "through_watch_stop",
            "activation_path": timing.activation_path(),
            "pairing": "unpaired",
            "authorizes_paste": false,
            "win_event": trace::WinEventPhase::classify(snapshot, timing),
        });
        if let Ok(line) = encode(&report, 512) {
            let _ = std::io::stderr().lock().write_all(&line);
        }
    }

    pub fn close(&mut self,deadline:Instant){
        if self.cleanup.terminal=="retained_blocked"{
            if self.process.abort_reap(deadline){self.cleanup.terminal="aborted_reaped".into();self.cleanup.owned_resources_closed=true;}
            return;
        }
        if self.cleanup.terminal!="not_started"{return;}
        let graceful=deadline.checked_sub(Duration::from_millis(100)).unwrap_or(deadline);
        let normal=(||{
            if !self.ready{return Err("not_ready");}
            let return_timing = self.restore_timing.and_then(|timing| serde_json::to_value(timing).ok());
            self.process.write(&encode(&Stop{schema:2,kind:"focus_evidence_stop".into(),generation:self.start.generation.clone(),nonce:self.start.nonce.clone(),return_timing},256)?)?;
            self.process.close_input();let b=self.process.line(graceful,FINAL_LIMIT)?;let f:Final=decode(&b,FINAL_LIMIT)?;
            if !f.valid()||f.generation!=self.start.generation||f.nonce!=self.start.nonce{return Err("invalid_final");}
            if !self.process.exited_clean(graceful){return Err("not_closed");}
            self.return_phase = self.restore_timing.and_then(|timing| f.return_phase(timing));
            self.evidence=f.evidence;self.callback_trace=Some(f.trace);Ok(f.unsubscribed)
        })();
        let unsub=normal==Ok(true);let closed=if normal.is_ok(){true}else{self.process.abort_reap(deadline)};
        if !unsub||self.invalidated{self.evidence.result="unknown".into();self.evidence.quality="unknown".into();}
        self.cleanup=cleanup_result(unsub,closed);
    }
}

// Child stdin is supervised by the parent deadline: no UIA occurs until a complete
// strict Start received after Job assignment. A killed child never reports unsubscribe.
pub fn child_entry()->Result<(),ChildFailure>{
    let mut input=std::io::stdin().lock();let mut bytes=Vec::new();
    read_line(&mut input,&mut bytes,1536).map_err(|_|ChildFailure::StartFrame)?;
    let (s,owner)=register_start(&bytes,process::in_job(),permission::Permission::child,|s|{
        let mut failure=9;let ptr=unsafe{pf_focus_start_timed(s.pid,s.product_pid,s.runtime.as_ptr(),s.runtime.len() as u32,&mut failure)};
        if ptr.is_null(){Err(ChildFailure::from_native(failure))}else{Ok(ptr)}
    })?;let owner=owner?;
    let ready=Ready{schema:2,kind:"focus_evidence_ready".into(),generation:s.generation.clone(),nonce:s.nonce.clone()};
    let mut output=std::io::stdout().lock();
    let result=(||{output.write_all(&encode(&ready,256).map_err(|_|ChildFailure::ReadyWrite)?).map_err(|_|ChildFailure::ReadyWrite)?;output.flush().map_err(|_|ChildFailure::ReadyWrite)?;
        admit_stop(&mut input,&s).map_err(|_|ChildFailure::StopRejected)})();
    let mut raw=Raw::default();
    let mut ticks = [0; 64];
    unsafe{pf_focus_stop_timed(owner,&mut raw,ticks.as_mut_ptr());}
    let stop = result?;
    let trace=trace::Trace::from_raw(&raw).map_err(|_|ChildFailure::TraceInvalid)?;let evidence=raw_evidence(&raw.facts);
    let unsubscribed = raw.facts.unsubscribed == 1;
    let return_phase = stop.return_timing
        .and_then(|value| serde_json::from_value::<RestoreTiming>(value).ok())
        .and_then(|timing| serde_json::to_value(trace::PhaseEvidence::classify(&trace, timing, &ticks, unsubscribed)).ok());
    let final_frame=Final{schema:2,kind:"focus_evidence_final".into(),generation:s.generation,nonce:s.nonce,evidence,unsubscribed,trace,return_phase};
    if !final_frame.valid(){return Err(ChildFailure::TraceInvalid);}
    output.write_all(&encode(&final_frame,FINAL_LIMIT).map_err(|_|ChildFailure::FinalWrite)?).map_err(|_|ChildFailure::FinalWrite)?;output.flush().map_err(|_|ChildFailure::FinalWrite)
}
fn raw_evidence(raw:&RawFacts)->Evidence{Evidence{result:if raw.quality==1&&(raw.equal|raw.different)!=0&&raw.unavailable==0{"recorded"}else{"unknown"}.into(),initial_match:raw.initial==1,equal:raw.equal==1,different:raw.different==1,unavailable:raw.unavailable==1,equal_after_different:raw.returned==1,product:raw.product==1,other:raw.other==1,unknown_pid:raw.unknown==1,quality:if raw.quality==1{"complete_local"}else{"unknown"}.into(),..Evidence::default()}}
fn register_start<T>(bytes:&[u8],job:bool,authorize:impl FnOnce(&Start)->Result<(),&'static str>,register:impl FnOnce(&Start)->T)->Result<(Start,T),ChildFailure>{let start=admit_start_with(bytes,job,authorize)?;let native=register(&start);Ok((start,native))}
#[cfg(test)]
fn admit_start(bytes:&[u8],job:bool)->Result<Start,ChildFailure>{admit_start_with(bytes,job,permission::Permission::child)}
fn admit_start_with(bytes:&[u8],job:bool,authorize:impl FnOnce(&Start)->Result<(),&'static str>)->Result<Start,ChildFailure>{let s:Start=decode(bytes,1536).map_err(|_|ChildFailure::StartFrame)?;if !s.valid(){return Err(ChildFailure::StartInvalid);}if !job{return Err(ChildFailure::JobRequired);}authorize(&s).map_err(|_|ChildFailure::PermissionRejected)?;Ok(s)}
fn admit_stop(input:&mut impl Read,s:&Start)->Result<Stop,&'static str>{let mut bytes=Vec::new();read_line(input,&mut bytes,256)?;let stop:Stop=decode(&bytes,256)?;if stop.schema!=2||stop.kind!="focus_evidence_stop"||stop.generation!=s.generation||stop.nonce!=s.nonce{return Err("invalid_stop");}let mut tail=[0];if input.read(&mut tail).map_err(|_|"pipe_failed")?!=0{return Err("trailing_input");}Ok(stop)}
fn read_line(input:&mut impl Read,out:&mut Vec<u8>,limit:usize)->Result<(),&'static str>{loop{let mut b=[0];if input.read(&mut b).map_err(|_|"pipe_failed")?!=1{return Err("pipe_eof");}out.push(b[0]);if out.len()>limit{return Err("pipe_overflow");}if b[0]==b'\n'{return Ok(());}}}

#[cfg(test)]pub(crate) mod tests;
