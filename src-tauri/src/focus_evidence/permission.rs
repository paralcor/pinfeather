//! Independent authorization and readiness; V1 grants cannot deserialize here.
use crate::{config::SessionCheckArgs,session_check::grant::{self,Grant}};
use serde::{Deserialize};
use std::{io::{Read,Write},path::Path,sync::{Arc,OnceLock},time::{Instant,Duration}};
use super::monitor::{self,Monitor,Producer,Binding};
const PREPARE_SECONDS:u64=1800;
const ACTIVE_SECONDS:u64=270;
// The dedicated child accepts one Start. Its retained kernel owner lives until process exit.
// OS teardown closes these handles; that fact does not confirm native unsubscribe.
static CHILD_MONITOR:OnceLock<Arc<Monitor>>=OnceLock::new();
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Timing{prepare_seconds:u64,active_seconds:u64}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document{schema:u8,mode:String,global_cache_authorized:bool,cache_fields:Vec<String>,timing:Timing,monitor:Producer,session:Grant}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready{schema:u8,kind:String,generation:String,owner_session:String,round_id:String,scope_sha256:String,candidate_sha256:String,ready:bool,source:String,parent_pid:u32,parent_created:u64,nonce:String,producer_pid:u32,producer_created:u64,monitor_sequence:u64}
pub(crate) struct Permission{document:Vec<u8>,pub base:Grant,deadline:Instant,prepare_deadline:Instant,active_deadline:OnceLock<Instant>,pub nonce:String,pub parent_created:u64,pub fingerprint:String,producer:Producer,monitor:OnceLock<Arc<Monitor>>}
fn read(path:&Path)->Result<Vec<u8>,&'static str>{grant::no_reparse(path)?;let mut b=Vec::new();std::fs::File::open(path).map_err(|_|"permission_unavailable")?.take(8193).read_to_end(&mut b).map_err(|_|"permission_unavailable")?;if b.len()>8192{return Err("permission_oversized");}Ok(b)}
fn parse(b:&[u8])->Result<Document,&'static str>{let d:Document=serde_json::from_slice(b).map_err(|_|"focus_permission_required")?;if d.schema!=4||d.mode!="focus_evidence_no_send"||!d.global_cache_authorized||d.cache_fields!=["ProcessId","RuntimeId","ControlType"]||d.timing.prepare_seconds!=PREPARE_SECONDS||d.timing.active_seconds!=ACTIVE_SECONDS||!d.monitor.valid(){return Err("global_cache_permission_required");}Ok(d)}
fn validate_session(session:&Grant,args:&SessionCheckArgs,owner:&str,scope:&str,candidate:&str,now:u64)->Result<(),&'static str>{session.validate_with_max_lifetime(args,owner,scope,candidate,now,PREPARE_SECONDS+ACTIVE_SECONDS)}
impl Permission {
    pub(crate) fn load(args:&SessionCheckArgs)->Result<Self,&'static str>{Self::load_inner(args,false)}
    fn load_inner(args:&SessionCheckArgs,child:bool)->Result<Self,&'static str>{
        let root=std::env::var_os("PINFEATHER_FOCUS_EVIDENCE_SCOPE_DIR").ok_or("scope_required")?;let root=Path::new(&root);
        if !root.is_absolute()||args.grant_file.parent()!=Some(root)||args.profile_dir.parent()!=Some(root)||args.grant_file.file_name().and_then(|v|v.to_str())!=Some("FOCUS-EVIDENCE-GRANT.json"){return Err("scope_mismatch");}
        let owner=std::env::var("CODEX_THREAD_ID").map_err(|_|"owner_required")?;if std::env::var("CODEX_SESSION_ID").ok().as_deref()!=Some(&owner){return Err("owner_required");}
        let scope=std::env::var("PINFEATHER_FOCUS_EVIDENCE_SCOPE_SHA256").map_err(|_|"scope_required")?;
        let document=read(&args.grant_file)?;let d=parse(&document)?;let now=grant::now()?;
        let digest=grant::sha256(std::fs::File::open(std::env::current_exe().map_err(|_|"candidate_required")?).map_err(|_|"candidate_required")?)?;
        validate_session(&d.session,args,&owner,&scope,&digest,now)?;grant::no_reparse(&args.profile_dir)?;if !child&&args.profile_dir.exists(){return Err("fresh_profile_required");}
        let fingerprint=grant::sha256(&document[..])?;
        let loaded=Instant::now();let deadline=loaded+Duration::from_secs(d.session.expires_at-now);
        if d.monitor.producer_pid==std::process::id(){return Err("independent_monitor_required");}
        let permission=Self{document,fingerprint,nonce:uuid::Uuid::new_v4().simple().to_string(),parent_created:super::process::creation(std::process::id()).ok_or("parent_unavailable")?,deadline,prepare_deadline:deadline.min(loaded+Duration::from_secs(PREPARE_SECONDS)),active_deadline:OnceLock::new(),base:d.session,producer:d.monitor,monitor:OnceLock::new()};
        if !child{permission.attach_monitor(std::process::id(),true)?;}Ok(permission)
    }
    fn alive_at(&self,now:Instant,wall:u64)->bool{now<self.deadline()&&wall<self.base.expires_at}
    pub(crate) fn alive(&self)->bool{self.monitor.get().is_some_and(|m|!m.requested())&&grant::now().is_ok_and(|wall|self.alive_at(Instant::now(),wall))}
    // Final evidence checks accept our own CLOSED receipt; action authorization does not.
    // Callers run this bounded IO outside controller/state/clipboard locks.
    pub(crate) fn evidence_healthy(&self,args:&SessionCheckArgs,generation:&str)->bool{
        let Some(monitor)=self.monitor.get()else{return false;};
        let result=(||{
            if !self.alive()||read(&args.grant_file)?!=self.document{return Err("focus_permission_changed");}
            monitor.admit(&args.grant_file.with_file_name("FOCUS-EVIDENCE-MONITOR.json"),&Binding{grant:&self.base,parent_pid:std::process::id(),parent_created:self.parent_created,generation,nonce:&self.nonce},&self.producer,1,monitor::now_ms()?)?;Ok(())
        })();
        if result.is_err(){monitor.fail();}result.is_ok()
    }
    fn attach_monitor(&self,parent_pid:u32,create:bool)->Result<(),&'static str>{self.monitor.set(Arc::new(Monitor::connect(&self.producer,parent_pid,self.parent_created,&self.nonce,create)?)).map_err(|_|"monitor_epoch_consumed")}
    pub(crate) fn cancellation_source(&self)->Option<Arc<dyn crate::auto_paste::CancellationRequest>>{self.monitor.get().map(|m|m.clone() as Arc<dyn crate::auto_paste::CancellationRequest>)}
    pub(crate) fn deadline(&self)->Instant{self.deadline.min(*self.active_deadline.get().unwrap_or(&self.prepare_deadline))}
    fn activate_at(&self,now:Instant,wall:u64)->Result<(),&'static str>{
        if self.active_deadline.get().is_some(){return Err("activation_consumed");}
        if !self.alive_at(now,wall){return Err("preparation_expired");}
        self.active_deadline.set(self.deadline.min(now+Duration::from_secs(ACTIVE_SECONDS))).map_err(|_|"activation_consumed")
    }
    pub(crate) fn activate(&self)->Result<(),&'static str>{self.activate_at(Instant::now(),grant::now()?)}
    pub(crate) fn ready(&self,args:&SessionCheckArgs,generation:&str)->Result<(),&'static str>{self.ready_for(args,generation,std::process::id())}
    fn ready_for(&self,args:&SessionCheckArgs,generation:&str,parent_pid:u32)->Result<(),&'static str>{
        let monitor=self.monitor.get().ok_or("monitor_required")?;
        let result=(||{
        if !self.alive()||read(&args.grant_file)?!=self.document{return Err("focus_permission_changed");}
        if args.grant_file.with_file_name("FOCUS-EVIDENCE-CLOSED.json").try_exists().map_err(|_|"monitor_unavailable")?{return Err("round_closed");}
        let r:Ready=serde_json::from_slice(&read(&args.grant_file.with_file_name("FOCUS-EVIDENCE-READY.json"))?).map_err(|_|"fresh_focus_readiness_required")?;
        if r.parent_pid!=parent_pid||r.parent_created!=self.parent_created||r.nonce!=self.nonce||r.schema!=3||r.kind!="focus_evidence_ready_permission"||r.generation!=generation||r.owner_session!=self.base.owner_session||r.round_id!=self.base.round_id||r.scope_sha256!=self.base.scope_sha256||r.candidate_sha256!=self.base.candidate_sha256||!r.ready||r.source.trim().is_empty()||r.source.len()>512||r.producer_pid!=self.producer.producer_pid||r.producer_created!=self.producer.producer_created||r.monitor_sequence==0{return Err("fresh_focus_readiness_required");}
        monitor.admit(&args.grant_file.with_file_name("FOCUS-EVIDENCE-MONITOR.json"),&Binding{grant:&self.base,parent_pid,parent_created:self.parent_created,generation,nonce:&self.nonce},&self.producer,r.monitor_sequence,monitor::now_ms()?)?;Ok(())
        })();if result.is_err(){monitor.fail();}result
    }
    pub(super) fn child(start:&super::Start)->Result<(),&'static str>{
        let args=SessionCheckArgs{grant_file:start.grant_file.clone(),profile_dir:start.profile_dir.clone()};
        let mut permission=Self::load_inner(&args,true)?;permission.nonce=start.nonce.clone();permission.parent_created=start.parent_created;
        permission.attach_monitor(start.product_pid,false)?;
        permission.child_context(&args,start,||super::process::approved_parent(start.product_pid,start.parent_created)&&super::process::in_owned_job(&start.nonce),&CHILD_MONITOR)
    }
    fn child_context(&self,args:&SessionCheckArgs,start:&super::Start,owned:impl FnOnce()->bool,owner:&OnceLock<Arc<Monitor>>)->Result<(),&'static str>{
        if let Some(retained)=owner.get(){retained.fail();return Err("child_epoch_consumed");}
        if self.fingerprint!=start.permission_sha256{return Err("focus_permission_changed");}
        self.ready_for(args,&start.generation,start.product_pid)?;
        if start.parent_created!=self.parent_created||start.nonce!=self.nonce||!owned(){return Err("owned_parent_required");}
        let monitor=self.monitor.get().ok_or("monitor_required")?.clone();
        owner.set(monitor).map_err(|rejected|{rejected.fail();"child_epoch_consumed"})
    }
    pub(crate) fn receipt(&self,args:&SessionCheckArgs,generation:&str,stage:&str,closed:bool)->Result<(),&'static str>{
        let path=args.grant_file.with_file_name(format!("FOCUS-EVIDENCE-{stage}.json"));
        let b=serde_json::to_vec(&serde_json::json!({"schema":3,"kind":"focus_evidence_receipt","generation":generation,"owner_session":self.base.owner_session,"round_id":self.base.round_id,"scope_sha256":self.base.scope_sha256,"candidate_sha256":self.base.candidate_sha256,"owned_resources_closed":closed,"authorizes_paste":false,"retry_allowed":false,"parent_pid":std::process::id(),"parent_created":self.parent_created,"nonce":self.nonce,"producer_pid":self.producer.producer_pid,"producer_created":self.producer.producer_created})).map_err(|_|"receipt_failed")?;
        std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|_|"round_consumed")?.write_all(&b).map_err(|_|"receipt_failed")
    }
    fn result_bytes(&self,generation:&str,result:&impl serde::Serialize)->Result<Vec<u8>,&'static str>{
        let bytes=serde_json::to_vec(&serde_json::json!({"schema":1,"kind":"focus_evidence_result","generation":generation,"owner_session":self.base.owner_session,"round_id":self.base.round_id,"scope_sha256":self.base.scope_sha256,"candidate_sha256":self.base.candidate_sha256,"parent_pid":std::process::id(),"parent_created":self.parent_created,"nonce":self.nonce,"producer_pid":self.producer.producer_pid,"producer_created":self.producer.producer_created,"authorizes_paste":false,"result":result})).map_err(|_|"result_encoding_failed")?;
        if bytes.len()>8192{return Err("result_oversized");}Ok(bytes)
    }
    pub(crate) fn result(&self,args:&SessionCheckArgs,generation:&str,result:&impl serde::Serialize)->Result<(),&'static str>{write_result(&args.grant_file.with_file_name("FOCUS-EVIDENCE-RESULT.json"),&self.result_bytes(generation,result)?)}
    fn callback_trace_bytes(&self,generation:&str,trace:&super::trace::Trace)->Result<Vec<u8>,&'static str>{
        if !super::token(generation){return Err("invalid_trace_generation");}
        let bytes=serde_json::to_vec(&serde_json::json!({"schema":1,"kind":"focus_evidence_callback_trace","generation":generation,"owner_session":self.base.owner_session,"round_id":self.base.round_id,"scope_sha256":self.base.scope_sha256,"candidate_sha256":self.base.candidate_sha256,"parent_pid":std::process::id(),"parent_created":self.parent_created,"nonce":self.nonce,"producer_pid":self.producer.producer_pid,"producer_created":self.producer.producer_created,"authorizes_paste":false,"trace":trace})).map_err(|_|"trace_encoding_failed")?;
        if bytes.len()>32768{return Err("trace_oversized");}Ok(bytes)
    }
    pub(crate) fn callback_trace(&self,args:&SessionCheckArgs,generation:&str,trace:&super::trace::Trace)->Result<(),&'static str>{write_callback_trace(&args.grant_file.with_file_name("FOCUS-EVIDENCE-CALLBACK-TRACE.json"),&self.callback_trace_bytes(generation,trace)?)}
}
fn write_callback_trace(path:&Path,bytes:&[u8])->Result<(),&'static str>{
    if bytes.len()>32768{return Err("trace_oversized");}grant::no_reparse(path)?;
    let mut file=std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|_|"trace_creation_failed")?;
    file.write_all(bytes).and_then(|_|file.flush()).map_err(|_|"trace_write_failed")
}
fn write_result(path:&Path,bytes:&[u8])->Result<(),&'static str>{
    if bytes.len()>8192{return Err("result_oversized");}grant::no_reparse(path)?;
    let mut file=std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|_|"result_creation_failed")?;
    file.write_all(bytes).and_then(|_|file.flush()).map_err(|_|"result_write_failed")
}
#[cfg(test)]mod tests{use super::*;#[test]fn focus_permission_rejects_legacy_and_marker_only(){for v in [serde_json::json!({"schema":1,"mode":"no_send"}),serde_json::json!({"schema":2,"global_cache_authorized":true}),serde_json::json!({"__PINFEATHER_FOCUS_EVIDENCE_V1__":true})]{assert!(parse(&serde_json::to_vec(&v).unwrap()).is_err());}}}

