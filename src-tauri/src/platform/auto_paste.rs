//! Native adapters. Only isolated observer/diagnostic modes invoke UIA; neither touches storage or input.
use crate::auto_paste::*;
use crate::focus_evidence::WinEventTiming;
use std::{sync::{Arc,Mutex,OnceLock,atomic::{AtomicBool,Ordering}},time::{Duration,Instant}};
use std::os::windows::process::CommandExt;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::{Foundation::WAIT_OBJECT_0,System::Threading::WaitForSingleObject};
#[repr(C)]
struct Raw {window:u64,focus:u64,created:u64,pid:u32,tid:u32,normal:u32,desktop:u32,editable:u32,ime:u32,count:u32,control:[i32;64]}
impl Default for Raw {fn default()->Self{unsafe{std::mem::zeroed()}}}
#[repr(C)]
struct RawRejection { phase:u32, reason:[u8;64], hresult:i32, value:i32, has_hresult:u32, has_value:u32 }
impl Default for RawRejection {fn default()->Self{unsafe{std::mem::zeroed()}}}
#[repr(C)]
#[derive(Default,Clone,Copy)]
struct RawWatchDiagnostic {reason:u32,flags:u32,policy:u32,invalid_source:u32,event:u32,relation:u32,object:u32,child:u32,previous:u32,next:u32}
#[derive(Clone,Copy,Debug,PartialEq,Eq,serde::Serialize)]
pub(crate) struct WatchEventSnapshot {
    pub(crate) event:&'static str,pub(crate) relation:&'static str,pub(crate) object:&'static str,pub(crate) child:&'static str,
    pub(crate) previous_policy:u8,pub(crate) next_policy:u8,
}
fn watch_event_snapshot(raw:&RawWatchDiagnostic)->Option<WatchEventSnapshot>{
    if raw.reason!=10||raw.policy>15||raw.previous>15||raw.previous&4!=0||raw.next!=(raw.previous|4)||raw.policy!=raw.next{return None;}
    Some(WatchEventSnapshot{
        event:*["foreground","focus","destroy"].get(raw.event.checked_sub(1)? as usize)?,
        relation:*["panel","target","other","target_other_control","target_process_other_window"].get(raw.relation.checked_sub(1)? as usize)?,
        object:*["window","client","caret","other"].get(raw.object.checked_sub(1)? as usize)?,
        child:*["self","nonself"].get(raw.child.checked_sub(1)? as usize)?,
        previous_policy:raw.previous as u8,next_policy:raw.next as u8,
    })
}
fn watch_diagnostic_line(raw:&RawWatchDiagnostic,cancel_requested:bool,deadline_elapsed:bool)->Option<Vec<u8>>{
    let unavailable=||diagnostic_line(&serde_json::json!({"schema":1,"kind":"auto_paste_watch_check","reason":"diagnostic_unavailable"}));
    if raw.reason==0||raw.flags>7||raw.policy>15||raw.previous>15||raw.next>15{return unavailable();}
    let reason=["","watch_missing","watch_not_ready","watch_invalid","watch_stopped","validation_unavailable","post_failed","ticket_exhausted","ack_unconfirmed","policy_invalid","snapshot_only"].get(raw.reason as usize).copied();
    let source=["none","hooks_failed","ready_unconfirmed","wait_failed","post_failed","ticket_exhausted","ack_unconfirmed"].get(raw.invalid_source as usize).copied();
    let event=["none","foreground","focus","destroy"].get(raw.event as usize).copied();
    let relation=["none","panel","target","other","target_other_control","target_process_other_window"].get(raw.relation as usize).copied();
    let object=["none","window","client","caret","other"].get(raw.object as usize).copied();let child=["none","self","nonself"].get(raw.child as usize).copied();
    let(Some(reason),Some(source),Some(event),Some(relation),Some(object),Some(child))=(reason,source,event,relation,object,child)else{return unavailable();};
    diagnostic_line(&serde_json::json!({"schema":1,"kind":"auto_paste_watch_check","reason":reason,"flags":raw.flags,"policy":raw.policy,"invalid_source":source,"event":event,"relation":relation,"object":object,"child":child,"previous_policy":raw.previous,"next_policy":raw.next,"cancel_requested":cancel_requested,"deadline_elapsed":deadline_elapsed}))
}
unsafe extern "C" {
    fn pf_desktop_watch_origin(panel:u64, out:*mut Raw)->*mut std::ffi::c_void;
    fn pf_desktop_target(out:*mut Raw)->bool;
    fn pf_desktop_origin(out:*mut Raw)->bool;
    fn pf_desktop_observe(out:*mut Raw)->bool;
    fn pf_target(out:*mut Raw)->bool;
    fn pf_uia(out:*mut Raw,rejection:*mut RawRejection)->bool;
    fn pf_watch_start(top:u64,focus:u64,panel:u64,pid:u32,timing:bool)->*mut std::ffi::c_void;
    fn pf_watch_valid(watch:*mut std::ffi::c_void)->bool;
    fn pf_watch_valid_ex(watch:*mut std::ffi::c_void,out:*mut RawWatchDiagnostic)->bool;
    fn pf_watch_diagnostic(watch:*mut std::ffi::c_void,out:*mut RawWatchDiagnostic);
    fn pf_watch_current(watch:*mut std::ffi::c_void)->bool;
    fn pf_desktop_ime_epoch(watch:*mut std::ffi::c_void)->u32;
    fn pf_watch_current_reason(watch:*mut std::ffi::c_void,reason:*mut u32)->bool;
    #[cfg(all(test,feature="test-fixtures"))]fn pf_watch_test_cached_current(flags:u32,policy:u32,reason:*mut u32,ordinary:*mut bool)->bool;
    #[cfg(all(test,feature="test-fixtures"))]fn pf_watch_test_cached_snapshot(out:*mut RawWatchDiagnostic)->bool;
    fn pf_watch_return(watch:*mut std::ffi::c_void)->bool;
    fn pf_watch_stop(watch:*mut std::ffi::c_void,timeout:u32)->bool;
    fn pf_watch_stop_with_timing(watch:*mut std::ffi::c_void,timeout:u32,timing:*mut WinEventTiming)->bool;
    #[cfg(test)]fn pf_policy_step(state:u32,kind:u32,relation:u32)->u32;
    #[cfg(all(test,feature="test-fixtures"))]fn pf_watch_test_drain_gap()->bool;
    #[cfg(all(test,feature="test-fixtures"))]fn pf_watch_test_request_path()->bool;
    #[cfg(all(test,feature="test-fixtures"))]fn pf_watch_test_diagnostics(out:*mut RawWatchDiagnostic)->bool;
    #[cfg(all(test,feature="test-fixtures"))]fn pf_watch_test_focus_event()->bool;
}
pub fn event_diagnostic_entry()->Result<(),&'static str>{event_identity::entry()}
mod event_identity {
    use super::*;
    #[repr(C)]
    #[derive(Clone,Copy,Debug,serde::Serialize,serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct FocusEvent{window:u64,object:i32,child:i32}
    #[derive(serde::Serialize,serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct EventRequest{schema:u8,target:Target,event:FocusEvent}
    #[derive(Clone,Debug,PartialEq,Eq,serde::Serialize,serde::Deserialize)]
    #[serde(rename_all="snake_case")]
    enum Status{SameRuntimeIdSnapshot,DifferentRuntimeIdSnapshot,TargetMismatch,EventOwnerMismatch,ComUnavailable,AccessibleUnavailable,ChildUnsupported,AutomationUnavailable,BridgeUnavailable,RuntimeIdUnavailable,FocusMismatch,TargetChanged,Unknown,EventUnavailable,Cancelled,Deadline,SpawnFailed,TimedOut,Unreaped,MalformedResponse,Busy,Disabled}
    #[derive(Debug,serde::Serialize,serde::Deserialize)]
    #[serde(untagged)]
    enum Hresult{Number(i32),Null(())}
    #[derive(Clone,Debug,PartialEq,Eq,serde::Serialize,serde::Deserialize)]
    #[serde(rename_all="snake_case")]
    enum ControlType{Unknown,Edit,Document,Pane,Group,Window,Other}
    #[derive(Debug,serde::Serialize,serde::Deserialize)]
    #[serde(untagged)]
    enum Fact{Known(bool),Unknown(())}
    impl Fact{fn from_raw(value:u32)->Option<Self>{match value{0=>Some(Self::Unknown(())),1=>Some(Self::Known(false)),2=>Some(Self::Known(true)),_=>None}}}
    #[derive(Debug,serde::Serialize,serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct EventResult{schema:u8,kind:String,status:Status,hresult:Hresult,control_type:ControlType,event_has_focus:Fact,event_matches_focus:Fact,focused_matches_bound:Fact,focus_stable:Fact,event_pid_matches_target:Fact,detail_hresult:Hresult}
    const REQUEST_ENV:&str="PINFEATHER_EVENT_DIAGNOSTIC_REQUEST_V2";
    #[repr(C)]#[derive(Default,Clone,Copy)]struct RawResult{status:u32,hresult:i32,has_hresult:u32,control_type:u32,event_has_focus:u32,event_matches_focus:u32,focused_matches_bound:u32,focus_stable:u32,event_pid_matches_target:u32,detail_hresult:i32,has_detail_hresult:u32}
    unsafe extern "C"{
        fn pf_watch_focus_event(watch:*mut std::ffi::c_void,out:*mut FocusEvent)->bool;
        fn pf_event_identity_v2(bound:*const Raw,event:*const FocusEvent,out:*mut RawResult);
        #[cfg(all(test,feature="test-fixtures"))]fn pf_event_test_focus_details()->bool;
    }
    static SUPERVISOR:Mutex<Option<ObserverSupervisor<EventResult>>>=Mutex::new(Some(ObserverSupervisor::new()));
    impl EventResult{
        fn new(status:Status,hresult:Option<i32>)->Self{Self{schema:2,kind:"auto_paste_event_identity".into(),status,hresult:hresult.map(Hresult::Number).unwrap_or(Hresult::Null(())),control_type:ControlType::Unknown,event_has_focus:Fact::Unknown(()),event_matches_focus:Fact::Unknown(()),focused_matches_bound:Fact::Unknown(()),focus_stable:Fact::Unknown(()),event_pid_matches_target:Fact::Unknown(()),detail_hresult:Hresult::Null(())}}
        fn from_raw(raw:RawResult)->Self{
            if raw.has_hresult>1||raw.has_detail_hresult>1||((raw.status==1||raw.status==2)&&raw.has_hresult!=0)||(raw.status==1&&raw.event_matches_focus!=2){return Self::new(Status::Unknown,None);}
            let statuses=[Status::Unknown,Status::SameRuntimeIdSnapshot,Status::DifferentRuntimeIdSnapshot,Status::TargetMismatch,Status::EventOwnerMismatch,Status::ComUnavailable,Status::AccessibleUnavailable,Status::ChildUnsupported,Status::AutomationUnavailable,Status::BridgeUnavailable,Status::RuntimeIdUnavailable,Status::FocusMismatch,Status::TargetChanged];
            let Some(status)=statuses.get(raw.status as usize).filter(|_|raw.has_hresult<=1)else{return Self::new(Status::Unknown,None);};
            let controls=[ControlType::Unknown,ControlType::Edit,ControlType::Document,ControlType::Pane,ControlType::Group,ControlType::Window,ControlType::Other];
            let Some(control)=controls.get(raw.control_type as usize)else{return Self::new(Status::Unknown,None);};
            let(Some(has),Some(same),Some(bound),Some(stable),Some(pid))=(Fact::from_raw(raw.event_has_focus),Fact::from_raw(raw.event_matches_focus),Fact::from_raw(raw.focused_matches_bound),Fact::from_raw(raw.focus_stable),Fact::from_raw(raw.event_pid_matches_target))else{return Self::new(Status::Unknown,None);};
            let mut result=Self::new(status.clone(),(raw.has_hresult==1).then_some(raw.hresult));
            result.control_type=control.clone();result.event_has_focus=has;result.event_matches_focus=same;result.focused_matches_bound=bound;result.focus_stable=stable;result.event_pid_matches_target=pid;result.detail_hresult=if raw.has_detail_hresult==1{Hresult::Number(raw.detail_hresult)}else{Hresult::Null(())};result
        }
    }
    fn decode_request(bytes:&[u8])->Option<EventRequest>{
        if bytes.len()>4096{return None;}let value:EventRequest=serde_json::from_slice(bytes).ok()?;
        let target=&value.target;
        (value.schema==2&&target.window!=0&&target.focus!=0&&target.pid!=0&&target.tid!=0&&target.created!=0&&!target.control.is_empty()&&target.control.len()<=64&&value.event.window!=0&&value.event.object==-4).then_some(value)
    }
    fn decode_result(bytes:&[u8])->Option<EventResult>{
        if bytes.len()>512{return None;}let value:EventResult=serde_json::from_slice(bytes).ok()?;
        if matches!(value.status,Status::SameRuntimeIdSnapshot|Status::DifferentRuntimeIdSnapshot)&&!matches!(value.hresult,Hresult::Null(())){return None;}
        if value.status==Status::SameRuntimeIdSnapshot&&!matches!(value.event_matches_focus,Fact::Known(true)){return None;}
        (value.schema==2&&value.kind=="auto_paste_event_identity"&&!matches!(value.status,Status::EventUnavailable|Status::Cancelled|Status::Deadline|Status::SpawnFailed|Status::TimedOut|Status::Unreaped|Status::MalformedResponse|Status::Busy|Status::Disabled)).then_some(value)
    }
    fn decode_entry(reader:impl std::io::Read,request:impl FnOnce()->Option<String>)->Option<EventRequest>{
        use std::io::Read;
        let mut handshake=Vec::new();reader.take(3).read_to_end(&mut handshake).ok()?;
        if handshake!=b"go"{return None;}decode_request(request()?.as_bytes())
    }
    pub(super) fn entry()->Result<(),&'static str>{
        use std::io::Write;
        let request=decode_entry(std::io::stdin(),||std::env::var(REQUEST_ENV).ok()).ok_or("event request")?;
        let target=&request.target;let mut bound=Raw::default();bound.window=target.window as u64;bound.focus=target.focus as u64;bound.created=target.created;bound.pid=target.pid;bound.tid=target.tid;bound.count=target.control.len() as u32;bound.control[..target.control.len()].copy_from_slice(&target.control);
        let mut raw=RawResult::default();unsafe{pf_event_identity_v2(&bound,&request.event,&mut raw);}
        let bytes=serde_json::to_vec(&EventResult::from_raw(raw)).map_err(|_|"event encoding")?;
        if bytes.len()>512{return Err("event response bound");}
        std::io::stdout().write_all(&bytes).map_err(|_|"event response")
    }
    struct EventProcess(NativeProcess);
    impl ObservationProcess<EventResult> for EventProcess{
        fn wait(&mut self,deadline:Instant)->bool{self.0.wait(deadline)}
        fn terminate(&mut self){self.0.terminate();}
        fn reap(&mut self,deadline:Instant)->bool{self.0.reap(deadline)}
        fn response(&mut self)->Option<EventResult>{
            use std::io::Read;
            if !self.0.valid||!self.0.child.wait().is_ok_and(|status|status.success()){return None;}
            let mut bytes=Vec::new();self.0.child.stdout.take()?.take(513).read_to_end(&mut bytes).ok()?;
            decode_result(&bytes)
        }
    }
    fn spawn(request:&EventRequest,cancel:&Cancellation)->Option<Box<dyn ObservationProcess<EventResult>>>{
        use std::io::Write;
        let bytes=serde_json::to_vec(request).ok()?;decode_request(&bytes)?;
        let mut command=std::process::Command::new(std::env::current_exe().ok()?);
        command.arg("--auto-paste-event-diagnostic-v2").env(REQUEST_ENV,String::from_utf8(bytes).ok()?).stdin(std::process::Stdio::piped());
        let mut process=NativeProcess::spawn_command(&mut command)?;
        if process.valid{
            let(requested,elapsed)=cancel.diagnostic_state();
            let started=!requested&&!elapsed&&process.child.stdin.take().is_some_and(|mut stdin|stdin.write_all(b"go").is_ok());
            if !started{process.valid=false;process.terminate();}
        }
        Some(Box::new(EventProcess(process)))
    }
    fn result_for_outcome(outcome:&str)->EventResult{
        EventResult::new(match outcome{"deadline"=>Status::Deadline,"spawn_failed"=>Status::SpawnFailed,"timed_out"=>Status::TimedOut,"unreaped"=>Status::Unreaped,"busy"=>Status::Busy,"disabled"=>Status::Disabled,_=>Status::MalformedResponse},None)
    }
    fn collect(cancel:&Cancellation,request:impl FnOnce()->Option<EventRequest>,query:impl FnOnce(&EventRequest,Instant)->EventResult)->EventResult{
        let(requested,elapsed)=cancel.diagnostic_state();
        if requested{return EventResult::new(Status::Cancelled,None);}if elapsed{return EventResult::new(Status::Deadline,None);}
        let Some(request)=request()else{return EventResult::new(Status::EventUnavailable,None);};
        query(&request,cancel.deadline())
    }
    pub(super) fn applicable(stage:&str,raw:&RawWatchDiagnostic)->bool{stage=="return_watch"&&raw.reason==9&&raw.event==2}
    fn emit(result:&EventResult){if let Ok(value)=serde_json::to_value(result){if let Some(bytes)=diagnostic_line(&value){write_diagnostic(&bytes);}}}
    pub(super) fn diagnose(session:&NativeSession,cancel:&Cancellation){
        let result=collect(cancel,||{
            let mut event=FocusEvent{window:0,object:0,child:0};
            if !unsafe{pf_watch_focus_event(session.watch as _,&mut event)}{return None;}
            let request=EventRequest{schema:2,target:session.bound.target.clone(),event};
            decode_request(&serde_json::to_vec(&request).ok()?)
        },|request,deadline|{
            struct Active(Option<ObserverSupervisor<EventResult>>);
            impl Drop for Active{fn drop(&mut self){*SUPERVISOR.lock().unwrap_or_else(|e|e.into_inner())=self.0.take();}}
            let Some(supervisor)=SUPERVISOR.try_lock().ok().and_then(|mut value|value.take())else{return EventResult::new(Status::Busy,None);};
            let mut active=Active(Some(supervisor));let supervisor=active.0.as_mut().unwrap();
            supervisor.observe(||spawn(request,cancel),deadline).unwrap_or_else(||result_for_outcome(supervisor.last_outcome()))
        });
        emit(&result);
    }
    pub(super) fn cleanup(deadline:Instant)->bool{
        SUPERVISOR.try_lock().ok().is_some_and(|mut slot|slot.as_mut().is_some_and(|owner|owner.cleanup(deadline)))
    }
    #[cfg(test)]mod tests{
        use super::*;
        fn request()->serde_json::Value{serde_json::json!({"schema":2,"target":{"window":1,"focus":2,"pid":3,"tid":4,"created":5,"control":[1,2]},"event":{"window":6,"object":-4,"child":-7}})}
        fn response()->serde_json::Value{serde_json::json!({"schema":2,"kind":"auto_paste_event_identity","status":"same_runtime_id_snapshot","hresult":null,"control_type":"edit","event_has_focus":true,"event_matches_focus":true,"focused_matches_bound":true,"focus_stable":true,"event_pid_matches_target":true,"detail_hresult":null})}
        #[test]fn auto_paste_event_identity_v2_preserves_different_snapshot_focus_details(){
            let frame=serde_json::json!({"schema":2,"kind":"auto_paste_event_identity","status":"different_runtime_id_snapshot","hresult":null,"control_type":"document","event_has_focus":false,"event_matches_focus":false,"focused_matches_bound":true,"focus_stable":true,"event_pid_matches_target":true,"detail_hresult":null});
            let value=decode_result(&serde_json::to_vec(&frame).unwrap()).expect("v2 must retain focus facts even when event IDs differ");
            assert_eq!(serde_json::to_value(value).unwrap(),frame);
        }
        #[test]fn auto_paste_event_identity_v2_management_result_has_explicit_unknown_facts(){
            let value=serde_json::to_value(EventResult::new(Status::TimedOut,None)).unwrap();
            assert_eq!(value["schema"],2);assert_eq!(value["control_type"],"unknown");
            for key in ["event_has_focus","event_matches_focus","focused_matches_bound","focus_stable","event_pid_matches_target","detail_hresult"]{assert!(value.as_object().unwrap().contains_key(key),"missing required nullable fact");assert!(value[key].is_null());}
        }
        #[test]fn auto_paste_event_identity_v2_raw_details_preserve_false_unknown_and_first_error(){
            let raw=RawResult{status:2,control_type:2,event_has_focus:1,event_matches_focus:1,focused_matches_bound:2,focus_stable:2,event_pid_matches_target:2,detail_hresult:i32::MIN,has_detail_hresult:1,..Default::default()};
            let value=serde_json::to_value(EventResult::from_raw(raw)).unwrap();assert_eq!(value["status"],"different_runtime_id_snapshot");assert_eq!(value["control_type"],"document");assert_eq!(value["event_has_focus"],false);assert_eq!(value["event_matches_focus"],false);assert_eq!(value["focused_matches_bound"],true);assert_eq!(value["focus_stable"],true);assert_eq!(value["event_pid_matches_target"],true);assert_eq!(value["detail_hresult"],i32::MIN);
            let bytes=serde_json::to_vec(&value).unwrap();assert!(bytes.len()+1<=512);assert!(decode_result(&bytes).is_some());
            let unknown=serde_json::to_value(EventResult::from_raw(RawResult{event_has_focus:0,..raw})).unwrap();assert!(unknown["event_has_focus"].is_null());assert_eq!(unknown["status"],"different_runtime_id_snapshot");
            for bad in [RawResult{control_type:7,..raw},RawResult{event_has_focus:3,..raw},RawResult{event_matches_focus:3,..raw},RawResult{focused_matches_bound:3,..raw},RawResult{focus_stable:3,..raw},RawResult{event_pid_matches_target:3,..raw},RawResult{has_detail_hresult:2,..raw}]{let value=serde_json::to_value(EventResult::from_raw(bad)).unwrap();assert_eq!(value["status"],"unknown");assert!(value["event_has_focus"].is_null());}
        }
        #[cfg(feature="test-fixtures")]
        #[test]fn auto_paste_event_identity_v2_native_focus_queries_run_for_different_ids(){assert!(unsafe{pf_event_test_focus_details()},"native metadata collection must preserve false/unknown and query focus for both ID outcomes");}
        #[test]fn auto_paste_event_identity_request_is_strict_and_bounded(){
            let good=request();let bytes=serde_json::to_vec(&good).unwrap();assert!(decode_request(&bytes).is_some());
            for (key,value) in [("schema",serde_json::json!(1)),("extra",serde_json::json!("private"))]{let mut bad=good.clone();bad[key]=value;assert!(decode_request(&serde_json::to_vec(&bad).unwrap()).is_none());}
            for (key,value) in [("window",serde_json::json!(0)),("control",serde_json::json!([])),("control",serde_json::json!(vec![0;65]))]{let mut bad=good.clone();bad["target"][key]=value;assert!(decode_request(&serde_json::to_vec(&bad).unwrap()).is_none());}
            let mut extra=good.clone();extra["event"]["title"]=serde_json::json!("private");assert!(decode_request(&serde_json::to_vec(&extra).unwrap()).is_none());
            for (key,value) in [("window",serde_json::json!(0)),("object",serde_json::json!(-8)),("child",serde_json::json!(2147483648u64))]{let mut bad=good.clone();bad["event"][key]=value;assert!(decode_request(&serde_json::to_vec(&bad).unwrap()).is_none());}
            let duplicate=format!("{{\"schema\":2,{}",&String::from_utf8(bytes).unwrap()[1..]);assert!(decode_request(duplicate.as_bytes()).is_none());
            assert!(decode_request(&vec![b' ';4097]).is_none());
        }
        #[test]fn auto_paste_event_identity_response_cannot_carry_identifiers_or_unknown_values(){
            let good=response();assert_eq!(decode_result(&serde_json::to_vec(&good).unwrap()).unwrap().status,Status::SameRuntimeIdSnapshot);
            for (key,value) in [("schema",serde_json::json!(1)),("kind",serde_json::json!("other")),("status",serde_json::json!("eligible")),("hresult",serde_json::json!(true)),("hresult",serde_json::json!(-1)),("pid",serde_json::json!(123)),("event_has_focus",serde_json::json!(1)),("control_type",serde_json::json!(50004)),("event_matches_focus",serde_json::json!(false)),("detail_hresult",serde_json::json!(true))]{let mut bad=good.clone();bad[key]=value;assert!(decode_result(&serde_json::to_vec(&bad).unwrap()).is_none());}
            for key in ["schema","kind","status","hresult","control_type","event_has_focus","event_matches_focus","focused_matches_bound","focus_stable","event_pid_matches_target","detail_hresult"]{let mut bad=good.clone();bad.as_object_mut().unwrap().remove(key);assert!(decode_result(&serde_json::to_vec(&bad).unwrap()).is_none());}
            assert!(decode_result(&vec![b' ';513]).is_none());
            let mut parent_only=good.clone();parent_only["status"]=serde_json::json!("timed_out");assert!(decode_result(&serde_json::to_vec(&parent_only).unwrap()).is_none());
        }
        #[test]fn auto_paste_event_identity_native_failures_never_become_same(){
            assert_eq!(std::mem::size_of::<RawResult>(),44);assert_eq!(std::mem::align_of::<RawResult>(),4);
            let statuses=[Status::Unknown,Status::SameRuntimeIdSnapshot,Status::DifferentRuntimeIdSnapshot,Status::TargetMismatch,Status::EventOwnerMismatch,Status::ComUnavailable,Status::AccessibleUnavailable,Status::ChildUnsupported,Status::AutomationUnavailable,Status::BridgeUnavailable,Status::RuntimeIdUnavailable,Status::FocusMismatch,Status::TargetChanged];
            for (code,status) in statuses.into_iter().enumerate(){let success=code==1||code==2;let result=EventResult::from_raw(RawResult{status:code as u32,hresult:-1,has_hresult:(!success) as u32,event_matches_focus:2,..Default::default()});assert_eq!(result.status,status);if success{assert!(matches!(result.hresult,Hresult::Null(())));}else{assert!(matches!(result.hresult,Hresult::Number(-1)));}}
            for raw in [RawResult{status:99,..Default::default()},RawResult{status:1,has_hresult:2,..Default::default()},RawResult{status:1,hresult:-1,has_hresult:1,..Default::default()}]{assert_eq!(EventResult::from_raw(raw).status,Status::Unknown);}
        }
        #[test]fn auto_paste_event_identity_requires_job_assignment_handshake_before_request(){
            for bad in [b"".as_slice(),b"g",b"no",b"gox"]{assert!(decode_entry(bad,||panic!("request must not be read before exact handshake")).is_none());}
            assert!(decode_entry(b"go".as_slice(),||None).is_none());
            assert!(decode_entry(b"go".as_slice(),||Some(serde_json::to_string(&request()).unwrap())).is_some());
        }
        #[test]fn auto_paste_event_identity_diagnostic_gate_and_cancellation_do_not_revalidate_target(){
            let raw=RawWatchDiagnostic{reason:9,event:2,..Default::default()};assert!(applicable("return_watch",&raw));
            assert!(!applicable("entry_watch",&raw));assert!(!applicable("return_watch",&RawWatchDiagnostic{reason:8,..raw}));assert!(!applicable("return_watch",&RawWatchDiagnostic{event:3,..raw}));
            struct Invalid;impl TargetValidity for Invalid{fn valid(&self)->bool{panic!("diagnostic must not revalidate a revoked target")}}
            let cancel=Cancellation::new(Instant::now()+Duration::from_secs(3));assert!(cancel.bind_target(Arc::new(Invalid)));
            let count=std::cell::Cell::new(0);
            let result=collect(&cancel,||decode_request(&serde_json::to_vec(&request()).unwrap()),|_,_|{count.set(count.get()+1);EventResult::new(Status::SameRuntimeIdSnapshot,None)});
            assert_eq!(count.get(),1);assert_eq!(result.status,Status::SameRuntimeIdSnapshot);
            cancel.cancel();let result=collect(&cancel,||panic!("cancelled: no event access"),|_,_|panic!("cancelled: no spawn"));assert_eq!(result.status,Status::Cancelled);
            let expired=Cancellation::new(Instant::now());let result=collect(&expired,||panic!("expired: no event access"),|_,_|panic!("expired: no spawn"));assert_eq!(result.status,Status::Deadline);
            let value=serde_json::to_value(result).unwrap();assert_eq!(value.as_object().unwrap().len(),11);assert!(!value.as_object().unwrap().contains_key("eligible"));
        }
        #[cfg(feature="test-fixtures")]
        #[test]fn auto_paste_event_identity_actual_pipe_is_strict_after_reap(){
            let json=serde_json::to_string(&response()).unwrap();let body=format!("process.stdout.write({});process.stderr.write('private untrusted data');",serde_json::to_string(&json).unwrap());
            let native=super::super::tests::pipe_fixture(&body);let mut process=EventProcess(native);
            assert!(process.reap(Instant::now()+Duration::from_secs(3)));let result=process.response().unwrap();assert_eq!(result.status,Status::SameRuntimeIdSnapshot);emit(&result);
            let mut bad=response();bad["pid"]=serde_json::json!(123);let json=serde_json::to_string(&bad).unwrap();
            let native=super::super::tests::pipe_fixture(&format!("process.stdout.write({});",serde_json::to_string(&json).unwrap()));let mut process=EventProcess(native);
            assert!(process.reap(Instant::now()+Duration::from_secs(3)));assert!(process.response().is_none());
        }
        #[cfg(feature="test-fixtures")]
        #[test]fn auto_paste_event_identity_pipe_overflow_times_out_and_reaps(){
            let native=super::super::tests::pipe_fixture("process.stdout.write('x'.repeat(1048576));setInterval(()=>{},1000);");
            let mut owner=ObserverSupervisor::<EventResult>::new();assert!(owner.observe(||Some(Box::new(EventProcess(native))),Instant::now()+Duration::from_secs(3)).is_none());
            assert_eq!(owner.last_outcome(),"timed_out");assert!(!owner.disabled());assert!(owner.cleanup(Instant::now()+Duration::from_secs(1)));
        }
        #[test]fn auto_paste_event_identity_unreaped_process_retains_ownership_and_blocks_restart(){
            struct Pending(Arc<AtomicBool>);impl ObservationProcess<EventResult> for Pending{
                fn wait(&mut self,_:Instant)->bool{false}fn terminate(&mut self){}
                fn reap(&mut self,_:Instant)->bool{self.0.load(Ordering::Acquire)}
                fn response(&mut self)->Option<EventResult>{panic!("late diagnostic must not be consumed")}
            }
            let reaped=Arc::new(AtomicBool::new(false));let mut owner=ObserverSupervisor::<EventResult>::new();
            assert!(owner.observe(||Some(Box::new(Pending(reaped.clone()))),Instant::now()+Duration::from_secs(1)).is_none());
            assert!(owner.disabled());assert_eq!(owner.last_outcome(),"unreaped");assert!(!owner.cleanup(Instant::now()+Duration::from_secs(1)));
            assert!(owner.observe(||panic!("unreaped diagnostic must block a new child"),Instant::now()+Duration::from_secs(1)).is_none());
            reaped.store(true,Ordering::Release);assert!(owner.cleanup(Instant::now()+Duration::from_secs(1)));assert!(owner.cleanup(Instant::now()+Duration::from_secs(1)));
        }
        #[cfg(feature="test-fixtures")]
        #[test]fn auto_paste_event_identity_first_focus_tuple_is_immutable(){
            assert_eq!(std::mem::size_of::<FocusEvent>(),16);assert_eq!(std::mem::align_of::<FocusEvent>(),8);
            assert!(unsafe{pf_watch_test_focus_event()},"the first refusing focus tuple must survive later notifications");
        }
    }
}
fn observation(raw:Raw)->Option<Observation> {
    if raw.count==0||raw.count>64{return None;}
    decode_raw(raw)
}
fn decode_raw(raw: Raw) -> Option<Observation> {
    if raw.count > 64 { return None; }
    Some(Observation{target:Target{window:raw.window as usize,focus:raw.focus as usize,pid:raw.pid,tid:raw.tid,created:raw.created,control:raw.control[..raw.count as usize].to_vec()},normal:raw.normal==1,same_desktop:raw.desktop==1,editable_edge:raw.editable==1,ime:match raw.ime{1=>Ime::Idle,2=>Ime::Composing,_=>Ime::Unknown},watch_valid:true})
}
#[cfg(all(test,feature="test-fixtures"))]
#[test]fn auto_paste_native_watch_does_not_acknowledge_new_work_after_drain(){assert!(unsafe{pf_watch_test_drain_gap()});}
#[cfg(all(test,feature="test-fixtures"))]
#[test]fn auto_paste_native_watch_request_path_is_serial_and_fails_closed(){assert!(unsafe{pf_watch_test_request_path()});}
pub fn desktop_observer_entry() -> Result<(), &'static str> {
    let mut raw = Raw::default();
    let observation = unsafe { pf_desktop_observe(&mut raw) }.then(|| decode_raw(raw)).flatten();
    serde_json::to_writer(std::io::stdout().lock(), &observation).map_err(|_| "desktop observer response")
}
pub fn observer_entry()->Result<(), &'static str> {
    use std::io::Write;
    let mut raw=Raw::default();let mut failure=RawRejection::default();
    let observed=if unsafe{pf_uia(&mut raw,&mut failure)}{observation(raw)}else{None};
    let(bytes,rejection)=observer_output(observed.as_ref(),&failure)?;
    std::io::stdout().write_all(&bytes).map_err(|_|"observer pipe")?;
    if !rejection.is_empty(){std::io::stderr().write_all(&rejection).map_err(|_|"observer rejection pipe")?;}
    Ok(())
}
fn observer_output(observed:Option<&Observation>,failure:&RawRejection)->Result<(Vec<u8>,Vec<u8>),&'static str>{
    let bytes=serde_json::to_vec(&observed).map_err(|_|"observer encoding")?;
    if bytes.len()>4096{return Err("observer response exceeded bound");}
    if observed.is_some(){return Ok((bytes,Vec::new()));}
    let end=failure.reason.iter().position(|byte|*byte==0).unwrap_or(64);
    let reason=std::str::from_utf8(&failure.reason[..end]).ok().filter(|value|!value.is_empty()&&end<64&&value.bytes().all(|byte|byte.is_ascii_lowercase()||byte==b'_'));
    let stage=match failure.phase{1=>Some("target"),2=>Some("uia"),3=>Some("final_attribution"),_=>None};
    let valid=reason.is_some()&&stage.is_some()&&failure.has_hresult<=1&&failure.has_value<=1;
    let report=serde_json::json!({"schema":1,"kind":"auto_paste_observer_rejection",
        "stage":if valid{stage.unwrap()}else{"observer"},"reason":if valid{reason.unwrap()}else{"rejection_unavailable"},
        "hresult":if valid&&failure.has_hresult==1{Some(failure.hresult)}else{None},
        "observed_value":if valid&&failure.has_value==1{Some(failure.value)}else{None}});
    let mut rejection=serde_json::to_vec(&report).map_err(|_|"observer rejection encoding")?;
    rejection.push(b'\n');
    if rejection.len()>512{return Err("observer rejection exceeded bound");}
    Ok((bytes,rejection))
}
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum NullableNumber {Number(i32),Null(())}
impl NullableNumber {fn value(&self)->Option<i32>{match self{Self::Number(value)=>Some(*value),Self::Null(())=>None}}}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ChildRejection {schema:u32,kind:String,stage:String,reason:String,hresult:NullableNumber,observed_value:NullableNumber}
const REJECTION_REASONS:&[&str]=&[
    "active_composition_query","aria_properties_query","aria_properties_type","automation_create","com_initialize","compare_elements",
    "control_type","control_type_query","conversion_target_query","desktop","element_changed","element_pid","element_pid_query",
    "enabled","enabled_query","focus_changed","focus_identity","focus_owner","focused_element","foreground_identity","has_focus","has_focus_query",
    "multiline","password","password_query","permission","process_creation","process_image_query","process_not_live","process_query",
    "readonly","readonly_query","rejection_unavailable","runtime_id_element","runtime_id_length","runtime_id_lower_bound","runtime_id_query",
    "runtime_id_shape","runtime_id_type","runtime_id_type_query","runtime_id_upper_bound","target_changed","target_identity_changed","textedit_pattern",
    "unsupported_edge_path","value_pattern",
];
fn diagnostic_line(report:&serde_json::Value)->Option<Vec<u8>>{
    let mut bytes=serde_json::to_vec(report).ok()?;if bytes.len()>=512{return None;}bytes.push(b'\n');Some(bytes)
}
fn write_diagnostic(bytes:&[u8]){use std::io::Write;let _=std::io::stderr().lock().write_all(bytes);}
fn observation_check_diagnostic(stage:&'static str,observed:bool){
    if let Some(bytes)=diagnostic_line(&serde_json::json!({"schema":1,"kind":"auto_paste_observation_check","stage":stage,"observed":observed})){write_diagnostic(&bytes);}
}
fn observer_attempt_diagnostic(outcome:&'static str){
    if let Some(bytes)=diagnostic_line(&serde_json::json!({"schema":1,"kind":"auto_paste_observer_attempt","outcome":outcome})){write_diagnostic(&bytes);}
}
fn normalized_rejection(bytes:&[u8])->Option<Vec<u8>>{
    if bytes.is_empty()||bytes.len()>512{return None;}
    let value:ChildRejection=serde_json::from_slice(bytes).ok()?;
    if value.schema!=1||value.kind!="auto_paste_observer_rejection"{return None;}
    let stage=*["target","uia","final_attribution","observer"].iter().find(|stage|**stage==value.stage)?;
    let reason=*REJECTION_REASONS.iter().find(|reason|**reason==value.reason)?;
    let observed_value=if reason=="element_pid"{None}else{value.observed_value.value()};
    diagnostic_line(&serde_json::json!({"schema":1,"kind":"auto_paste_observer_rejection","stage":stage,"reason":reason,"hresult":value.hresult.value(),"observed_value":observed_value}))
}
fn read_rejection(reader:impl std::io::Read)->Option<Vec<u8>>{
    use std::io::Read;let mut bytes=Vec::new();reader.take(513).read_to_end(&mut bytes).ok()?;normalized_rejection(&bytes)
}
static OBSERVER:Mutex<Option<ObserverSupervisor>>=Mutex::new(Some(ObserverSupervisor::new()));
static WATCH_FAILED:AtomicBool=AtomicBool::new(false);
static RETAINED_WATCHES:Mutex<Vec<usize>>=Mutex::new(Vec::new());
fn stop_watch(watch: usize, timeout: u32, timing: Option<&mut WinEventTiming>) -> bool {
    if watch == 0 {
        return true;
    }
    let closed = match timing {
        Some(out) => unsafe { pf_watch_stop_with_timing(watch as _, timeout, out) },
        None => unsafe { pf_watch_stop(watch as _, timeout) },
    };
    if !closed {
        RETAINED_WATCHES.lock().unwrap_or_else(|e| e.into_inner()).push(watch);
        WATCH_FAILED.store(true, Ordering::Release);
    }
    closed
}
pub fn cleanup(deadline:Instant)->crate::contracts::ContractResult<()> {
    let mut owner=OBSERVER.try_lock().map_err(|_|crate::contracts::ContractError::new(crate::contracts::ErrorCode::Timeout,"observer is still stopping"))?;
    let observer=owner.as_mut().ok_or_else(||crate::contracts::ContractError::new(crate::contracts::ErrorCode::Timeout,"observer is in flight"))?.cleanup(deadline);
    let mut retained=RETAINED_WATCHES.lock().unwrap_or_else(|e|e.into_inner());
    retained.retain(|watch|!unsafe{pf_watch_stop(*watch as _,deadline.saturating_duration_since(Instant::now()).as_millis().min(u32::MAX as u128) as u32)});
    let events=event_identity::cleanup(deadline);
    if !observer||!events||!retained.is_empty(){return Err(crate::contracts::ContractError::new(crate::contracts::ErrorCode::CleanupFailed,"auto paste resources were not reaped"));}Ok(())
}
struct NativeProcess {child:std::process::Child,_job:std::os::windows::io::OwnedHandle,valid:bool}
impl NativeProcess {
    fn spawn(desktop:bool)->Option<Box<dyn ObservationProcess>> {
        let mut command=std::process::Command::new(std::env::current_exe().ok()?);
        command.arg(if desktop {"--desktop-paste-observer-v1"} else {"--auto-paste-observer-v1"}).stdin(std::process::Stdio::null());
        Self::spawn_command(&mut command).map(|process|Box::new(process) as Box<dyn ObservationProcess>)
    }
    fn spawn_command(command:&mut std::process::Command)->Option<Self>{
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        let job=unsafe{CreateJobObjectW(std::ptr::null(),std::ptr::null())};if job.is_null(){return None;}
        let job=unsafe{std::os::windows::io::OwnedHandle::from_raw_handle(job)};
        let mut limits:JOBOBJECT_EXTENDED_LIMIT_INFORMATION=unsafe{std::mem::zeroed()};
        limits.BasicLimitInformation.LimitFlags=JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE|JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        limits.BasicLimitInformation.ActiveProcessLimit=1;
        if unsafe{SetInformationJobObject(job.as_raw_handle(),JobObjectExtendedLimitInformation,(&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),std::mem::size_of_val(&limits) as u32)}==0{return None;}
        let mut child=command.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped())
            .creation_flags(0x08000000).spawn().ok()?;
        let valid=unsafe{AssignProcessToJobObject(job.as_raw_handle(),child.as_raw_handle())}!=0;
        if !valid{let _=child.kill();}
        Some(Self{child,_job:job,valid})
    }
    fn read_response(&mut self)->(Option<Observation>,Option<Vec<u8>>){
        use std::io::Read;
        // Only a confirmed exited child can close both pipe writers; never read while waiting.
        if !self.valid||!self.child.wait().is_ok_and(|status|status.success()){return (None,None);}
        let observed=(||{let mut bytes=Vec::new();self.child.stdout.take()?.take(4097).read_to_end(&mut bytes).ok()?;
            if bytes.len()>4096{return None;}serde_json::from_slice::<Option<Observation>>(&bytes).ok().flatten()})();
        let rejection=self.child.stderr.take().and_then(read_rejection);
        (observed,rejection)
    }
}
impl ObservationProcess for NativeProcess {
    fn wait(&mut self,deadline:Instant)->bool {(unsafe{WaitForSingleObject(self.child.as_raw_handle(),deadline.saturating_duration_since(Instant::now()).as_millis().min(u32::MAX as u128) as u32)})==WAIT_OBJECT_0}
    fn terminate(&mut self){let _=self.child.kill();}
    fn reap(&mut self,deadline:Instant)->bool {if !self.wait(deadline){return false;}self.child.wait().is_ok()}
    fn response(&mut self)->Option<Observation> {
        let(observed,rejection)=self.read_response();if let Some(bytes)=rejection{write_diagnostic(&bytes);}observed
    }
}
fn sample(deadline:Instant)->Option<Observation>{sample_mode(deadline,false)}
fn sample_mode(deadline:Instant,desktop:bool)->Option<Observation>{
    // Take ownership before waiting: no state lock remains held across UIA.
    struct Active(Option<ObserverSupervisor>);
    impl Drop for Active{fn drop(&mut self){*OBSERVER.lock().unwrap_or_else(|e|e.into_inner())=self.0.take();}}
    let supervisor=OBSERVER.try_lock().ok().and_then(|mut slot|slot.take());
    let Some(supervisor)=supervisor else{observer_attempt_diagnostic("unavailable");return None;};
    let mut active=Active(Some(supervisor));let supervisor=active.0.as_mut()?;
    let result=supervisor.observe(||NativeProcess::spawn(desktop),deadline);observer_attempt_diagnostic(supervisor.last_outcome());result
}
fn checked_observation(target:&Target,bound:&Observation,mut cancel:impl FnMut()->bool,mut watch:impl FnMut()->bool,returning:impl FnOnce()->bool,sample:impl FnOnce()->Option<Observation>)->(Option<Observation>,&'static str){
    if !cancel(){return (None,"entry_cancel");}
    if !watch(){return (None,"entry_watch");}
    if *target!=bound.target{return (None,"entry_binding");}
    if !returning(){return (Some(bound.clone()),"cached");}
    let Some(observed)=sample()else{return (None,"sample");};
    if observed.target!=*target{return (None,"return_binding");}
    if !watch(){return (None,"return_watch");}
    if !cancel(){return (None,"return_cancel");}
    (Some(observed),"observed")
}
#[derive(Debug, PartialEq, Eq)]
enum RestoreAction { AlreadyFocused, ExplicitActivation }

