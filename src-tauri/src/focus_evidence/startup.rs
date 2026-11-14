use super::Cleanup;
use serde::Serialize;

// Private failure-only exit contract. An exit category never grants readiness.
#[repr(i32)]
#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize)]
#[serde(rename_all="snake_case")]
pub enum ChildFailure {
    StartFrame=40,StartInvalid=41,JobRequired=42,PermissionRejected=43,
    NativeInvalidInput=64,NativeComInitialize=65,NativeUiaCreate=66,NativeCacheSetup=67,
    NativeSubscribe=68,NativeInitialRead=69,NativeInitialMismatch=70,NativeArmInvalid=71,NativeUnknown=72,
    ReadyWrite=80,StopRejected=81,TraceInvalid=82,FinalWrite=83,
}
impl ChildFailure {
    pub const fn exit_code(self)->i32{self as i32}
    pub(super) const ALL:[Self;17]=[Self::StartFrame,Self::StartInvalid,Self::JobRequired,Self::PermissionRejected,Self::NativeInvalidInput,Self::NativeComInitialize,Self::NativeUiaCreate,Self::NativeCacheSetup,Self::NativeSubscribe,Self::NativeInitialRead,Self::NativeInitialMismatch,Self::NativeArmInvalid,Self::NativeUnknown,Self::ReadyWrite,Self::StopRejected,Self::TraceInvalid,Self::FinalWrite];
    pub(super) fn from_exit(code:i32)->Option<Self>{Self::ALL.into_iter().find(|v|v.exit_code()==code)}
    pub(super) fn from_native(code:u32)->Self{match code{1=>Self::NativeInvalidInput,2=>Self::NativeComInitialize,3=>Self::NativeUiaCreate,4=>Self::NativeCacheSetup,5=>Self::NativeSubscribe,6=>Self::NativeInitialRead,7=>Self::NativeInitialMismatch,8=>Self::NativeArmInvalid,_=>Self::NativeUnknown}}
}
#[derive(Clone,Copy,Debug,Serialize,PartialEq)]
#[serde(rename_all="snake_case")]
pub(super) enum Stage {StartValidation,Job,StartWrite,ReadyRead,ReadyValidation}
impl Stage {#[cfg(test)]pub(super) const ALL:[Self;5]=[Self::StartValidation,Self::Job,Self::StartWrite,Self::ReadyRead,Self::ReadyValidation];}
const REASONS:[&str;18]=["invalid_start","job_unavailable","encoding_failed","oversized_frame","pipe_missing","pipe_failed","child_missing","stdout_overflow","stderr_overflow","unexpected_stderr","peek_failed","frame_overflow","stdout_eof","pipe_deadline","invalid_frame","invalid_ready","not_ready","unknown"];
#[derive(Debug,Serialize)]
pub(super) struct Failure {
    schema:u8,kind:&'static str,stage:Stage,reason:&'static str,child_exit:Option<ChildFailure>,cleanup:&'static str,closed:bool,
}
impl Failure {
    pub(super) fn new(stage:Stage,reason:&str,exit:Option<i32>,cleanup:&Cleanup)->Self{Self{schema:1,kind:"focus_evidence_startup_failure",stage,reason:REASONS.into_iter().find(|v|*v==reason).unwrap_or("unknown"),child_exit:exit.and_then(ChildFailure::from_exit),cleanup:match cleanup.terminal.as_str(){"aborted_reaped"=>"aborted_reaped","retained_blocked"=>"retained_blocked",_=>"unknown"},closed:cleanup.owned_resources_closed}}
    pub(super) fn line(&self)->Option<Vec<u8>>{let mut bytes=serde_json::to_vec(self).ok()?;bytes.push(b'\n');(bytes.len()<=256).then_some(bytes)}
    pub(super) fn emit(&self){use std::io::Write;if let Some(bytes)=self.line(){let _=std::io::stderr().lock().write_all(&bytes);}}
}
#[cfg(test)]mod tests {
    use super::*;
    #[test]fn startup_exit_contract_and_log_are_finite_bounded_and_non_authorizing(){
        for value in ChildFailure::ALL{assert_eq!(ChildFailure::from_exit(value.exit_code()),Some(value));}
        for code in 1..=8{assert_eq!(ChildFailure::from_native(code).exit_code(),63+code as i32);}
        for code in [0,9,u32::MAX]{assert_eq!(ChildFailure::from_native(code),ChildFailure::NativeUnknown);}
        for code in [0,1,2,39,44,63,73,79,84,i32::MIN,i32::MAX]{assert!(ChildFailure::from_exit(code).is_none());}
        for stage in Stage::ALL{for reason in REASONS{for exit in ChildFailure::ALL.into_iter().map(|v|Some(v.exit_code())).chain([None,Some(2)]){for reaped in [false,true]{
            let cleanup=super::super::cleanup_result(false,reaped);let f=Failure::new(stage,reason,exit,&cleanup);let bytes=f.line().unwrap();assert!(bytes.len()<=256);assert_eq!(bytes.last(),Some(&b'\n'));let v:serde_json::Value=serde_json::from_slice(&bytes).unwrap();assert_eq!(v.as_object().unwrap().len(),7);assert_eq!(v["kind"],"focus_evidence_startup_failure");assert!(v.get("authorizes_paste").is_none());
        }}}}
        let f=Failure::new(Stage::StartWrite,"PRIVATE_SYNTHETIC_PATH_OR_TEXT",Some(2),&Cleanup::default());let line=String::from_utf8(f.line().unwrap()).unwrap();assert!(!line.contains("PRIVATE"));assert!(line.contains("\"reason\":\"unknown\""));
    }
}