#[cfg(test)]mod preparation_regressions {
    use super::*;
    #[test]fn focus_preparation_window_survives_chat_delay_while_legacy_remains_short(){
        let args=SessionCheckArgs{profile_dir:r"D:\Synthetic\timing\profile".into(),grant_file:r"D:\Synthetic\timing\FOCUS-EVIDENCE-GRANT.json".into()};
        let value=serde_json::json!({"schema":1,"mode":"no_send","owner_session":"synthetic-owner","round_id":"synthetic-timing","scope_sha256":"a".repeat(64),"candidate_sha256":"b".repeat(64),"profile_dir":args.profile_dir,"authorized":true,"prepare_ready":false,"authorization_source":"offline synthetic timing","issued_at":100,"expires_at":2170});
        let session:Grant=serde_json::from_value(value).unwrap();
        assert!(validate_session(&session,&args,"synthetic-owner",&"a".repeat(64),&"b".repeat(64),500).is_ok(),"human preparation must remain valid after the old270s window");
        assert!(session.validate(&args,"synthetic-owner",&"a".repeat(64),&"b".repeat(64),500).is_err(),"legacy V1 must keep its270s bound");
        let mut oversized=session.clone();oversized.expires_at+=1;
        assert!(validate_session(&oversized,&args,"synthetic-owner",&"a".repeat(64),&"b".repeat(64),500).is_err());
        let mut legacy=session.clone();legacy.expires_at=370;
        assert!(legacy.validate(&args,"synthetic-owner",&"a".repeat(64),&"b".repeat(64),200).is_ok());legacy.expires_at=371;
        assert!(legacy.validate(&args,"synthetic-owner",&"a".repeat(64),&"b".repeat(64),200).is_err());
    }
}