fn activate_for_restore(
    cancel: &Cancellation,
    watch: impl FnOnce() -> bool,
    returning: impl FnOnce() -> bool,
    already_focused: Option<&dyn Fn() -> bool>,
    activate: impl FnOnce(),
) -> Option<RestoreAction> {
    if !cancel.valid() || !watch() || !returning() { return None; }
    // Watch validation can wait; do not activate on authority that expired during it.
    if !cancel.valid() { return None; }
    if let Some(probe) = already_focused {
        let matched = probe();
        if !cancel.valid() {
            return None;
        }
        if matched {
            return Some(RestoreAction::AlreadyFocused);
        }
    }
    activate();
    Some(RestoreAction::ExplicitActivation)
}
pub struct NativeSession {
    trigger:Option<u32>,watch:usize,pub bound:Observation,returning:AtomicBool,
    win_event_timing: Option<Arc<OnceLock<WinEventTiming>>>,
}
// The queued writer may hold locks: read only already-processed sticky state.
fn cached_watch_result(valid:bool,code:u32)->TargetValidityResult{
    use CachedWatchReason::*;
    let reason=match code{1=>WatchMissing,2=>WatchNotReady,3=>WatchInvalid,4=>WatchStopped,9=>PolicyInvalid,_=>DiagnosticUnavailable};
    TargetValidityResult{valid,watch_reason:if valid{None}else{Some(reason)}}
}
impl TargetValidity for NativeSession {
    fn valid(&self)->bool{unsafe{pf_watch_current(self.watch as _)}}
    fn desktop_ime_epoch(&self) -> Option<u32> {
        self.trigger.map(|_| unsafe { pf_desktop_ime_epoch(self.watch as _) })
    }
    fn cached_validity(&self)->TargetValidityResult{
        let mut reason=0;let valid=unsafe{pf_watch_current_reason(self.watch as _,&mut reason)};cached_watch_result(valid,reason)
    }
}
unsafe impl Send for NativeSession {}
unsafe impl Sync for NativeSession {}
impl NativeSession {
    pub(crate) fn desktop_origin(panel: usize, trigger: u32) -> Option<Self> {
        if WATCH_FAILED.load(Ordering::Acquire) { return None; }
        let mut raw = Raw::default();
        let watch = unsafe { pf_desktop_watch_origin(panel as u64, &mut raw) } as usize;
        if raw.window == 0 || raw.window as usize == panel || raw.count != 0 {
            stop_watch(watch, 100, None);
            return None;
        }
        let bound = decode_raw(raw)?;
        let session = Self { trigger: Some(trigger), watch, bound, returning: AtomicBool::new(false), win_event_timing: None };
        session.origin_valid().then_some(session)
    }
    pub(crate) fn origin_valid(&self) -> bool {
        let mut raw = Raw::default();
        self.valid() && unsafe { pf_desktop_origin(&mut raw) } && self.same_identity(&raw)
            && (raw.normal == 1) == self.bound.normal && (raw.desktop == 1) == self.bound.same_desktop
    }
    fn same_identity(&self, raw: &Raw) -> bool {
        let target = &self.bound.target;
        raw.window as usize == target.window && raw.focus as usize == target.focus && raw.pid == target.pid &&
            raw.tid == target.tid && raw.created == target.created
    }
    pub(crate) fn qualify_desktop(&mut self, deadline: Instant) -> bool {
        if self.bound.target.pid == std::process::id() || !self.bound.desktop_origin_candidate() || !self.origin_valid() { return false; }
        let Some(observed) = sample_mode(deadline,true) else { return false; };
        let mut identity = observed.target.clone();
        identity.control.clear();
        if !observed.desktop_eligible() || identity != self.bound.target || !self.origin_valid()
            || self.desktop_ime_epoch() != Some(1) { return false; }
        self.bound = observed;
        true
    }
    pub(crate) fn released(&self, cancel: &Cancellation) -> bool {
        released_trigger(cancel,self.trigger.unwrap_or(0x56))
    }
    pub fn capture(panel:usize)->Option<Arc<Self>> {
        Self::capture_with(panel,None,false,None)
    }
    pub(crate) fn capture_target(panel:usize,deadline:Instant)->Option<Arc<Self>>{Self::capture_with(panel,Some(deadline),true,None)}
    pub(crate) fn capture_evidence(panel: usize, timing: Arc<OnceLock<WinEventTiming>>) -> Option<Arc<Self>> {
        Self::capture_with(panel, None, false, Some(timing))
    }
    fn capture_with(panel:usize,deadline:Option<Instant>,target_only:bool,win_event_timing:Option<Arc<OnceLock<WinEventTiming>>>)->Option<Arc<Self>> {
        if OBSERVER.try_lock().ok()?.as_ref()?.disabled()||WATCH_FAILED.load(Ordering::Acquire){return None;}
        let mut raw=Raw::default();if !unsafe{pf_target(&mut raw)}||raw.normal!=1||raw.desktop!=1{return None;}
        let watch=unsafe{pf_watch_start(raw.window,raw.focus,panel as u64,raw.pid,win_event_timing.is_some())} as usize;
        if !unsafe{pf_watch_valid(watch as _)}{stop_watch(watch,1000,None);return None;}
        let observed=sample(deadline.unwrap_or_else(||Instant::now()+Duration::from_secs(2)));
        if let Some(bound)=observed.filter(|o|o.target.window==raw.window as usize&&o.target.focus==raw.focus as usize&&o.target.created==raw.created&&o.target.pid==raw.pid&&o.target.tid==raw.tid&&(if target_only{o.target_eligible()}else{o.eligible()})&&unsafe{pf_watch_valid(watch as _)}) {
            Some(Arc::new(Self{trigger:None,watch,bound,returning:AtomicBool::new(false),win_event_timing}))
        }else{stop_watch(watch,1000,None);None}
    }
    pub fn valid(&self)->bool {unsafe{pf_watch_valid(self.watch as _)}}
    pub fn binding_valid(&self)->bool{let mut raw=Raw::default();self.valid()&&unsafe{pf_target(&mut raw)}&&raw.window as usize==self.bound.target.window&&raw.focus as usize==self.bound.target.focus&&raw.pid==self.bound.target.pid&&raw.tid==self.bound.target.tid&&raw.created==self.bound.target.created&&raw.normal==1&&raw.desktop==1}
    pub fn returning(&self)->bool {self.returning.load(Ordering::Acquire)}
    pub fn begin_return(&self)->bool{if !unsafe{pf_watch_return(self.watch as _)}{return false;}self.returning.store(true,Ordering::Release);true}
    pub(crate) fn cached_watch_event_snapshot(&self)->Option<WatchEventSnapshot>{
        let mut raw=RawWatchDiagnostic::default();unsafe{pf_watch_diagnostic(self.watch as _,&mut raw);}
        watch_event_snapshot(&raw)
    }
    pub fn observe(&self,target:&Target,cancel:&Cancellation)->Option<Observation> {
        let mut failure=None;
        let(result,stage)=checked_observation(target,&self.bound,||cancel.valid(),||{let mut raw=RawWatchDiagnostic::default();let valid=unsafe{pf_watch_valid_ex(self.watch as _,&mut raw)};if !valid{failure=Some(raw);}valid},||self.returning(),||sample(cancel.deadline()));
        if result.is_none(){
            let raw=failure.unwrap_or_else(||{let mut raw=RawWatchDiagnostic::default();unsafe{pf_watch_diagnostic(self.watch as _,&mut raw);}raw});
            let(requested,elapsed)=cancel.diagnostic_state();if let Some(bytes)=watch_diagnostic_line(&raw,requested,elapsed){write_diagnostic(&bytes);}
            if event_identity::applicable(stage,&raw){event_identity::diagnose(self,cancel);}
        }
        observation_check_diagnostic(stage,result.is_some());result
    }
    pub(crate) fn observe_target(&self,target:&Target,cancel:&Cancellation)->Option<Observation>{
        checked_observation(target,&self.bound,||cancel.valid(),||self.valid(),||self.returning(),||sample_mode(cancel.deadline(),self.trigger.is_some())).0
    }
    pub fn restore(&self,target:&Target,cancel:&Cancellation)->bool {
        self.restore_with_timing(target, cancel, None)
    }
    pub(crate) fn restore_with_timing(
        &self,
        target: &Target,
        cancel: &Cancellation,
        mut timing: Option<&mut crate::focus_evidence::RestoreTiming>,
    ) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SetForegroundWindow,GetForegroundWindow,GetGUIThreadInfo,GUITHREADINFO};
        let focus_matches = || {
            let mut gui = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
            (unsafe { GetForegroundWindow() }) as usize == target.window
                && unsafe { GetGUIThreadInfo(target.tid, &mut gui) } != 0
                && gui.hwndFocus as usize == target.focus
        };
        // This comparison is available only on the private no-send return path.
        let probe = timing.is_some().then_some(&focus_matches as &dyn Fn() -> bool);
        let action = activate_for_restore(
            cancel,
            || self.valid(),
            || self.returning(),
            probe,
            || {
                if let Some(timing) = timing.as_deref_mut() {
                    timing.mark_activation();
                }
                unsafe { SetForegroundWindow(target.window as _); }
            },
        );
        match action {
            None => return false,
            Some(RestoreAction::AlreadyFocused) => {
                if let Some(timing) = timing {
                    timing.mark_confirmed();
                }
                return true;
            }
            Some(RestoreAction::ExplicitActivation) => {}
        }
        let deadline=cancel.deadline().min(Instant::now()+Duration::from_millis(300));
        while Instant::now()<deadline&&cancel.valid()&&self.valid() {
            if focus_matches() {
                if let Some(timing) = timing {
                    timing.mark_confirmed();
                }
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }false
    }
    pub fn ready_to_send(&self,target:&Target,cancel:&Cancellation)->bool {
        let mut raw=Raw::default();
        cancel.valid()&&self.valid()&&(if self.trigger.is_some(){unsafe{pf_desktop_target(&mut raw)}}else{unsafe{pf_target(&mut raw)}})&&raw.window as usize==target.window&&raw.focus as usize==target.focus&&raw.pid==target.pid&&raw.tid==target.tid&&raw.created==target.created&&raw.normal==1&&raw.desktop==1&&keys_released(self.trigger.unwrap_or(0x56))
    }
}
impl Drop for NativeSession {
    fn drop(&mut self) {
        if let Some(timing) = &self.win_event_timing {
            let mut snapshot = WinEventTiming::default();
            if stop_watch(self.watch, 100, Some(&mut snapshot)) {
                let _ = timing.set(snapshot);
            }
        } else {
            stop_watch(self.watch, 100, None);
        }
    }
}
fn keys_released(trigger:u32)->bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    relevant_keys_released(trigger, |key| unsafe { GetAsyncKeyState(key) } < 0)
}
pub(crate) fn relevant_keys_released(trigger:u32, held:impl Fn(i32)->bool)->bool {
    [0x10,0x11,0x12,0x5b,0x5c,0x56,trigger as i32,0x0d,0x20,0x01]
        .into_iter()
        .chain(0x31..=0x39)
        .chain(0x61..=0x69)
        .all(|key| !held(key))
}
pub fn released(cancel:&Cancellation)->bool {released_trigger(cancel,0x56)}
fn released_trigger(cancel:&Cancellation,trigger:u32)->bool {
    wait_release(cancel, Instant::now, || keys_released(trigger), || std::thread::sleep(Duration::from_millis(1)))
}
pub(crate) fn wait_release(cancel:&Cancellation, now:impl Fn()->Instant, released:impl Fn()->bool, pause:impl Fn())->bool {
    let deadline = cancel.deadline().min(now() + Duration::from_millis(500));
    while cancel.valid() && now() < deadline {
        if released() { return true; }
        pause();
    }
    false
}
pub fn send()->u32 {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    let key=|vk,flags|INPUT{r#type:INPUT_KEYBOARD,Anonymous:INPUT_0{ki:KEYBDINPUT{wVk:vk,wScan:0,dwFlags:flags,time:0,dwExtraInfo:0}}};
    let events=[key(VK_CONTROL,0),key(b'V' as u16,0),key(b'V' as u16,KEYEVENTF_KEYUP),key(VK_CONTROL,KEYEVENTF_KEYUP)];
    unsafe{SendInput(4,events.as_ptr(),std::mem::size_of::<INPUT>() as i32)}
}
#[cfg(test)]mod tests {
    use super::*;
    #[test]
    fn product_watch_foreground_change_is_sticky_across_capture_and_dispatch() {
        // A different foreground arrives before the queued capture is installed.
        let away = unsafe { pf_policy_step(0,1,3) };
        let back = unsafe { pf_policy_step(away,1,2) };
        assert_ne!(away & 4, 0);
        assert_eq!(back, away);
        assert_eq!(unsafe { pf_policy_step(back,1,1) }, away);
    }
    #[test]
    fn rebound_trigger_is_required_through_release_and_final_check() {
        let start = Instant::now();
        let elapsed = std::cell::Cell::new(0);
        let cancel = Cancellation::new(start + Duration::from_secs(3));
        let held = |key| key == i32::from(b'K');
        let trigger = u32::from(b'K');
        assert!(!wait_release(&cancel, || start + Duration::from_millis(elapsed.get()),
            || relevant_keys_released(trigger, held), || elapsed.set(elapsed.get()+1)));
        assert_eq!(elapsed.get(), 500);
        assert!(!relevant_keys_released(trigger, held));
        assert!(!relevant_keys_released(trigger, |key| key == i32::from(b'V')));
        assert!(relevant_keys_released(u32::from(b'V'), held));
        for digit in (0x31..=0x39).chain(0x61..=0x69) {
            assert!(!relevant_keys_released(trigger, |key| key == digit));
        }
    }
    #[cfg(feature="test-fixtures")]
    unsafe extern "C" {fn pf_test_ime_from_ranges(active:bool,conversion:bool)->u32;}
    #[cfg(feature = "test-fixtures")]
    #[test]
    fn panel_revision_observed_composition_cycle_revokes_initial_permission() {
        unsafe extern "C" { fn pf_test_desktop_ime_revocation(kind: u32) -> bool; }
        for event in [0x8027, 0x8028, 0x8029, 0x8030] {
            assert!(unsafe { pf_test_desktop_ime_revocation(event) });
        }
    }

    #[cfg(feature = "test-fixtures")]
    #[test]
    fn panel_revision_control_needs_positive_writable_evidence() {
        unsafe extern "C" { fn pf_test_desktop_writable(kind: i32, value: i32, text: i32) -> bool; }
        // 0 absent, 1 explicitly writable, 2 explicitly read-only, 3 query failed.
        for kind in [50004, 50030, 50025] {
            for value in 0..=3 {
                for text in 0..=3 {
                    let writable = (value == 1 || text == 1) && value < 2 && text < 2;
                    assert_eq!(unsafe { pf_test_desktop_writable(kind, value, text) }, writable);
                }
            }
        }
        assert!(!unsafe { pf_test_desktop_writable(50000, 1, 1) });
    }

    #[cfg(feature = "test-fixtures")]
    #[test]
    fn review_desktop_ime_requires_two_successful_empty_ranges_for_idle() {
        unsafe extern "C" { fn pf_test_desktop_ime(active_hr:i32, active:bool, conversion_hr:i32, conversion:bool) -> u32; }
        for (active_hr, conversion_hr) in [(0,0), (-1,0), (0,-1), (-1,-1), (1,0), (0,1)] {
            for (active, conversion) in [(false,false), (false,true), (true,false), (true,true)] {
                let ime = unsafe { pf_test_desktop_ime(active_hr, active, conversion_hr, conversion) };
                assert_eq!(ime, u32::from(active_hr == 0 && conversion_hr == 0 && !active && !conversion));
            }
        }
    }

    #[cfg(feature="test-fixtures")]
    #[test]
    fn review_desktop_control_type_requires_text_input_evidence() {
        use windows_sys::Win32::UI::Accessibility::*;
        unsafe extern "C" { fn pf_test_desktop_text_input(kind:i32, native:bool, text:bool, value:bool, edit:bool) -> bool; }
        let allows = |kind, native, text, value, edit| unsafe { pf_test_desktop_text_input(kind, native, text, value, edit) };
        for kind in [
            UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId, UIA_RadioButtonControlTypeId,
            UIA_MenuItemControlTypeId, UIA_HyperlinkControlTypeId, UIA_TreeItemControlTypeId,
            UIA_ListItemControlTypeId, UIA_TabItemControlTypeId, UIA_DataItemControlTypeId,
            UIA_HeaderItemControlTypeId, UIA_ImageControlTypeId, UIA_ScrollBarControlTypeId,
            UIA_SliderControlTypeId, UIA_ToolBarControlTypeId, UIA_MenuBarControlTypeId,
            UIA_TitleBarControlTypeId, UIA_StatusBarControlTypeId, UIA_SplitButtonControlTypeId,
            UIA_ThumbControlTypeId, UIA_TreeControlTypeId, UIA_ListControlTypeId,
            UIA_TabControlTypeId, UIA_DataGridControlTypeId, UIA_TableControlTypeId,
            UIA_MenuControlTypeId,
        ] {
            assert!(!allows(kind, true, true, true, true));
        }
        for kind in [UIA_EditControlTypeId, UIA_DocumentControlTypeId, UIA_ComboBoxControlTypeId] {
            assert!(allows(kind, false, false, false, false));
        }
        assert!(!allows(UIA_TextControlTypeId, true, true, false, false));
        assert!(allows(UIA_TextControlTypeId, false, false, true, false));
        assert!(allows(UIA_TextControlTypeId, false, false, false, true));
        assert!(!allows(UIA_CustomControlTypeId, false, false, false, false));
        assert!(allows(UIA_CustomControlTypeId, false, true, false, false));
        assert!(allows(UIA_CustomControlTypeId, true, false, false, false));
    }

    #[cfg(feature="test-fixtures")]
    fn range_observation(active:bool,conversion:bool)->Observation {
        let raw=Raw{window:1,focus:2,created:3,pid:4,tid:5,normal:1,desktop:1,editable:1,
            ime:unsafe{pf_test_ime_from_ranges(active,conversion)},count:1,control:[1;64]};
        observation(raw).unwrap()
    }
    #[cfg(feature="test-fixtures")]
    #[test]fn auto_paste_ranges_after_commit_are_unknown_not_composing(){
        let observed=range_observation(true,true);
        assert_eq!(observed.ime,Ime::Unknown);
        assert!(!observed.eligible());
    }
    #[cfg(feature="test-fixtures")]
    #[test]fn auto_paste_ranges_do_not_expand_existing_admission(){
        for active in [false,true]{for conversion in [false,true]{
            let observed=range_observation(active,conversion);
            assert_eq!(observed.eligible(),!active&&!conversion);
            if !active&&!conversion{assert_eq!(observed.ime,Ime::Idle);}
            else if active!=conversion{assert_eq!(observed.ime,Ime::Unknown);}
        }}
    }
    struct RestoreClock{base:Instant,ms:std::sync::atomic::AtomicUsize}
    impl Clock for RestoreClock{fn now(&self)->Instant{self.base+Duration::from_millis(self.ms.load(Ordering::SeqCst) as u64)}}
    fn restore_token()->(Cancellation,Arc<RestoreClock>){
        let clock=Arc::new(RestoreClock{base:Instant::now(),ms:std::sync::atomic::AtomicUsize::new(0)});
        (Cancellation::with_test_clock(clock.base+Duration::from_secs(3),clock.clone()),clock)
    }
    #[test]fn auto_paste_restore_rechecks_cancellation_after_watch(){
        let(cancel,_)=restore_token();let activations=std::cell::Cell::new(0);
        let result=activate_for_restore(&cancel,||{cancel.cancel();true},||true,None,||activations.set(activations.get()+1));
        assert_eq!(activations.get(),0,"cancelled during watch wait must not request activation");assert!(result.is_none());
    }
    #[test]fn auto_paste_restore_rechecks_deadline_after_watch(){
        for elapsed in [3000,3001]{
            let(cancel,clock)=restore_token();let activations=std::cell::Cell::new(0);
            let result=activate_for_restore(&cancel,||{clock.ms.store(elapsed,Ordering::SeqCst);true},||true,None,||activations.set(activations.get()+1));
            assert_eq!(activations.get(),0,"expired during watch wait must not request activation");assert!(result.is_none());
        }
    }
    #[test]fn auto_paste_restore_rechecks_cached_target_after_watch(){
        struct Validity(AtomicBool);impl TargetValidity for Validity{fn valid(&self)->bool{self.0.load(Ordering::Acquire)}}
        let(cancel,_)=restore_token();let target=Arc::new(Validity(AtomicBool::new(true)));assert!(cancel.bind_target(target.clone()));
        let activations=std::cell::Cell::new(0);
        let result=activate_for_restore(&cancel,||{target.0.store(false,Ordering::Release);true},||true,None,||activations.set(activations.get()+1));
        assert_eq!(activations.get(),0,"target invalidated during watch wait must not request activation");assert!(result.is_none());
    }
    #[test]fn auto_paste_restore_preserves_admission_order_and_single_activation(){
        for stop in ["cancel","watch","returning","none"]{
            let(cancel,_)=restore_token();if stop=="cancel"{cancel.cancel();}
            let calls=std::cell::RefCell::new(Vec::new());
            let result=activate_for_restore(&cancel,||{calls.borrow_mut().push("watch");stop!="watch"},||{calls.borrow_mut().push("returning");stop!="returning"},None,||calls.borrow_mut().push("activate"));
            let expected=match stop{"cancel"=>vec![],"watch"=>vec!["watch"],"returning"=>vec!["watch","returning"],_=>vec!["watch","returning","activate"]};
            assert_eq!(*calls.borrow(),expected);assert_eq!(result.is_some(),stop=="none");
        }
    }
    #[test]
    fn auto_paste_restore_probe_skips_only_when_already_focused() {
        for matched in [true, false] {
            let (cancel, _) = restore_token();
            let calls = std::cell::RefCell::new(Vec::new());
            let action = activate_for_restore(
                &cancel,
                || { calls.borrow_mut().push("watch"); true },
                || { calls.borrow_mut().push("returning"); true },
                Some(&|| { calls.borrow_mut().push("probe"); matched }),
                || calls.borrow_mut().push("activate"),
            );
            if matched {
                assert_eq!(action, Some(RestoreAction::AlreadyFocused));
                assert_eq!(*calls.borrow(), ["watch", "returning", "probe"]);
            } else {
                assert_eq!(action, Some(RestoreAction::ExplicitActivation));
                assert_eq!(*calls.borrow(), ["watch", "returning", "probe", "activate"]);
            }
        }
    }

    #[test]
    fn auto_paste_restore_probe_rechecks_revocation_before_either_action() {
        struct Validity(AtomicBool);
        impl TargetValidity for Validity {
            fn valid(&self) -> bool { self.0.load(Ordering::Acquire) }
        }
        for matched in [true, false] {
            let (cancel, _) = restore_token();
            let target = Arc::new(Validity(AtomicBool::new(true)));
            assert!(cancel.bind_target(target.clone()));
            let activated = std::cell::Cell::new(false);
            let action = activate_for_restore(
                &cancel, || true, || true,
                Some(&|| {
                    target.0.store(false, Ordering::Release);
                    matched
                }),
                || activated.set(true),
            );
            assert!(action.is_none());
            assert!(!activated.get());
        }
    }
    #[test]fn cached_watch_reason_native_mapping_is_finite_and_never_changes_boolean(){
        use CachedWatchReason::*;
        for (code,reason) in [(1,WatchMissing),(2,WatchNotReady),(3,WatchInvalid),(4,WatchStopped),(9,PolicyInvalid),(0,DiagnosticUnavailable),(5,DiagnosticUnavailable),(6,DiagnosticUnavailable),(7,DiagnosticUnavailable),(8,DiagnosticUnavailable),(10,DiagnosticUnavailable),(11,DiagnosticUnavailable),(u32::MAX,DiagnosticUnavailable)]{
            for valid in [false,true]{assert_eq!(cached_watch_result(valid,code),TargetValidityResult{valid,watch_reason:if valid{None}else{Some(reason)}});}
        }
    }
    #[cfg(feature="test-fixtures")]
    #[test]fn cached_watch_reason_native_stack_fixture_pins_all_predicates_and_precedence(){
        // Every combination exercises the actual C++ cached evaluator and both C exports.
        for flags in 0..16{for policy in 0..16{
            let expected=if flags&8!=0{1}else if flags&1==0{2}else if flags&2!=0{3}else if flags&4!=0{4}else if policy&4!=0{9}else{0};
            let mut reason=u32::MAX;let mut ordinary=false;let valid=unsafe{pf_watch_test_cached_current(flags,policy,&mut reason,&mut ordinary)};
            assert_eq!(reason,expected,"cached native precedence flags={flags} policy={policy}");assert_eq!(valid,expected==0);assert_eq!(ordinary,valid,"old bool ABI diverged");
            assert_eq!(cached_watch_result(valid,reason).valid,valid);
        }}
        let mut reason=0;assert!(!unsafe{pf_watch_current_reason(std::ptr::null_mut(),&mut reason)});assert_eq!(reason,1);assert!(!unsafe{pf_watch_current_reason(std::ptr::null_mut(),std::ptr::null_mut())});
    }
    #[test]fn cached_policy_snapshot_decodes_only_complete_finite_first_invalidation(){
        for event in 1..=3{for relation in 1..=5{for object in 1..=4{for child in 1..=2{for previous in [0,1,2,3,8,9,10,11]{
            let raw=RawWatchDiagnostic{reason:10,policy:previous|4,event,relation,object,child,previous,next:previous|4,..Default::default()};
            let value=watch_event_snapshot(&raw).unwrap();let json=serde_json::to_value(value).unwrap();
            assert_eq!(json.as_object().unwrap().len(),6);assert_eq!(json["previous_policy"],previous);assert_eq!(json["next_policy"],previous|4);
            assert_eq!(value.event,["foreground","focus","destroy"][(event-1) as usize]);assert_eq!(value.relation,["panel","target","other","target_other_control","target_process_other_window"][(relation-1) as usize]);
            assert_eq!(value.object,["window","client","caret","other"][(object-1) as usize]);assert_eq!(value.child,["self","nonself"][(child-1) as usize]);
            for broken in [RawWatchDiagnostic{reason:9,..raw},RawWatchDiagnostic{policy:16,..raw},RawWatchDiagnostic{previous:16,..raw},RawWatchDiagnostic{previous:4,..raw},RawWatchDiagnostic{next:previous,..raw},RawWatchDiagnostic{policy:previous,..raw},RawWatchDiagnostic{event:0,..raw},RawWatchDiagnostic{event:4,..raw},RawWatchDiagnostic{relation:0,..raw},RawWatchDiagnostic{relation:6,..raw},RawWatchDiagnostic{object:0,..raw},RawWatchDiagnostic{object:5,..raw},RawWatchDiagnostic{child:0,..raw},RawWatchDiagnostic{child:3,..raw}]{assert!(watch_event_snapshot(&broken).is_none());}
        }}}}}
        assert!(watch_event_snapshot(&RawWatchDiagnostic::default()).is_none());
    }
    #[cfg(feature="test-fixtures")]
    #[test]fn cached_policy_snapshot_decodes_actual_native_first_event_without_a_watch(){
        let mut raw=RawWatchDiagnostic::default();assert!(unsafe{pf_watch_test_cached_snapshot(&mut raw)});
        assert_eq!(raw.reason,10);
        assert_eq!(watch_event_snapshot(&raw),Some(WatchEventSnapshot{event:"focus",relation:"target",object:"client",child:"nonself",previous_policy:10,next_policy:14}));
        unsafe{pf_watch_diagnostic(std::ptr::null_mut(),&mut raw);}
        assert!(watch_event_snapshot(&raw).is_none());
    }
    #[test]fn auto_paste_watch_diagnostic_preserves_finite_failure_classification(){
        let raw=RawWatchDiagnostic{reason:9,flags:1,policy:14,event:2,relation:2,object:2,child:2,previous:10,next:14,..Default::default()};
        let line=watch_diagnostic_line(&raw,false,false).expect("watch refusal must retain its finite classification");assert!(line.len()<=512);
        let value:serde_json::Value=serde_json::from_slice(&line).unwrap();assert_eq!(value["reason"],"policy_invalid");assert_eq!(value["event"],"focus");assert_eq!(value["previous_policy"],10);assert_eq!(value["next_policy"],14);
    }
    #[test]fn auto_paste_watch_diagnostic_bounds_and_unknown_abi_values_never_escape(){
        let raw=RawWatchDiagnostic{reason:5,flags:7,policy:15,invalid_source:6,event:3,relation:5,object:4,child:2,previous:15,next:15};
        assert!(watch_diagnostic_line(&raw,true,true).unwrap().len()<=512);
        for broken in [RawWatchDiagnostic{reason:u32::MAX,..raw},RawWatchDiagnostic{flags:8,..raw},RawWatchDiagnostic{relation:6,..raw},RawWatchDiagnostic{policy:16,..raw},RawWatchDiagnostic{event:4,..raw},RawWatchDiagnostic{object:5,..raw},RawWatchDiagnostic{child:3,..raw},RawWatchDiagnostic{invalid_source:7,..raw},RawWatchDiagnostic{previous:16,..raw},RawWatchDiagnostic{next:16,..raw}]{
            let line=watch_diagnostic_line(&broken,false,true).unwrap();let value:serde_json::Value=serde_json::from_slice(&line).unwrap();assert_eq!(value,serde_json::json!({"schema":1,"kind":"auto_paste_watch_check","reason":"diagnostic_unavailable"}));
        }
    }
    #[cfg(feature="test-fixtures")]
    #[test]fn auto_paste_watch_diagnostic_abi_and_private_queue_match(){
        assert_eq!(std::mem::size_of::<RawWatchDiagnostic>(),40);assert_eq!(std::mem::align_of::<RawWatchDiagnostic>(),4);
        let mut raw=RawWatchDiagnostic::default();assert!(unsafe{pf_watch_test_diagnostics(&mut raw)});
        let line=watch_diagnostic_line(&raw,false,false).unwrap();let value:serde_json::Value=serde_json::from_slice(&line).unwrap();
        assert_eq!(value["reason"],"policy_invalid");assert_eq!(value["relation"],"target");assert_eq!(value["previous_policy"],10);assert_eq!(value["next_policy"],14);write_diagnostic(&line);
    }
    #[test]fn auto_paste_parent_rejection_preserves_existing_known_metadata(){
        let mut failure=RawRejection{phase:2,hresult:-1,has_hresult:1,..RawRejection::default()};let reason=b"textedit_pattern";failure.reason[..reason.len()].copy_from_slice(reason);
        let(stdout,stderr)=observer_output(None,&failure).unwrap();assert_eq!(stdout,b"null");
        let forwarded=normalized_rejection(&stderr).expect("existing rejection must not be discarded");
        assert!(forwarded.len()<=512);let value:serde_json::Value=serde_json::from_slice(&forwarded).unwrap();
        assert_eq!(value["stage"],"uia");assert_eq!(value["reason"],"textedit_pattern");assert_eq!(value["hresult"],-1);
    }
    fn test_observation()->Observation{let mut raw=Raw::default();raw.window=1;raw.focus=2;raw.created=3;raw.pid=4;raw.tid=5;raw.normal=1;raw.desktop=1;raw.editable=1;raw.ime=1;raw.count=1;observation(raw).unwrap()}
    fn rejection_value()->serde_json::Value{serde_json::json!({"schema":1,"kind":"auto_paste_observer_rejection","stage":"uia","reason":"textedit_pattern","hresult":-1,"observed_value":null})}
    #[test]fn auto_paste_parent_rejection_omits_identifier_values_without_losing_reason(){
        for number in [123456,-1]{let mut value=rejection_value();value["reason"]=serde_json::json!("element_pid");value["observed_value"]=serde_json::json!(number);
            let line=normalized_rejection(&serde_json::to_vec(&value).unwrap()).unwrap();let result:serde_json::Value=serde_json::from_slice(&line).unwrap();
            assert_eq!(result["reason"],"element_pid");assert!(result["observed_value"].is_null());assert_eq!(result["hresult"],-1);
        }
        let mut value=rejection_value();value["reason"]=serde_json::json!("control_type");value["observed_value"]=serde_json::json!(50004);
        let line=normalized_rejection(&serde_json::to_vec(&value).unwrap()).unwrap();let result:serde_json::Value=serde_json::from_slice(&line).unwrap();assert_eq!(result["observed_value"],50004);
        value["reason"]=serde_json::json!("element_pid");value["observed_value"]=serde_json::json!("secret identifier");assert!(normalized_rejection(&serde_json::to_vec(&value).unwrap()).is_none());
    }
    #[test]fn auto_paste_parent_rejection_refuses_untrusted_fields_and_bounds_reads(){
        for (key,value) in [("schema",serde_json::json!(true)),("kind",serde_json::json!("other")),("stage",serde_json::json!("secret_text")),("reason",serde_json::json!("secret_text")),("hresult",serde_json::json!(1.5)),("observed_value",serde_json::json!(2147483648i64)),("title",serde_json::json!("secret text"))]{
            let mut record=rejection_value();record[key]=value;assert!(normalized_rejection(&serde_json::to_vec(&record).unwrap()).is_none());
        }
        for key in ["schema","kind","stage","reason","hresult","observed_value"]{let mut record=rejection_value();record.as_object_mut().unwrap().remove(key);assert!(normalized_rejection(&serde_json::to_vec(&record).unwrap()).is_none(),"missing {key}");}
        let raw=serde_json::to_string(&rejection_value()).unwrap();let duplicate=format!("{{\"schema\":1,{}",&raw[1..]);assert!(normalized_rejection(duplicate.as_bytes()).is_none());
        assert!(normalized_rejection(&[0xff]).is_none());assert!(normalized_rejection(&vec![b' ';513]).is_none());
        struct Infinite(usize);impl std::io::Read for Infinite{fn read(&mut self,out:&mut[u8])->std::io::Result<usize>{out.fill(b'x');self.0+=out.len();Ok(out.len())}}
        let mut reader=Infinite(0);assert!(read_rejection(&mut reader).is_none());assert_eq!(reader.0,513);
        struct Fault;impl std::io::Read for Fault{fn read(&mut self,_:&mut[u8])->std::io::Result<usize>{Err(std::io::Error::other("synthetic read fault"))}}
        assert!(read_rejection(Fault).is_none());
    }
    #[test]fn auto_paste_observation_checks_keep_short_circuit_order_and_ime_facts(){
        use std::cell::{Cell,RefCell};
        for stop in ["entry_cancel","entry_watch","entry_binding","cached","sample","return_binding","return_watch","return_cancel","observed"]{
            let bound=test_observation();let mut target=bound.target.clone();if stop=="entry_binding"{target.focus=9;}
            let calls=RefCell::new(Vec::new());let cancels=Cell::new(0);let watches=Cell::new(0);
            let(result,stage)=checked_observation(&target,&bound,
                ||{calls.borrow_mut().push("cancel");cancels.set(cancels.get()+1);stop!="entry_cancel"&&!(stop=="return_cancel"&&cancels.get()==2)},
                ||{calls.borrow_mut().push("watch");watches.set(watches.get()+1);stop!="entry_watch"&&!(stop=="return_watch"&&watches.get()==2)},
                ||{calls.borrow_mut().push("returning");stop!="cached"},
                ||{calls.borrow_mut().push("sample");if stop=="sample"{None}else{let mut value=bound.clone();if stop=="return_binding"{value.target.focus=9;}Some(value)}});
            assert_eq!(stage,stop);assert_eq!(result.is_some(),stop=="cached"||stop=="observed");
            if stop=="observed"{assert_eq!(*calls.borrow(),["cancel","watch","returning","sample","watch","cancel"]);}
            if stop=="return_binding"{assert_eq!(*calls.borrow(),["cancel","watch","returning","sample"]);}
            if ["entry_cancel","entry_watch","entry_binding","cached"].contains(&stop){assert!(!calls.borrow().contains(&"sample"));}
            observation_check_diagnostic(stage,result.is_some());
        }
        for ime in [Ime::Idle,Ime::Unknown,Ime::Composing]{let bound=test_observation();let mut value=bound.clone();value.ime=ime;
            let(result,stage)=checked_observation(&bound.target,&bound,||true,||true,||true,||Some(value));let value=result.unwrap();assert_eq!(stage,"observed");assert_eq!(value.ime,ime);assert_eq!(value.eligible(),ime==Ime::Idle);}
    }
    #[cfg(feature="test-fixtures")]
    pub(super) fn pipe_fixture(body:&str)->NativeProcess{
        use std::io::Write;
        let node=std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_NODE").expect("explicit test Node path required"));assert!(node.is_absolute()&&node.is_file());
        let mut command=std::process::Command::new(node);command.args(["-e",&format!("process.stdin.once('data',()=>{{{body}}});process.stdin.resume();")]).stdin(std::process::Stdio::piped());
        let mut process=NativeProcess::spawn_command(&mut command).expect("synthetic child startup");
        if !process.valid{let _=process.reap(Instant::now()+Duration::from_secs(3));panic!("synthetic child job assignment");}
        process.child.stdin.take().unwrap().write_all(b"go").unwrap();process
    }
    #[cfg(feature="test-fixtures")]
    #[test]fn auto_paste_parent_rejection_actual_pipe_survives_reap_and_cannot_grant(){
        let rejection=serde_json::to_string(&rejection_value()).unwrap();let body=format!("process.stdout.write('null');process.stderr.write({});",serde_json::to_string(&rejection).unwrap());
        let mut process=pipe_fixture(&body);assert!(process.reap(Instant::now()+Duration::from_secs(3)));let(observed,diagnostic)=process.read_response();assert!(observed.is_none());assert!(diagnostic.is_some(),"real child stderr must be retained");
        let mut process=pipe_fixture(&body);assert!(process.reap(Instant::now()+Duration::from_secs(3)));assert!(process.response().is_none());
        let expected=test_observation();let stdout=serde_json::to_string(&Some(&expected)).unwrap();
        let mut process=pipe_fixture(&format!("process.stdout.write({});process.stderr.write('secret text');",serde_json::to_string(&stdout).unwrap()));
        assert!(process.reap(Instant::now()+Duration::from_secs(3)));let(observed,diagnostic)=process.read_response();assert_eq!(observed.unwrap().target,expected.target);assert!(diagnostic.is_none(),"unknown stderr must never be echoed");
    }
    #[cfg(feature="test-fixtures")]
    #[test]fn auto_paste_observer_full_stderr_pipe_times_out_and_reaps(){
        let process=pipe_fixture("process.stderr.write('x'.repeat(1048576));setInterval(()=>{},1000);");let mut supervisor=ObserverSupervisor::new();
        assert!(supervisor.observe(||Some(Box::new(process)),Instant::now()+Duration::from_secs(3)).is_none());
        assert_eq!(supervisor.last_outcome(),"timed_out");assert!(!supervisor.disabled());assert!(supervisor.cleanup(Instant::now()+Duration::from_secs(1)));
        observer_attempt_diagnostic(supervisor.last_outcome());
    }
    // Only pure arithmetic in the production C++ policy; no Win32 adapter is invoked.
    #[test]fn auto_paste_native_policy_a_b_a_and_control_changes_are_sticky(){unsafe{
        let panel=pf_policy_step(0,1,1);assert_eq!(panel,1);
        let switched=pf_policy_step(panel,1,3);assert_ne!(switched&4,0);
        assert_ne!(pf_policy_step(switched,1,2)&4,0);
        assert_ne!(pf_policy_step(panel,2,2)&4,0);
        assert_ne!(pf_policy_step(panel,3,2)&4,0);
    }}
    #[test]fn auto_paste_native_policy_allows_only_one_expected_return_focus(){unsafe{
        assert_eq!(pf_policy_step(2,1,2),2);let focused=pf_policy_step(2,2,2);assert_eq!(focused,10);
        assert_ne!(pf_policy_step(focused,2,2)&4,0);assert_ne!(pf_policy_step(2,1,1)&4,0);
    }}
    #[test]fn auto_paste_metadata_abi_matches_sdk_shim(){assert_eq!(std::mem::size_of::<Raw>(),312);assert_eq!(std::mem::align_of::<Raw>(),8);}
    #[test]fn observer_rejection_abi_matches_sdk_shim(){assert_eq!(std::mem::size_of::<RawRejection>(),84);assert_eq!(std::mem::align_of::<RawRejection>(),4);}
    #[test]fn observer_rejection_keeps_null_stdout_and_reports_first_failure(){
        let mut failure=RawRejection{phase:2,value:50033,has_value:1,..Default::default()};
        let reason=b"control_type";failure.reason[..reason.len()].copy_from_slice(reason);
        let(stdout,stderr)=observer_output(None,&failure).unwrap();
        assert_eq!(stdout,b"null");assert!(!stderr.is_empty(),"a refused observation must retain its first rejection reason");
        let report:serde_json::Value=serde_json::from_slice(&stderr).unwrap();
        assert_eq!(report["schema"],1);assert_eq!(report["stage"],"uia");assert_eq!(report["reason"],"control_type");
        assert_eq!(report["observed_value"],50033);assert!(report["hresult"].is_null());
    }
    #[test]fn observer_rejection_preserves_success_bytes_and_has_no_diagnostic_output(){
        let observed=observation(Raw{window:1,focus:2,pid:3,tid:4,created:5,normal:1,desktop:1,editable:1,ime:1,count:1,control:[1;64]}).unwrap();
        let(stdout,stderr)=observer_output(Some(&observed),&RawRejection::default()).unwrap();
        assert_eq!(stdout,serde_json::to_vec(&Some(&observed)).unwrap());assert!(stderr.is_empty());
    }
    #[test]fn observer_rejection_invalid_metadata_stays_null_and_never_leaks_strings(){
        for (phase,reason,hr_flag,value_flag) in [(0,"control_type",0,0),(2,"",0,0),(2,"secret text",1,1),(2,"control_type",2,0),(2,"control_type",0,2)]{
            let mut failure=RawRejection{phase,has_hresult:hr_flag,has_value:value_flag,..Default::default()};failure.reason[..reason.len()].copy_from_slice(reason.as_bytes());
            let(stdout,stderr)=observer_output(None,&failure).unwrap();assert_eq!(stdout,b"null");assert!(stderr.len()<=512);
            let report:serde_json::Value=serde_json::from_slice(&stderr).unwrap();assert_eq!(report["reason"],"rejection_unavailable");assert!(report["observed_value"].is_null());assert!(report["hresult"].is_null());
            assert!(!String::from_utf8(stderr).unwrap().contains("secret text"));
        }
    }
    #[test]fn observer_rejection_hresult_and_short_circuit_values_are_distinct(){
        let mut failure=RawRejection{phase:2,hresult:0x80004002u32 as i32,has_hresult:1,..Default::default()};let reason=b"textedit_pattern";failure.reason[..reason.len()].copy_from_slice(reason);
        let(stdout,stderr)=observer_output(None,&failure).unwrap();let report:serde_json::Value=serde_json::from_slice(&stderr).unwrap();
        assert_eq!(stdout,b"null");assert_eq!(report["reason"],"textedit_pattern");assert_eq!(report["hresult"],-2147467262i32);assert!(report["observed_value"].is_null());assert!(report.get("ime").is_none());
    }
}