#[cfg(test)]mod phase_clock_tests {
    use super::*;
    fn permission(now:Instant,wall:u64)->Permission{
        let base:Grant=serde_json::from_value(serde_json::json!({"schema":1,"mode":"no_send","owner_session":"synthetic-owner","round_id":"synthetic-clock","scope_sha256":"a".repeat(64),"candidate_sha256":"b".repeat(64),"profile_dir":r"D:\Synthetic\clock\profile","authorized":true,"prepare_ready":false,"authorization_source":"offline only","issued_at":wall,"expires_at":wall+2070})).unwrap();
        Permission{base,document:vec![],deadline:now+Duration::from_secs(2070),prepare_deadline:now+Duration::from_secs(1800),active_deadline:OnceLock::new(),nonce:"b".repeat(32),parent_created:9,fingerprint:"c".repeat(64),producer:Producer{producer_pid:1,producer_created:1,max_age_ms:3000},monitor:OnceLock::new()}
    }
    #[test]fn focus_callback_trace_is_bound_optional_and_create_new(){
        let p=permission(Instant::now(),100);let mut owner=super::super::tests::synthetic_owner();owner.close(Instant::now()+Duration::from_secs(1));
        let trace=owner.callback_trace.as_ref().unwrap();let bytes=p.callback_trace_bytes(&"a".repeat(32),trace).unwrap();let v:serde_json::Value=serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v.as_object().unwrap().len(),14);assert_eq!(v["kind"],"focus_evidence_callback_trace");assert_eq!(v["schema"],1);assert_eq!(v["owner_session"],"synthetic-owner");assert_eq!(v["round_id"],"synthetic-clock");assert_eq!(v["scope_sha256"],"a".repeat(64));assert_eq!(v["candidate_sha256"],"b".repeat(64));assert_eq!(v["generation"],"a".repeat(32));assert_eq!(v["nonce"],p.nonce);assert_eq!(v["parent_pid"],std::process::id());assert_eq!(v["parent_created"],9);assert_eq!(v["producer_pid"],1);assert_eq!(v["producer_created"],1);assert_eq!(v["authorizes_paste"],false);assert_eq!(v["trace"]["pairing"],"unpaired");assert!(p.callback_trace_bytes("old",trace).is_err());
        let root=std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap()).join(uuid::Uuid::new_v4().simple().to_string());std::fs::create_dir_all(&root).unwrap();let args=SessionCheckArgs{grant_file:root.join("FOCUS-EVIDENCE-GRANT.json"),profile_dir:root.join("unused-synthetic-profile")};
        let before=(owner.evidence.clone(),owner.cleanup.clone());p.callback_trace(&args,&"a".repeat(32),trace).unwrap();assert!(p.callback_trace(&args,&"a".repeat(32),trace).is_err());assert_eq!(std::fs::read(root.join("FOCUS-EVIDENCE-CALLBACK-TRACE.json")).unwrap(),bytes);assert_eq!((owner.evidence,owner.cleanup),before);
        let path=root.join("boundary.json");assert!(write_callback_trace(&path,&vec![b' ';32769]).is_err());assert!(!path.exists());write_callback_trace(&path,&vec![b' ';32768]).unwrap();assert_eq!(std::fs::metadata(&path).unwrap().len(),32768);
    }
    #[test]fn focus_terminal_result_binds_instance_and_preserves_refusal_separately_from_cleanup(){
        let p=permission(Instant::now(),100);
        let result=serde_json::json!({"phase":"closed","outcome":"capture_failed","resources_closed":true,"focus_evidence":super::super::Evidence::default(),"cleanup":super::super::Cleanup::default()});
        let bytes=p.result_bytes(&"a".repeat(32),&result).unwrap();
        let value:serde_json::Value=serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value.as_object().unwrap().len(),14);assert_eq!(value["schema"],1);assert_eq!(value["kind"],"focus_evidence_result");
        assert_eq!(value["owner_session"],"synthetic-owner");assert_eq!(value["generation"],"a".repeat(32));assert_eq!(value["nonce"],p.nonce);
        assert_eq!(value["parent_pid"],std::process::id());assert_eq!(value["parent_created"],9);assert_eq!(value["producer_pid"],1);assert_eq!(value["producer_created"],1);
        assert_eq!(value["scope_sha256"],"a".repeat(64));assert_eq!(value["candidate_sha256"],"b".repeat(64));assert_eq!(value["round_id"],"synthetic-clock");
        assert_eq!(value["result"],result);assert_eq!(value["authorizes_paste"],false);assert!(bytes.len()<=8192);
    }
    #[test]fn focus_terminal_result_is_bounded_and_never_overwrites_an_existing_report(){
        let p=permission(Instant::now(),100);assert!(p.result_bytes(&"a".repeat(32),&"x".repeat(8193)).is_err());
        let root=std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap()).join(uuid::Uuid::new_v4().simple().to_string());std::fs::create_dir_all(&root).unwrap();
        let path=root.join("FOCUS-EVIDENCE-RESULT.json");write_result(&path,b"first").unwrap();
        assert!(write_result(&path,b"second").is_err());assert_eq!(std::fs::read(&path).unwrap(),b"first");
    }
    #[test]fn focus_terminal_result_emits_a_real_serialized_fixture_for_the_maintained_consumer(){
        let p=permission(Instant::now(),100);let data=std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap());
        let root=data.join(uuid::Uuid::new_v4().simple().to_string());std::fs::create_dir_all(&root).unwrap();
        let args=SessionCheckArgs{grant_file:root.join("FOCUS-EVIDENCE-GRANT.json"),profile_dir:root.join("unused-synthetic-profile")};let generation="a".repeat(32);
        let evidence=super::super::Evidence{result:"recorded".into(),initial_match:true,equal:true,quality:"complete_local".into(),..Default::default()};
        let cleanup=super::super::Cleanup{terminal:"closed_confirmed".into(),owned_resources_closed:true,subscription_cleanup:"confirmed".into()};
        let result=serde_json::json!({"phase":"closed","outcome":"observed_no_send","resources_closed":true,"focus_evidence":evidence,"cleanup":cleanup});
        p.receipt(&args,&generation,"PAGE",false).unwrap();p.receipt(&args,&generation,"CONSUMED",false).unwrap();p.result(&args,&generation,&result).unwrap();
        let report:serde_json::Value=serde_json::from_slice(&std::fs::read(root.join("FOCUS-EVIDENCE-RESULT.json")).unwrap()).unwrap();
        let expected=serde_json::json!({"owner_session":p.base.owner_session,"round_id":p.base.round_id,"scope_sha256":p.base.scope_sha256,"candidate_sha256":p.base.candidate_sha256});
        let mut closed=report.as_object().unwrap().clone();closed.remove("result");closed.insert("schema".into(),serde_json::json!(3));closed.insert("kind".into(),serde_json::json!("focus_evidence_receipt"));closed.insert("owned_resources_closed".into(),serde_json::json!(true));closed.insert("retry_allowed".into(),serde_json::json!(false));
        let binding=serde_json::json!({"expected":expected,"grant":{"monitor":{"producer_pid":p.producer.producer_pid,"producer_created":p.producer.producer_created}},"closed":closed});
        std::fs::write(root.join("BINDING.json"),serde_json::to_vec(&binding).unwrap()).unwrap();
        std::fs::write(data.join("TERMINAL-RESULT-FIXTURE.json"),serde_json::to_vec(&serde_json::json!({"root":root,"synthetic_only":true})).unwrap()).unwrap();
    }
    #[test]fn focus_delayed_arm_starts_a_fresh_bounded_operation_clock(){
        let now=Instant::now();let p=permission(now,100);
        assert!(p.alive_at(now+Duration::from_secs(600),700));assert_eq!(p.deadline(),now+Duration::from_secs(1800));
        p.activate_at(now+Duration::from_secs(600),700).unwrap();assert_eq!(p.deadline(),now+Duration::from_secs(870));
        assert!(p.alive_at(now+Duration::from_secs(869),969));assert!(!p.alive_at(now+Duration::from_secs(870),970));
        assert!(p.activate_at(now+Duration::from_secs(700),800).is_err());assert_eq!(p.deadline(),now+Duration::from_secs(870));
    }
    #[test]fn focus_expired_preparation_cannot_arm_or_be_revived_by_wall_rollback(){
        let now=Instant::now();let p=permission(now,100);
        assert!(!p.alive_at(now+Duration::from_secs(1800),100));assert!(p.activate_at(now+Duration::from_secs(1800),100).is_err());assert!(p.active_deadline.get().is_none());
        let p=permission(now,100);assert!(p.activate_at(now+Duration::from_secs(1),2170).is_err());
    }
    #[test]fn focus_active_clock_ignores_wall_rollback_and_obeys_outer_expiry(){
        let now=Instant::now();let mut p=permission(now,100);p.deadline=now+Duration::from_secs(650);
        p.activate_at(now+Duration::from_secs(600),700).unwrap();assert_eq!(p.deadline(),now+Duration::from_secs(650));
        assert!(!p.alive_at(now+Duration::from_secs(650),100));assert!(!p.alive_at(now+Duration::from_secs(601),2170));
        let p=permission(now,100);p.activate_at(now+Duration::from_secs(600),700).unwrap();assert!(!p.alive_at(now+Duration::from_secs(870),100));
    }
    #[test]fn focus_concurrent_arm_can_publish_only_one_deadline(){
        use std::sync::{Arc,Barrier};
        let now=Instant::now();let p=Arc::new(permission(now,100));let barrier=Arc::new(Barrier::new(3));
        let handles:Vec<_>=[600,610].into_iter().map(|seconds|{let p=p.clone();let barrier=barrier.clone();std::thread::spawn(move||{barrier.wait();(seconds,p.activate_at(now+Duration::from_secs(seconds),100+seconds).is_ok())})}).collect();
        barrier.wait();let outcomes:Vec<_>=handles.into_iter().map(|h|h.join().unwrap()).collect();assert_eq!(outcomes.iter().filter(|(_,ok)|*ok).count(),1);
        let seconds=outcomes.into_iter().find(|(_,ok)|*ok).unwrap().0;assert_eq!(p.deadline(),now+Duration::from_secs(seconds+270));
    }
    #[test]fn focus_timing_schema_requires_explicit_fixed_phase_limits(){
        let value=serde_json::json!({"schema":4,"mode":"focus_evidence_no_send","monitor":{"producer_pid":1,"producer_created":1,"max_age_ms":3000},"global_cache_authorized":true,"cache_fields":["ProcessId","RuntimeId","ControlType"],"timing":{"prepare_seconds":1800,"active_seconds":270},"session":{"schema":1,"mode":"no_send","owner_session":"synthetic-owner","round_id":"synthetic-round","scope_sha256":"a".repeat(64),"candidate_sha256":"b".repeat(64),"profile_dir":r"D:\Synthetic\clock\profile","authorized":true,"prepare_ready":false,"authorization_source":"offline only","issued_at":100,"expires_at":2170}});
        assert!(parse(&serde_json::to_vec(&value).unwrap()).is_ok());
        for case in 0..6{let mut bad=value.clone();match case{0=>bad["schema"]=serde_json::json!(2),1=>bad["timing"]["prepare_seconds"]=serde_json::json!(1801),2=>bad["timing"]["active_seconds"]=serde_json::json!(271),3=>{bad.as_object_mut().unwrap().remove("timing");},4=>bad["timing"]["active_seconds"]=serde_json::json!(true),_=>bad["timing"]["extra"]=serde_json::json!(0)};assert!(parse(&serde_json::to_vec(&bad).unwrap()).is_err(),"{case}");}
    }
}

#[cfg(test)]mod authorization_tests {
    use super::*;
    #[test]fn focus_explicit_global_cache_document_is_distinct_and_bounded(){
        let args=SessionCheckArgs{profile_dir:r"D:\Synthetic\focus\profile".into(),grant_file:r"D:\Synthetic\focus\FOCUS-EVIDENCE-GRANT.json".into()};
        let v=serde_json::json!({"schema":4,"mode":"focus_evidence_no_send","monitor":{"producer_pid":1,"producer_created":1,"max_age_ms":3000},"timing":{"prepare_seconds":1800,"active_seconds":270},"global_cache_authorized":true,"cache_fields":["ProcessId","RuntimeId","ControlType"],"session":{"schema":1,"mode":"no_send","owner_session":"synthetic-owner","round_id":"synthetic-round","scope_sha256":"a".repeat(64),"candidate_sha256":"b".repeat(64),"profile_dir":args.profile_dir,"authorized":true,"prepare_ready":false,"authorization_source":"synthetic offline fixture","issued_at":100,"expires_at":200}});
        let doc=parse(&serde_json::to_vec(&v).unwrap()).unwrap();assert!(doc.session.validate(&args,"synthetic-owner",&"a".repeat(64),&"b".repeat(64),101).is_ok());
        for (key,bad) in [("schema",serde_json::json!(1)),("global_cache_authorized",serde_json::json!(false)),("mode",serde_json::json!("no_send")),("cache_fields",serde_json::json!(["ProcessId","Name"])),("extra",serde_json::json!(true))]{let mut b=v.clone();b[key]=bad;assert!(parse(&serde_json::to_vec(&b).unwrap()).is_err(),"{key}");}
        assert!(doc.session.validate(&args,"synthetic-owner",&"a".repeat(64),&"b".repeat(64),200).is_err());
    }
}

#[cfg(test)]pub(crate) mod child_tests {
    use super::*;
    pub(crate) fn fixture()->(Permission,SessionCheckArgs,super::super::Start,serde_json::Value,serde_json::Value){
        let root=std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap()).join(uuid::Uuid::new_v4().simple().to_string());std::fs::create_dir_all(&root).unwrap();
        let args=SessionCheckArgs{profile_dir:root.join("profile"),grant_file:root.join("FOCUS-EVIDENCE-GRANT.json")};let time=grant::now().unwrap();let pid=std::process::id();let created=super::super::process::creation(pid).unwrap();
        let value=serde_json::json!({"schema":4,"mode":"focus_evidence_no_send","monitor":{"producer_pid":pid,"producer_created":created,"max_age_ms":3000},"timing":{"prepare_seconds":1800,"active_seconds":270},"global_cache_authorized":true,"cache_fields":["ProcessId","RuntimeId","ControlType"],"session":{"schema":1,"mode":"no_send","owner_session":"synthetic-owner","round_id":"synthetic-round","scope_sha256":"a".repeat(64),"candidate_sha256":"b".repeat(64),"profile_dir":args.profile_dir,"authorized":true,"prepare_ready":false,"authorization_source":"offline synthetic only","issued_at":time,"expires_at":time+200}});
        let document=serde_json::to_vec(&value).unwrap();let d=parse(&document).unwrap();
        let p=Permission{fingerprint:grant::sha256(&document[..]).unwrap(),base:d.session,document:document.clone(),deadline:Instant::now()+Duration::from_secs(200),prepare_deadline:Instant::now()+Duration::from_secs(200),active_deadline:OnceLock::new(),nonce:uuid::Uuid::new_v4().simple().to_string(),parent_created:created,producer:d.monitor,monitor:OnceLock::new()};
        p.attach_monitor(pid,true).unwrap();
        let mut start=super::super::tests::start();start.product_pid=pid;start.parent_created=created;start.nonce=p.nonce.clone();start.permission_sha256=p.fingerprint.clone();start.grant_file=args.grant_file.clone();start.profile_dir=args.profile_dir.clone();
        let ready=serde_json::json!({"schema":3,"kind":"focus_evidence_ready_permission","generation":start.generation,"owner_session":"synthetic-owner","round_id":"synthetic-round","scope_sha256":"a".repeat(64),"candidate_sha256":"b".repeat(64),"ready":true,"source":"offline synthetic only","parent_pid":pid,"parent_created":created,"nonce":p.nonce,"producer_pid":pid,"producer_created":created,"monitor_sequence":1});
        let snapshot=serde_json::json!({"schema":1,"kind":"focus_evidence_monitor","status":"healthy","owner_session":"synthetic-owner","round_id":"synthetic-round","scope_sha256":"a".repeat(64),"candidate_sha256":"b".repeat(64),"parent_pid":pid,"parent_created":created,"generation":start.generation,"nonce":p.nonce,"producer_pid":pid,"producer_created":created,"sequence":1,"updated_ms":monitor::now_ms().unwrap(),"expires_at":time+200,"error_stage":"","error_category":"","error_type":""});
        std::fs::write(&args.grant_file,document).unwrap();write(&args,"READY",&ready);write(&args,"MONITOR",&snapshot);(p,args,start,ready,snapshot)
    }
    fn write(args:&SessionCheckArgs,name:&str,value:&serde_json::Value){std::fs::write(args.grant_file.with_file_name(format!("FOCUS-EVIDENCE-{name}.json")),serde_json::to_vec(value).unwrap()).unwrap();}
    #[test]fn focus_monitor_evidence_controlpoints_reject_stalled_live_producer_and_never_revive(){
        for boundary in ["before_close","after_close","final_status"]{
            let(p,args,start,_,mut snapshot)=fixture();p.ready(&args,&start.generation).unwrap();
            assert!(p.evidence_healthy(&args,&start.generation));
            if boundary!="before_close"{write(&args,"CLOSED",&serde_json::json!({"synthetic_closed":true}));}
            assert!(p.evidence_healthy(&args,&start.generation),"healthy finalization must accept its own CLOSED");
            snapshot["sequence"]=serde_json::json!(2);snapshot["updated_ms"]=serde_json::json!(monitor::now_ms().unwrap()-4000);write(&args,"MONITOR",&snapshot);
            assert!(p.alive(),"live stalled producer is intentionally kernel-only between controlpoints");
            assert!(!p.evidence_healthy(&args,&start.generation),"{boundary}: stale heartbeat retained evidence authority");
            assert!(!p.alive(),"evidence rejection must latch the shared stop");
            snapshot["sequence"]=serde_json::json!(3);snapshot["updated_ms"]=serde_json::json!(monitor::now_ms().unwrap());write(&args,"MONITOR",&snapshot);
            assert!(!p.evidence_healthy(&args,&start.generation),"late healthy publication revived {boundary}");
        }
    }
    #[test]fn focus_child_permission_instance_and_readiness_gate_precedes_native_registration(){
        for case in ["good","monitor_missing","monitor_failed","monitor_stale","monitor_future","monitor_generation","monitor_nonce","monitor_parent_pid","monitor_parent_created","monitor_producer_pid","monitor_producer_created","monitor_owner","monitor_round","monitor_scope","monitor_candidate","monitor_expired","monitor_sequence","monitor_extra","monitor_malformed","monitor_starting","monitor_closed","monitor_error","missing","revoked","changed","legacy","marker","no_ready","parent","generation","nonce","parent_pid","digest","expired","unrelated_job","closed"]{
            let(p,args,mut start,mut ready,mut snapshot)=fixture();let mut current=SessionCheckArgs{grant_file:args.grant_file.clone(),profile_dir:args.profile_dir.clone()};
            match case {
                "missing"=>current.grant_file=args.grant_file.with_file_name("absent.json"),
                "monitor_missing"=>current.grant_file={let d=args.grant_file.parent().unwrap().join("missing-monitor");std::fs::create_dir(&d).unwrap();let path=d.join("FOCUS-EVIDENCE-GRANT.json");std::fs::write(&path,&p.document).unwrap();std::fs::write(d.join("FOCUS-EVIDENCE-READY.json"),serde_json::to_vec(&ready).unwrap()).unwrap();path},
                "revoked"|"changed"|"legacy"|"marker"=>std::fs::write(&args.grant_file,b"{}").unwrap(),
                "no_ready"=>current.grant_file={let d=args.grant_file.parent().unwrap().join("missing-ready");std::fs::create_dir(&d).unwrap();let path=d.join("FOCUS-EVIDENCE-GRANT.json");std::fs::write(&path,&p.document).unwrap();path},
                "parent"=>ready["parent_created"]=serde_json::json!(1),"parent_pid"=>ready["parent_pid"]=serde_json::json!(1),"generation"=>ready["generation"]=serde_json::json!("c".repeat(32)),"nonce"=>ready["nonce"]=serde_json::json!("c".repeat(32)),
                "digest"=>start.permission_sha256="c".repeat(64),"expired"=>snapshot["expires_at"]=serde_json::json!(0),"closed"=>write(&args,"CLOSED",&serde_json::json!({})),
                "monitor_failed"=>snapshot["status"]=serde_json::json!("failed"),"monitor_starting"=>snapshot["status"]=serde_json::json!("starting"),"monitor_closed"=>snapshot["status"]=serde_json::json!("closed"),
                "monitor_stale"=>snapshot["updated_ms"]=serde_json::json!(monitor::now_ms().unwrap()-4000),"monitor_future"=>snapshot["updated_ms"]=serde_json::json!(monitor::now_ms().unwrap()+10000),
                "monitor_expired"=>snapshot["expires_at"]=serde_json::json!(0),"monitor_sequence"=>snapshot["sequence"]=serde_json::json!(0),"monitor_error"=>snapshot["error_category"]=serde_json::json!("query_failed"),"monitor_extra"=>snapshot["extra"]=serde_json::json!(true),
                _ if case.starts_with("monitor_")=>{let key=case.trim_start_matches("monitor_");let field=match key{"owner"=>"owner_session","round"=>"round_id","scope"=>"scope_sha256","candidate"=>"candidate_sha256",v=>v};if field!="malformed"{snapshot[field]=if field.ends_with("pid")||field.ends_with("created"){serde_json::json!(1)}else{serde_json::json!("wrong")};}},_=>{}
            }
            write(&args,"READY",&ready);write(&args,"MONITOR",&snapshot);if case=="monitor_malformed"{std::fs::write(args.grant_file.with_file_name("FOCUS-EVIDENCE-MONITOR.json"),b"{").unwrap();}
            let mut registrations=0;let owner=OnceLock::new();
            let result=super::super::register_start(&super::super::encode(&start,1536).unwrap(),true,|s|p.child_context(&current,s,||case!="unrelated_job",&owner),|_|{registrations+=1;});
            assert_eq!(result.is_ok(),case=="good","{case}: {:?}",result.as_ref().err());assert_eq!(registrations,usize::from(case=="good"),"{case}");
            assert_eq!(owner.get().is_some(),case=="good","{case}");
        }
    }
    #[test]fn focus_monitor_parent_admission_fatal_latches_and_replay_cannot_restore_authority(){
        for boundary in ["arm","capture","return"]{
            let(p,args,start,ready,mut snapshot)=fixture();assert!(p.ready(&args,&start.generation).is_ok());
            snapshot["status"]=serde_json::json!("failed");snapshot["sequence"]=serde_json::json!(2);write(&args,"MONITOR",&snapshot);
            assert!(p.ready(&args,&start.generation).is_err(),"{boundary}");snapshot["status"]=serde_json::json!("healthy");snapshot["sequence"]=serde_json::json!(3);write(&args,"MONITOR",&snapshot);write(&args,"READY",&ready);
            assert!(!p.alive());assert!(p.ready(&args,&start.generation).is_err());
        }
        for replay in ["lower","same_changed"]{
            let(p,args,start,_,mut snapshot)=fixture();snapshot["sequence"]=serde_json::json!(2);write(&args,"MONITOR",&snapshot);p.ready(&args,&start.generation).unwrap();
            if replay=="lower"{snapshot["sequence"]=serde_json::json!(1);}else{snapshot["updated_ms"]=serde_json::json!(snapshot["updated_ms"].as_u64().unwrap()-1);}
            write(&args,"MONITOR",&snapshot);assert_eq!(p.ready(&args,&start.generation),Err("monitor_replayed"));
        }
    }
    #[test]fn focus_monitor_stop_is_shared_with_child_and_legacy_ready_cannot_bypass(){
        let(p,_args,start,_,_)=fixture();let child=Monitor::connect(&p.producer,start.product_pid,start.parent_created,&start.nonce,false).unwrap();assert!(!child.requested());
        p.monitor.get().unwrap().fail();assert!(child.requested());assert!(!p.alive());
        let(p,args,start,mut ready,_)=fixture();ready["schema"]=serde_json::json!(2);write(&args,"READY",&ready);assert!(p.ready(&args,&start.generation).is_err());
        let _=args;
    }
    #[test]fn focus_child_authorizer_retains_monitor_after_permission_returns(){
        let(p,args,start,_,_)=fixture();let producer=p.producer.clone();let owner=OnceLock::new();
        p.child_context(&args,&start,||true,&owner).unwrap();drop(p);
        assert!(Monitor::connect(&producer,start.product_pid,start.parent_created,&start.nonce,false).is_ok(),"child authority returned after dropping its epoch ownership");
        drop(owner);assert!(Monitor::connect(&producer,start.product_pid,start.parent_created,&start.nonce,false).is_err());
    }
    #[test]fn focus_child_retained_epoch_cannot_be_replaced_or_reused(){
        let(p,args,start,_,_)=fixture();let owner=OnceLock::new();p.child_context(&args,&start,||true,&owner).unwrap();let original=owner.get().unwrap().clone();
        let(other,other_args,other_start,_,_)=fixture();assert_eq!(other.child_context(&other_args,&other_start,||true,&owner),Err("child_epoch_consumed"));assert!(Arc::ptr_eq(&original,owner.get().unwrap()));assert!(original.requested());
        assert!(p.child_context(&args,&start,||true,&owner).is_err());
    }
}
