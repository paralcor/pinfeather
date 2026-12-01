//! Private observe-only assembly. This module has no storage, writer, or input ports.
pub(crate) mod grant;
mod diagnostic;
use crate::{auto_paste::{Cancellation,Observation,Target},config::SessionCheckArgs,manual_panel::{PanelHost,PanelSnapshot}};
use std::{sync::{Arc,Mutex,mpsc::{self,SyncSender,Receiver},atomic::{AtomicBool,Ordering}},thread::JoinHandle,time::{Duration,Instant}};
use tauri::{Manager,Emitter};

const MARKER:&str="Object.defineProperty(window,'__PINFEATHER_SESSION_CHECK_V1__',{value:true,writable:false,configurable:false});";
const FOCUS_MARKER:&str="Object.defineProperty(window,'__PINFEATHER_FOCUS_EVIDENCE_V1__',{value:true,writable:false,configurable:false});";
#[derive(Clone,serde::Serialize)]
struct FocusView{schema:u8,kind:&'static str,capability:&'static str,native_return:View,focus_evidence:crate::focus_evidence::Evidence,cleanup:crate::focus_evidence::Cleanup}
#[derive(serde::Serialize)]
struct TerminalResult{phase:&'static str,outcome:Option<&'static str>,resources_closed:bool,focus_evidence:crate::focus_evidence::Evidence,cleanup:crate::focus_evidence::Cleanup}
const PHASES:&[&str]=&["waiting_ready","arming","armed","capturing","panel_waiting","panel_ready","returning","closing","closed","retained_blocked"];
#[derive(Clone,serde::Serialize)]
pub struct View {
    schema:u32,kind:&'static str,generation:String,revision:String,phase:&'static str,outcome:Option<&'static str>,panel:PanelSnapshot,
    observation:Option<Observed>,resources_closed:bool,authorizes_paste:bool,
}
#[derive(Clone,serde::Serialize)]
struct Observed {normal:bool,same_desktop:bool,editable_edge:bool,ime:crate::auto_paste::Ime,watch_valid:bool}
struct State {revision:u64,phase:&'static str,outcome:Option<&'static str>,session:Option<String>,observation:Option<Observed>}
impl State {
    fn new()->Self{Self{revision:1,phase:"waiting_ready",outcome:None,session:None,observation:None}}
    fn phase(&mut self,phase:&'static str){
        debug_assert!(PHASES.contains(&phase));
        if matches!(self.phase,"closed"|"retained_blocked")||self.phase=="closing"&&!matches!(phase,"closed"|"retained_blocked"){return;}
        if PHASES.iter().position(|p|*p==phase)<PHASES.iter().position(|p|*p==self.phase){return;}
        self.phase=phase;self.revision+=1;
    }
    fn finish(&mut self,outcome:&'static str){if self.outcome.is_none(){self.outcome=Some(outcome);}self.phase("closing");}
    fn reserve(&mut self,action:&str,session:Option<&str>)->Result<(),&'static str>{
        match action {
            "arm" if self.phase=="waiting_ready"=>self.phase("arming"),
            "capture" if self.phase=="armed"=>self.phase("capturing"),
            "return" if self.phase=="panel_ready"&&session==self.session.as_deref()=>self.phase("returning"),
            _=>return Err("stale_or_consumed_session"),
        }Ok(())
    }
    fn reserve_with_activation(&mut self,action:&str,session:Option<&str>,activate:impl FnOnce()->Result<(),&'static str>)->Result<(),&'static str>{
        self.reserve(action,session)?;
        if action=="arm"{if let Err(reason)=activate(){self.finish("timeout");return Err(reason);}}
        Ok(())
    }
}
enum Command {Arm,Capture,Return{deadline:Instant},Cancel}
// Keep the Job/pipe owner reachable even if the assembly worker unwinds.
struct EvidenceLease<'a>{controller:&'a Controller,value:Option<crate::focus_evidence::Owner>}
impl std::ops::Deref for EvidenceLease<'_>{type Target=Option<crate::focus_evidence::Owner>;fn deref(&self)->&Self::Target{&self.value}}
impl std::ops::DerefMut for EvidenceLease<'_>{fn deref_mut(&mut self)->&mut Self::Target{&mut self.value}}
impl Drop for EvidenceLease<'_>{fn drop(&mut self){if self.value.as_ref().is_some_and(|o|!matches!(o.cleanup.terminal.as_str(),"closed_confirmed"|"aborted_reaped")){*self.controller.retained_focus.lock().unwrap_or_else(|e|e.into_inner())=self.value.take();}}}
struct Controller {
    permission:Option<crate::focus_evidence::permission::Permission>,focus_result:Mutex<(crate::focus_evidence::Evidence,crate::focus_evidence::Cleanup)>,retained_focus:Mutex<Option<crate::focus_evidence::Owner>>,
    args:SessionCheckArgs,grant:grant::Grant,generation:String,app:tauri::AppHandle,panel:Arc<PanelHost>,
    state:Mutex<State>,tx:SyncSender<Command>,cancelled:AtomicBool,exit_requested:AtomicBool,
    cancellation:Mutex<Option<Arc<Cancellation>>>,worker:Mutex<Option<JoinHandle<()>>>,
    trace:diagnostic::Trace,
}
impl Controller {
    fn snapshot(&self)->View {
        let s=self.state.lock().unwrap_or_else(|e|e.into_inner());
        let (revision,phase,outcome,observation)=(s.revision.to_string(),s.phase,s.outcome,s.observation.clone());drop(s);
        View{schema:1,kind:"session_check",generation:self.generation.clone(),revision,phase,outcome,panel:self.panel.sessions.snapshot(),observation,resources_closed:phase=="closed",authorizes_paste:false}
    }
    fn focus_snapshot(&self)->FocusView{
        let native_return=self.snapshot();
        // Initial status cannot admit a still-starting monitor before operator READY.
        let healthy=self.permission.as_ref().is_none_or(|p|if native_return.phase=="waiting_ready"{p.alive()}else{p.evidence_healthy(&self.args,&self.generation)});
        let mut pair=self.focus_result.lock().unwrap_or_else(|e|e.into_inner()).clone();invalidate_monitor_evidence(&mut pair.0,healthy);
        FocusView{schema:2,kind:"focus_evidence_session",capability:"focus-evidence-v1",native_return,focus_evidence:pair.0,cleanup:pair.1}
    }
    fn publish(&self){if self.permission.is_some(){let _=self.app.emit("focus_evidence_changed",self.focus_snapshot());}else{let _=self.app.emit("session_check_changed",self.snapshot());}}
    fn ready(&self)->Result<(),&'static str>{if let Some(p)=&self.permission{p.ready(&self.args,&self.generation)}else{self.grant.ready(&self.args,&self.generation)}}
    fn alive(&self)->bool{!self.cancelled.load(Ordering::Acquire)&&self.permission.as_ref().is_none_or(|p|p.alive())&&grant::now().is_ok_and(|t|t<self.grant.expires_at)}
    fn cancel(&self,exit:bool){
        if exit{self.exit_requested.store(true,Ordering::Release);}
        self.cancelled.store(true,Ordering::Release);
        if let Some(c)=self.cancellation.lock().unwrap_or_else(|e|e.into_inner()).as_ref(){c.cancel();}
        let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());
        if !matches!(s.phase,"closed"|"retained_blocked"){s.finish("cancelled");}drop(s);
        let _=self.tx.try_send(Command::Cancel);self.publish();
    }
    fn queue(&self,action:&str,session:Option<&str>,command:Command)->Result<(),&'static str>{
        if !self.alive(){return Err("round_closed");}
        if self.permission.is_some(){self.ready()?;}
        let mut state=self.state.lock().unwrap_or_else(|e|e.into_inner());
        let reservation=state.reserve_with_activation(action,session,||self.permission.as_ref().map_or(Ok(()),|permission|permission.activate()));
        let closing=state.phase=="closing";
        drop(state);
        if let Err(reason)=reservation{if closing{self.cancel(false);}return Err(reason);}
        if action=="arm"{self.trace.arm_accepted();}
        if action=="capture"{self.trace.record(diagnostic::Stage::HotkeyCaptureAccepted,diagnostic::Outcome::Accepted);}
        if self.tx.try_send(command).is_err(){self.cancel(false);return Err("command_unavailable");}self.publish();Ok(())
    }
    fn phase(&self,phase:&'static str){self.state.lock().unwrap_or_else(|e|e.into_inner()).phase(phase);self.publish();}
    fn finish(&self,outcome:&'static str){self.state.lock().unwrap_or_else(|e|e.into_inner()).finish(outcome);self.publish();}
    fn record_terminal(&self){let outcome=self.state.lock().unwrap_or_else(|e|e.into_inner()).outcome.unwrap_or("protocol_error");self.trace.record(diagnostic::Stage::Terminal,diagnostic::Outcome::terminal(outcome));}
    fn write_terminal_result(&self,phase:&'static str){
        if let Some(permission)=&self.permission{
            let view=self.focus_snapshot();
            let result=TerminalResult{phase,outcome:view.native_return.outcome,resources_closed:phase=="closed",focus_evidence:view.focus_evidence,cleanup:view.cleanup};
            let _=permission.result(&self.args,&self.generation,&result);
        }
    }
    fn gui(self:&Arc<Self>,hide:bool,deadline:Instant)->bool {
        let weak=Arc::downgrade(self);let(tx,rx)=mpsc::sync_channel(1);
        if self.app.run_on_main_thread(move||{
            let result=(||{
                let owner=weak.upgrade()?;if !owner.alive()||Instant::now()>=deadline{return None;}
                let s=owner.state.lock().unwrap_or_else(|e|e.into_inner());
                if hide {
                    if s.phase!="returning"{return None;}let id=s.session.clone()?;drop(s);
                    let hiding = owner.panel.next_auto_hide();
                    if !owner.panel.sessions.mark_auto_hide(&id, hiding) { return None; }
                    let hidden = owner.panel.sessions.hide(&id,&owner.panel.window,false);
                    owner.panel.sessions.clear_auto_hide(hiding);
                    hidden.ok()?;
                } else {
                    if s.phase!="capturing"{return None;}drop(s);
                    let view=owner.panel.sessions.open(&owner.panel.window).ok()?;
                    let mut state=owner.state.lock().unwrap_or_else(|e|e.into_inner());
                    if !owner.alive()||state.phase!="capturing"{drop(state);owner.panel.dismiss();return None;}
                    state.session=view.session_id;state.phase("panel_waiting");drop(state);owner.publish();
                }Some(())
            })().is_some();let _=tx.send(result);
        }).is_err(){return false;}
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap_or(false)
    }
    fn work(self:Arc<Self>,rx:Receiver<Command>){
        let mut evidence=EvidenceLease{controller:&self,value:None};
        let mut instance=None;
        let mut hotkey=None;let mut native:Option<Arc<crate::platform::auto_paste::NativeSession>>=None;
        let win_event_timing = self.permission.as_ref().map(|_| Arc::new(std::sync::OnceLock::new()));
        while self.alive(){
            if evidence.is_some()&&!instance.as_ref().is_some_and(crate::focus_evidence::instance::Instance::valid){if let Some(owner)=evidence.as_mut(){owner.invalidate();}self.finish("refused");break;}
            let remaining=self.grant.expires_at.saturating_sub(grant::now().unwrap_or(u64::MAX));
            let command=match rx.recv_timeout(Duration::from_millis(200).min(Duration::from_secs(remaining))){Ok(c)=>c,Err(mpsc::RecvTimeoutError::Timeout)=>continue,Err(_)=>break};
            if !self.alive(){break;}
            match command {
                Command::Arm=>{
                    if self.ready().is_err(){self.finish("protocol_error");break;}
                    let weak=Arc::downgrade(&self);let fail=weak.clone();
                    let(owner,result)=crate::platform::hotkey::HotkeyOwner::start(Box::new(crate::platform::hotkey::WindowsHotkey::default()),Arc::new(move||{if let Some(c)=weak.upgrade(){let _=c.queue("capture",None,Command::Capture);}}),Arc::new(move|_|{if let Some(c)=fail.upgrade(){c.finish("hotkey_failed");c.cancelled.store(true,Ordering::Release);}}));
                    self.trace.record(diagnostic::Stage::HotkeyRegistered,if result.is_ok(){diagnostic::Outcome::Registered}else{diagnostic::Outcome::HotkeyFailed});
                    hotkey=Some(owner);if result.is_err(){self.finish("hotkey_failed");break;}
                    if self.alive(){self.phase("armed");}
                },
                Command::Capture=>{
                    if self.ready().is_err(){self.finish("protocol_error");break;}
                    let panel=self.app.get_webview_window("quick-panel").and_then(|w|w.hwnd().ok()).map(|w|w.0 as usize);
                    native = panel.and_then(|hwnd| {
                        use crate::platform::auto_paste::NativeSession;
                        if let Some(timing) = &win_event_timing {
                            NativeSession::capture_evidence(hwnd, Arc::clone(timing))
                        } else {
                            NativeSession::capture_target(hwnd, Instant::now() + Duration::from_secs(2))
                        }
                    });
                    let shown=diagnostic::prepare_panel(native.as_ref(),|session|{
                        if let Some(permission)=&self.permission {
                            if !session.binding_valid()||!self.alive(){return false;}
                            instance=crate::focus_evidence::instance::Instance::capture(&session.bound.target);
                            if instance.is_none(){return false;}
                            let deadline=(Instant::now()+Duration::from_secs(1)).min(permission.deadline());
                            let prepared=crate::focus_evidence::Owner::prepare(&session.bound.target,&self.generation,deadline,permission,&self.args);
                            let ready=prepared.is_ok();*evidence=Some(match prepared{Ok(o)=>o,Err(o)=>o});
                            if !ready{return false;}
                        }true
                    },||self.gui(false,Instant::now()+Duration::from_secs(2)),|stage,outcome|self.trace.record(stage,outcome));
                    if let Err(reason)=shown{self.finish(reason);break;}
                },
                Command::Return{deadline}=>{
                    if self.ready().is_err(){self.finish("protocol_error");break;}
                    let Some(session)=native.as_ref()else{self.finish("capture_failed");break;};
                    let cancel=Arc::new(Cancellation::new(deadline));let _=cancel.bind_target(session.clone());
                    if let Some(source)=self.permission.as_ref().and_then(|p|p.cancellation_source()){let _=cancel.bind_request(source);}
                    *self.cancellation.lock().unwrap_or_else(|e|e.into_inner())=Some(cancel.clone());
                    if !self.alive(){cancel.cancel();}
                    let result=if let Some(owner)=evidence.as_mut(){evidence_return(session.as_ref(),&session.bound.target,&cancel,owner,||instance.as_ref().is_some_and(crate::focus_evidence::instance::Instance::valid),||self.gui(true,deadline))}else{observe_return(session.as_ref(),&session.bound.target,&cancel,||self.gui(true,deadline))};
                    match result {Ok(value)=>{let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());s.observation=Some(Observed{normal:value.normal,same_desktop:value.same_desktop,editable_edge:value.editable_edge,ime:value.ime,watch_valid:value.watch_valid});s.finish("observed_no_send");},Err(reason)=>self.finish(reason)}
                    break;
                },
                Command::Cancel=>break,
            }
        }
        if self.state.lock().unwrap_or_else(|e|e.into_inner()).outcome.is_none(){self.finish(if self.cancelled.load(Ordering::Acquire){"cancelled"}else{"timeout"});}
        self.cancelled.store(true,Ordering::Release);
        if let Some(c)=self.cancellation.lock().unwrap_or_else(|e|e.into_inner()).take(){c.cancel();}
        let deadline=Instant::now()+Duration::from_secs(3);
        if let Some(owner)=evidence.as_mut(){close_evidence(owner,deadline,||self.permission.as_ref().is_none_or(|p|p.evidence_healthy(&self.args,&self.generation))&&instance.as_ref().is_some_and(crate::focus_evidence::instance::Instance::valid));*self.focus_result.lock().unwrap_or_else(|e|e.into_inner())=(owner.evidence.clone(),owner.cleanup.clone());}
        let evidence_closed=evidence.as_ref().is_none_or(|o|o.cleanup.owned_resources_closed);
        if !evidence_closed{*self.retained_focus.lock().unwrap_or_else(|e|e.into_inner())=evidence.take();}
        let hotkey_closed=hotkey.as_mut().is_none_or(|h|h.stop_until(deadline).is_ok());
        drop(hotkey);drop(native);
        let native_closed=crate::platform::auto_paste::cleanup(deadline).is_ok();
        let panel_closed=self.panel.sessions.stop(&self.panel.window,deadline).is_ok();
        let clean=evidence_closed&&hotkey_closed&&native_closed&&panel_closed;
        let receipt_closed=if let Some(p)=&self.permission{p.receipt(&self.args,&self.generation,"CLOSED",clean)}else{self.grant.close(&self.args,&self.generation,clean)}.is_ok();
        let terminal=if clean&&receipt_closed{"closed"}else{"retained_blocked"};
        self.write_terminal_result(terminal);
        if let (Some(permission),Some(owner))=(&self.permission,evidence.as_ref()){
            if owner.cleanup.owned_resources_closed{if let Some(trace)=&owner.callback_trace{let _=permission.callback_trace(&self.args,&self.generation,trace);}}
        }
        self.phase(terminal);
        self.record_terminal();
        if let Some(owner) = evidence.as_ref() {
            owner.emit_return_phase();
            if clean && receipt_closed {
                if let Some(timing) = win_event_timing.as_ref().and_then(|timing| timing.get()) {
                    owner.emit_win_event_phase(*timing);
                }
            }
        }
        if self.exit_requested.load(Ordering::Acquire)&&self.snapshot().resources_closed{self.app.exit(0);}
    }
}

fn check_evidence_binding(owner:Option<&mut crate::focus_evidence::Owner>,valid:impl FnOnce()->bool){if let Some(owner)=owner{if !valid(){owner.invalidate();}}}
fn invalidate_monitor_evidence(evidence:&mut crate::focus_evidence::Evidence,healthy:bool){if !healthy{evidence.result="unknown".into();evidence.quality="unknown".into();}}
fn close_evidence(owner:&mut crate::focus_evidence::Owner,deadline:Instant,mut valid:impl FnMut()->bool){check_evidence_binding(Some(owner),&mut valid);owner.close(deadline);check_evidence_binding(Some(owner),valid);}
fn evidence_return(session:&dyn ReadOnlySession,target:&Target,cancel:&Cancellation,owner:&mut crate::focus_evidence::Owner,binding:impl FnOnce()->bool,hide:impl FnOnce()->bool)->Result<Observation,&'static str>{
    check_evidence_binding(Some(owner),binding);
    observe_return_reporting(session, target, cancel, Observation::eligible, owner.restore_timing(), hide, |event| write_return_diagnostic(session, event))
}

trait ReadOnlySession {
    fn begin_return(&self)->bool;
    fn restore(&self,target:&Target,cancel:&Cancellation)->bool;
    fn restore_with_timing(&self, target: &Target, cancel: &Cancellation, _timing: Option<&mut crate::focus_evidence::RestoreTiming>) -> bool {
        self.restore(target, cancel)
    }
    fn released(&self,cancel:&Cancellation)->bool;
    fn observe(&self,target:&Target,cancel:&Cancellation)->Option<Observation>;
    fn cached_watch_snapshot(&self)->Option<crate::platform::auto_paste::WatchEventSnapshot>{None}
}
impl ReadOnlySession for crate::platform::auto_paste::NativeSession {
    fn begin_return(&self)->bool{self.begin_return()}
    fn restore(&self,t:&Target,c:&Cancellation)->bool{self.restore(t,c)}
    fn restore_with_timing(&self, target: &Target, cancel: &Cancellation, timing: Option<&mut crate::focus_evidence::RestoreTiming>) -> bool {
        crate::platform::auto_paste::NativeSession::restore_with_timing(self, target, cancel, timing)
    }
    fn released(&self,c:&Cancellation)->bool{crate::platform::auto_paste::released(c)}
    fn observe(&self,t:&Target,c:&Cancellation)->Option<Observation>{self.observe(t,c)}
    fn cached_watch_snapshot(&self)->Option<crate::platform::auto_paste::WatchEventSnapshot>{self.cached_watch_event_snapshot()}
}
#[derive(Clone,Copy,Debug,PartialEq,Eq,serde::Serialize)]
#[serde(rename_all="snake_case")]
enum ReturnStage {EntryCancel,BeginReturn,PreHideCancel,Hide,PreRestoreCancel,Restore,Released,PreObserveCancel,Observe,PostObserveCancel,Eligibility,Identity,ObservedNoSend}
#[derive(serde::Serialize)]
struct ReturnDiagnostic {schema:u8,kind:&'static str,stage:ReturnStage,outcome:&'static str,#[serde(skip)]validity_failure:Option<crate::auto_paste::ValidityFailure>,#[serde(skip)]watch_reason:Option<crate::auto_paste::CachedWatchReason>}
#[derive(serde::Serialize)]
struct ReturnValidityDiagnostic {schema:u8,kind:&'static str,stage:ReturnStage,first_failed_check:crate::auto_paste::ValidityFailure}
#[derive(serde::Serialize)]
struct ReturnWatchReasonDiagnostic {schema:u8,kind:&'static str,stage:ReturnStage,reason:crate::auto_paste::CachedWatchReason}
fn return_diagnostic_line(event:&ReturnDiagnostic)->Option<Vec<u8>>{
    let mut bytes=serde_json::to_vec(event).ok()?;if bytes.len()+1>256{return None;}bytes.push(b'\n');Some(bytes)
}
fn return_diagnostic_output(event:&ReturnDiagnostic)->Option<Vec<u8>>{
    let mut bytes=return_diagnostic_line(event)?;
    if let Some(failure)=event.validity_failure{
        let detail=ReturnValidityDiagnostic{schema:1,kind:"session_check_return_validity",stage:event.stage,first_failed_check:failure};
        let mut line=serde_json::to_vec(&detail).ok()?;if line.len()+1>256{return None;}line.push(b'\n');bytes.extend(line);
    }
    if event.validity_failure==Some(crate::auto_paste::ValidityFailure::TargetInvalid){
        if let Some(reason)=event.watch_reason{
            let detail=ReturnWatchReasonDiagnostic{schema:1,kind:"session_check_return_watch_reason",stage:event.stage,reason};
            let mut line=serde_json::to_vec(&detail).ok()?;if line.len()+1>256{return None;}line.push(b'\n');bytes.extend(line);
        }
    }
    if bytes.len()>512{return None;}Some(bytes)
}
fn write_return_diagnostic(session:&dyn ReadOnlySession,event:&ReturnDiagnostic)->Result<(),()>{
    use std::io::Write;
    let bytes=return_diagnostic_output_with_snapshot(event,||session.cached_watch_snapshot()).ok_or(())?;std::io::stderr().lock().write_all(&bytes).map_err(|_|())
}
fn return_diagnostic_output_with_snapshot(event:&ReturnDiagnostic,snapshot:impl FnOnce()->Option<crate::platform::auto_paste::WatchEventSnapshot>)->Option<Vec<u8>>{
    #[derive(serde::Serialize)]
    struct Detail {schema:u8,kind:&'static str,stage:ReturnStage,#[serde(flatten)]snapshot:crate::platform::auto_paste::WatchEventSnapshot}
    let mut bytes=return_diagnostic_output(event)?;
    if event.validity_failure==Some(crate::auto_paste::ValidityFailure::TargetInvalid)&&event.watch_reason==Some(crate::auto_paste::CachedWatchReason::PolicyInvalid){
        if let Some(snapshot)=snapshot(){
            if let Ok(mut line)=serde_json::to_vec(&Detail{schema:1,kind:"session_check_return_watch_snapshot",stage:event.stage,snapshot}){
                if line.len()+1<=384{line.push(b'\n');bytes.extend(line);}
            }
        }
    }
    Some(bytes)
}
fn observe_return_reporting(
    session: &dyn ReadOnlySession,
    target: &Target,
    cancel: &Cancellation,
    eligible: fn(&Observation) -> bool,
    timing: Option<&mut crate::focus_evidence::RestoreTiming>,
    hide: impl FnOnce() -> bool,
    report: impl FnOnce(&ReturnDiagnostic) -> Result<(), ()>,
) -> Result<Observation, &'static str> {
    let mut stage=ReturnStage::EntryCancel;
    let mut validity_failure=None;let mut watch_reason=None;
    let result=(||{
        if !return_validity(cancel,&mut validity_failure,&mut watch_reason){return Err("cancelled");}
        stage=ReturnStage::BeginReturn;if !session.begin_return(){return Err("refused");}
        stage=ReturnStage::PreHideCancel;if !return_validity(cancel,&mut validity_failure,&mut watch_reason){return Err("gui_failed");}
        stage=ReturnStage::Hide;if !hide(){return Err("gui_failed");}
        stage=ReturnStage::PreRestoreCancel;if !return_validity(cancel,&mut validity_failure,&mut watch_reason){return Err("refused");}
        stage=ReturnStage::Restore;if !session.restore_with_timing(target,cancel,timing){return Err("refused");}
        stage=ReturnStage::Released;if !session.released(cancel){return Err("refused");}
        stage=ReturnStage::PreObserveCancel;if !return_validity(cancel,&mut validity_failure,&mut watch_reason){return Err("cancelled");}
        stage=ReturnStage::Observe;let value=session.observe(target,cancel).ok_or("refused")?;
        stage=ReturnStage::PostObserveCancel;if !return_validity(cancel,&mut validity_failure,&mut watch_reason){return Err("cancelled");}
        stage=ReturnStage::Eligibility;if !eligible(&value){return Err("refused");}
        stage=ReturnStage::Identity;if value.target!=*target{return Err("refused");}
        stage=ReturnStage::ObservedNoSend;Ok(value)
    })();
    let event=ReturnDiagnostic{schema:1,kind:"session_check_return_diagnostic",stage,outcome:result.as_ref().map(|_|"observed_no_send").unwrap_or_else(|e|*e),validity_failure,watch_reason};
    let _=report(&event);result
}
fn return_validity(cancel:&Cancellation,failure:&mut Option<crate::auto_paste::ValidityFailure>,watch_reason:&mut Option<crate::auto_paste::CachedWatchReason>)->bool{
    match cancel.check_cached_validity(){Ok(())=>true,Err(value)=>{*failure=Some(value.check);*watch_reason=value.watch_reason;false}}
}
fn observe_return(session:&dyn ReadOnlySession,target:&Target,cancel:&Cancellation,hide:impl FnOnce()->bool)->Result<Observation,&'static str>{
    observe_return_reporting(session, target, cancel, Observation::target_eligible, None, hide, |event| write_return_diagnostic(session, event))
}

struct Request {action:String,generation:Option<String>,session:Option<String>}
fn request(value:&serde_json::Value)->Result<Request,&'static str>{
    let o=value.as_object().ok_or("invalid_request")?;
    let action=o.get("action").and_then(|v|v.as_str()).ok_or("invalid_request")?;
    let required:&[&str]=match action{"status"=>&["action","schema"],"arm"|"cancel"|"exit"=>&["action","schema","generation"],"panel_ready"=>&["action","schema","generation","session_id"],"return"=>&["action","schema","generation","session_id","request_id"],_=>return Err("unknown_check_action")};
    if o.len()!=required.len()||!required.iter().all(|k|o.contains_key(*k))||o["schema"].as_u64()!=Some(1){return Err("invalid_request");}
    for name in required.iter().filter(|n|!matches!(**n,"action"|"schema")){if !o[*name].as_str().is_some_and(|s|!s.is_empty()&&s.len()<=64&&s.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'-')){return Err("invalid_request");}}
    Ok(Request{action:action.into(),generation:o.get("generation").and_then(|v|v.as_str()).map(str::to_owned),session:o.get("session_id").and_then(|v|v.as_str()).map(str::to_owned)})
}
#[tauri::command]
fn session_check_v1(window:tauri::WebviewWindow,owner:tauri::State<'_,Arc<Controller>>,request:serde_json::Value)->Result<View,String>{
    if owner.permission.is_some(){return Err("focus_capability_required".into());}
    route(window,owner,request)
}
fn route(window:tauri::WebviewWindow,owner:tauri::State<'_,Arc<Controller>>,request:serde_json::Value)->Result<View,String>{
    crate::commands::validate_caller(window.label(),&window.url().map_err(|_|"caller_unavailable")?).map_err(|_|"caller_refused")?;
    let r=self::request(&request).map_err(str::to_owned)?;
    if r.action!="status"&&r.generation.as_deref()!=Some(owner.generation.as_str()){return Err("stale_check_instance".into());}
    match r.action.as_str(){
        "status"=>{},
        "arm" if window.label()=="main"=>{owner.ready().map_err(str::to_owned)?;owner.queue("arm",None,Command::Arm).map_err(str::to_owned)?;},
        "panel_ready" if window.label()=="quick-panel"=>{
            let id=r.session.as_deref().ok_or("invalid_request")?;
            let s=owner.state.lock().unwrap_or_else(|e|e.into_inner());
            if !owner.alive()||!matches!(s.phase,"panel_waiting"|"panel_ready")||s.session.as_deref()!=Some(id){return Err("stale_check_session".into());}drop(s);
            owner.panel.sessions.ready(id,&owner.panel.window).map_err(|_|"panel_ready_failed")?;owner.phase("panel_ready");
        },
        "return" if window.label()=="quick-panel"=>{let started=Instant::now();let epoch=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|_|"clock_unavailable")?;owner.queue("return",r.session.as_deref(),Command::Return{deadline:owner.permission.as_ref().map_or_else(||return_deadline(owner.grant.expires_at,epoch,started),|p|return_deadline(owner.grant.expires_at,epoch,started).min(p.deadline()))}).map_err(str::to_owned)?;},
        "cancel"=>owner.cancel(false),
        "exit" if window.label()=="main"=>{owner.cancel(true);if owner.snapshot().resources_closed{owner.app.exit(0);}},
        _=>return Err("caller_refused".into()),
    }Ok(owner.snapshot())
}

#[tauri::command]
fn focus_evidence_v1(window:tauri::WebviewWindow,owner:tauri::State<'_,Arc<Controller>>,request:serde_json::Value)->Result<FocusView,String>{
    if owner.permission.is_none(){return Err("focus_capability_unavailable".into());}
    let saved=owner.inner().clone();route(window,owner,request)?;Ok(saved.focus_snapshot())
}

fn return_deadline(expires:u64,epoch:Duration,now:Instant)->Instant{now+Duration::from_secs(expires).saturating_sub(epoch).min(Duration::from_secs(3))}

pub fn run(args:SessionCheckArgs)->Result<(),&'static str>{
    run_inner(args,None)
}
pub fn run_focus(args:SessionCheckArgs)->Result<(),&'static str>{let permission=crate::focus_evidence::permission::Permission::load(&args)?;run_inner(args,Some(permission))}
fn run_inner(args:SessionCheckArgs,permission:Option<crate::focus_evidence::permission::Permission>)->Result<(),&'static str>{
    let grant=if let Some(p)=&permission{p.base.clone()}else{grant::Grant::load(&args)?};let generation=uuid::Uuid::new_v4().simple().to_string();
    let marker=if permission.is_some(){FOCUS_MARKER}else{MARKER};
    if let Some(p)=&permission{p.receipt(&args,&generation,"CONSUMED",false)?;std::fs::create_dir(&args.profile_dir).map_err(|_|"profile_creation_failed")?;}else{grant.publish(&args,&generation)?;}
    let saved=Arc::new(Mutex::new(None::<Arc<Controller>>));let slot=saved.clone();
    let app=tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![session_check_v1,focus_evidence_v1])
        .setup(move|app|{
            tauri::WebviewWindowBuilder::new(app,"main",tauri::WebviewUrl::App("index.html".into()))
                .title("片羽 · 只读会话验收").inner_size(720.0,520.0).data_directory(args.profile_dir.clone()).initialization_script(marker)
                .on_navigation(|url|crate::navigation_allowed(url,cfg!(debug_assertions))).build()?;
            let quick=crate::build_quick_panel(app,args.profile_dir.clone(),marker)?;
            let panel=Arc::new(PanelHost::new(app.handle().clone(),true,false)
                .with_panel_hwnd(Some(quick.hwnd()?.0 as usize)));
            let(tx,rx)=mpsc::sync_channel(4);
            let owner=Arc::new(Controller{permission,focus_result:Mutex::new(Default::default()),retained_focus:Mutex::new(None),args,grant,generation,app:app.handle().clone(),panel:panel.clone(),state:Mutex::new(State::new()),tx,cancelled:AtomicBool::new(false),exit_requested:AtomicBool::new(false),cancellation:Mutex::new(None),worker:Mutex::new(None),trace:diagnostic::Trace::new()});
            let weak=Arc::downgrade(&owner);
            quick.on_window_event(move|event|{if let Some(owner)=weak.upgrade(){match event{
                tauri::WindowEvent::CloseRequested{api,..}=>{api.prevent_close();owner.cancel(false);},
                tauri::WindowEvent::Focused(false) if owner.panel.sessions.focus_loss_session().is_some()&&owner.panel.sessions.snapshot().phase=="ready"&&owner.app.get_webview_window("quick-panel").and_then(|w|w.is_focused().ok())==Some(false)=>owner.cancel(false),
                tauri::WindowEvent::Destroyed=>owner.cancel(false),_=>{},
            }}});
            if let Some(p)=&owner.permission{p.receipt(&owner.args,&owner.generation,"PAGE",false)}else{owner.grant.publish_page(&owner.args,&owner.generation)}.map_err(std::io::Error::other)?;
            let worker=owner.clone();*owner.worker.lock().unwrap_or_else(|e|e.into_inner())=Some(std::thread::Builder::new().name("session-check-owner".into()).spawn(move||{
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(||worker.clone().work(rx))).is_err(){worker.finish("protocol_error");worker.write_terminal_result("retained_blocked");worker.phase("retained_blocked");worker.record_terminal();}
            })?);
            *slot.lock().unwrap_or_else(|e|e.into_inner())=Some(owner.clone());app.manage(owner);Ok(())
        }).build(tauri::generate_context!()).map_err(|_|"check_startup_failed")?;
    let current=saved.clone();
    app.run(move|handle,event|{if let tauri::RunEvent::ExitRequested{api,..}=event{
        if let Some(owner)=current.lock().unwrap_or_else(|e|e.into_inner()).as_ref(){if !owner.snapshot().resources_closed{api.prevent_exit();owner.cancel(true);}else{let _=handle;}}
    }});
    if let Some(owner)=saved.lock().unwrap_or_else(|e|e.into_inner()).take(){
        if !owner.snapshot().resources_closed{return Err("check_cleanup_unconfirmed");}
        if let Some(thread)=owner.worker.lock().unwrap_or_else(|e|e.into_inner()).take(){thread.join().map_err(|_|"check_worker_failed")?;}
    }Ok(())
}

#[cfg(test)] mod tests {
    use super::*;
    fn target()->Target{Target{window:1,focus:2,pid:3,tid:4,created:5,control:vec![6]}}
    struct Fake{calls:Mutex<Vec<&'static str>>,refuse:&'static str,changed:bool,ineligible:bool,cancel_at:&'static str,token:Arc<Cancellation>}
    impl Fake{fn call(&self,at:&'static str)->bool{self.calls.lock().unwrap().push(at);if self.cancel_at==at{self.token.cancel();}self.refuse!=at}}
    impl ReadOnlySession for Fake {
        fn begin_return(&self)->bool{self.call("begin")}
        fn restore(&self,_:&Target,_:&Cancellation)->bool{self.call("restore")}
        fn released(&self,_:&Cancellation)->bool{self.call("released")}
        fn observe(&self,_:&Target,_:&Cancellation)->Option<Observation>{if !self.call("observe"){return None;}let mut target=target();if self.changed{target.control=vec![9];}Some(Observation{target,normal:!self.ineligible,same_desktop:true,editable_edge:true,ime:crate::auto_paste::Ime::Idle,watch_valid:true})}
    }
    #[test]fn session_check_return_pipeline_preserves_order_and_refusals(){
        for stop in ["","begin","hide","restore","released","observe"]{let token=Arc::new(Cancellation::new(Instant::now()+Duration::from_secs(1)));let f=Fake{calls:Mutex::new(Vec::new()),refuse:stop,changed:false,ineligible:false,cancel_at:"",token:token.clone()};let r=observe_return(&f,&target(),&token,||{f.calls.lock().unwrap().push("hide");stop!="hide"});assert_eq!(r.is_ok(),stop.is_empty());if stop.is_empty(){assert_eq!(*f.calls.lock().unwrap(),vec!["begin","hide","restore","released","observe"]);}}
    }
    #[test]
    fn session_check_target_return_does_not_require_legacy_ime_idle() {
        struct Returned(Observation);
        impl ReadOnlySession for Returned {
            fn begin_return(&self) -> bool { true }
            fn restore(&self, _: &Target, _: &Cancellation) -> bool { true }
            fn released(&self, _: &Cancellation) -> bool { true }
            fn observe(&self, _: &Target, _: &Cancellation) -> Option<Observation> { Some(self.0.clone()) }
        }
        use crate::auto_paste::Ime;
        for ime in [Ime::Idle, Ime::Unknown, Ime::Composing] {
            let bound = target();
            let session = Returned(Observation {
                target: bound.clone(), normal: true, same_desktop: true,
                editable_edge: true, ime, watch_valid: true,
            });
            let cancel = Cancellation::new(Instant::now() + Duration::from_secs(1));
            let observed = observe_return(&session, &bound, &cancel, || true)
                .unwrap_or_else(|reason| panic!("same valid target with {ime:?}: {reason}"));
            assert_eq!(observed.ime, ime);

            let mut owner = crate::focus_evidence::tests::synthetic_owner();
            let focus = evidence_return(&session, &bound, &cancel, &mut owner, || true, || true);
            assert_eq!(focus.is_ok(), ime == Ime::Idle);

            let mut invalid = session;
            invalid.0.watch_valid = false;
            assert_eq!(observe_return(&invalid, &bound, &cancel, || true).unwrap_err(), "refused");
        }
    }
    #[test]fn focus_monitor_stop_at_each_return_boundary_is_a_request_and_never_revives(){
        struct Session{monitor:Arc<crate::focus_evidence::monitor::Monitor>,at:&'static str,calls:Mutex<Vec<&'static str>>}
        impl Session{fn step(&self,at:&'static str)->bool{self.calls.lock().unwrap().push(at);if self.at==at{self.monitor.fail();}true}}
        impl ReadOnlySession for Session{
            fn begin_return(&self)->bool{self.step("begin")}
            fn restore(&self,_:&Target,_:&Cancellation)->bool{self.step("restore")}
            fn released(&self,_:&Cancellation)->bool{self.step("released")}
            fn observe(&self,_:&Target,_:&Cancellation)->Option<Observation>{self.step("observe");Some(Observation{target:target(),normal:true,same_desktop:true,editable_edge:true,ime:crate::auto_paste::Ime::Idle,watch_valid:true})}
        }
        for (at,stage,calls) in [("entry",ReturnStage::EntryCancel,0),("begin",ReturnStage::PreHideCancel,1),("hide",ReturnStage::PreRestoreCancel,2),("restore",ReturnStage::PreObserveCancel,4),("released",ReturnStage::PreObserveCancel,4),("observe",ReturnStage::PostObserveCancel,5)]{
            let monitor=Arc::new(crate::focus_evidence::monitor::Monitor::synthetic());let cancel=Cancellation::new(Instant::now()+Duration::from_secs(3));assert!(cancel.bind_request(monitor.clone()));
            let session=Session{monitor:monitor.clone(),at,calls:Mutex::new(Vec::new())};if at=="entry"{monitor.fail();}
            let mut reported=None;let result=observe_return_reporting(&session,&target(),&cancel,Observation::eligible,None,||session.step("hide"),|event|{reported=Some((event.stage,event.validity_failure));Ok(())});
            assert!(result.is_err(),"{at}");assert_eq!(reported,Some((stage,Some(crate::auto_paste::ValidityFailure::CancelRequested))));assert_eq!(session.calls.lock().unwrap().len(),calls);assert!(!cancel.valid());
        }
    }
    #[test]fn session_check_cancellation_and_changed_identity_cannot_succeed(){
        for at in ["begin","restore","released","observe"]{let token=Arc::new(Cancellation::new(Instant::now()+Duration::from_secs(1)));let f=Fake{calls:Mutex::new(Vec::new()),refuse:"",changed:false,ineligible:false,cancel_at:at,token:token.clone()};assert!(observe_return(&f,&target(),&token,||true).is_err());}
        let token=Arc::new(Cancellation::new(Instant::now()+Duration::from_secs(1)));let f=Fake{calls:Mutex::new(Vec::new()),refuse:"",changed:true,ineligible:false,cancel_at:"",token:token.clone()};assert!(observe_return(&f,&target(),&token,||true).is_err());
    }
    #[test]fn session_check_return_diagnostic_reports_first_stage_once_and_preserves_calls(){
        use ReturnStage::*;
        let all=&["begin","hide","restore","released","observe"][..];
        for (stop,cancel_at,changed,ineligible,stage,outcome,calls) in [
            ("","entry",false,false,EntryCancel,"cancelled",&[][..]),
            ("","expired",false,false,EntryCancel,"cancelled",&[][..]),
            ("begin","",false,false,BeginReturn,"refused",&all[..1]),
            ("","begin",false,false,PreHideCancel,"gui_failed",&all[..1]),
            ("hide","",false,false,Hide,"gui_failed",&all[..2]),
            ("","hide",false,false,PreRestoreCancel,"refused",&all[..2]),
            ("restore","",false,false,Restore,"refused",&all[..3]),
            ("released","",false,false,Released,"refused",&all[..4]),
            ("","restore",false,false,PreObserveCancel,"cancelled",&all[..4]),
            ("","released",false,false,PreObserveCancel,"cancelled",&all[..4]),
            ("observe","",false,false,Observe,"refused",all),
            ("","observe",false,false,PostObserveCancel,"cancelled",all),
            ("","",false,true,Eligibility,"refused",all),
            ("","",true,false,Identity,"refused",all),
            ("","",false,false,ObservedNoSend,"observed_no_send",all),
        ] {
            let deadline=if cancel_at=="expired"{Instant::now()}else{Instant::now()+Duration::from_secs(5)};
            let token=Arc::new(Cancellation::new(deadline));if cancel_at=="entry"{token.cancel();}
            let f=Fake{calls:Mutex::new(Vec::new()),refuse:stop,changed,ineligible,cancel_at,token:token.clone()};
            let mut reports=Vec::new();
            let result=observe_return_reporting(&f,&target(),&token,Observation::eligible,None,||{f.call("hide")},|event|{
                assert_eq!(*f.calls.lock().unwrap(),calls,"report precedes terminal decision");
                let bytes=return_diagnostic_line(event).unwrap();assert!(bytes.len()<=256&&bytes.ends_with(b"\n"));
                let value:serde_json::Value=serde_json::from_slice(&bytes).unwrap();
                let mut keys=value.as_object().unwrap().keys().map(String::as_str).collect::<Vec<_>>();keys.sort();
                assert_eq!(keys,vec!["kind","outcome","schema","stage"]);assert_eq!(value["schema"],1);assert_eq!(value["kind"],"session_check_return_diagnostic");
                assert_eq!(value["stage"],serde_json::to_value(stage).unwrap());assert_eq!(value["outcome"],outcome);
                reports.push((event.stage,event.outcome));Ok(())
            });
            assert_eq!(reports,vec![(stage,outcome)],"missing, duplicate or wrong stage: {stage:?}");
            assert_eq!(*f.calls.lock().unwrap(),calls,"native call sequence changed");
            assert_eq!(result.as_ref().map(|_|"observed_no_send").unwrap_or_else(|e|*e),outcome);
        }
    }
    #[test]fn session_check_return_diagnostic_sink_failure_cannot_change_result(){
        for stop in ["","restore"]{
            let token=Arc::new(Cancellation::new(Instant::now()+Duration::from_secs(5)));
            let f=Fake{calls:Mutex::new(Vec::new()),refuse:stop,changed:false,ineligible:false,cancel_at:"",token:token.clone()};
            let mut reports=0;let result=observe_return_reporting(&f,&target(),&token,Observation::eligible,None,||f.call("hide"),|_|{reports+=1;Err(())});
            assert_eq!(result.as_ref().map(|_|"observed_no_send").unwrap_or_else(|e|*e),if stop.is_empty(){"observed_no_send"}else{"refused"});
            assert_eq!(reports,1);let expected=if stop.is_empty(){vec!["begin","hide","restore","released","observe"]}else{vec!["begin","hide","restore"]};assert_eq!(*f.calls.lock().unwrap(),expected);
        }
    }
    #[test]fn session_check_return_reports_the_first_failed_validity_check_without_reprobing(){
        use std::sync::atomic::AtomicUsize;
        struct Clock{at:Instant,reads:Arc<AtomicUsize>}
        impl crate::auto_paste::Clock for Clock{fn now(&self)->Instant{self.reads.fetch_add(1,Ordering::SeqCst);self.at}}
        struct Validity{reads:Arc<AtomicUsize>,invalid_on:usize}
        impl crate::auto_paste::TargetValidity for Validity{fn valid(&self)->bool{self.reads.fetch_add(1,Ordering::SeqCst)+1<self.invalid_on}}
        for (case,reason,clocks,targets,stage,outcome) in [("cancel","cancel_requested",0,0,ReturnStage::EntryCancel,"cancelled"),("deadline","deadline_elapsed",1,0,ReturnStage::EntryCancel,"cancelled"),("target","target_invalid",3,3,ReturnStage::PreRestoreCancel,"refused")]{
            let at=Instant::now();let clock_reads=Arc::new(AtomicUsize::new(0));let target_reads=Arc::new(AtomicUsize::new(0));
            let sampled=if case!="target"{at+Duration::from_secs(2)}else{at};
            let token=Arc::new(Cancellation::with_test_clock(at+Duration::from_secs(1),Arc::new(Clock{at:sampled,reads:clock_reads.clone()})));
            assert!(token.bind_target(Arc::new(Validity{reads:target_reads.clone(),invalid_on:if case=="target"{3}else{1}})));if case=="cancel"{token.cancel();}
            let f=Fake{calls:Mutex::new(Vec::new()),refuse:"",changed:false,ineligible:false,cancel_at:"",token:token.clone()};let mut records=Vec::new();
            let result=observe_return_reporting(&f,&target(),&token,Observation::eligible,None,||f.call("hide"),|event|{
                // A later cancellation must not replace the failure observed by the check.
                token.cancel();records=return_diagnostic_output(event).unwrap().split(|b|*b==b'\n').filter(|b|!b.is_empty()).map(|b|serde_json::from_slice::<serde_json::Value>(b).unwrap()).collect();Ok(())
            });
            assert_eq!(result.unwrap_err(),outcome);assert_eq!(records.len(),2,"missing first-check classification: {case}");
            assert_eq!(records[0]["kind"],"session_check_return_diagnostic");assert_eq!(records[0].as_object().unwrap().len(),4);
            assert_eq!(records[1]["kind"],"session_check_return_validity");assert_eq!(records[1]["first_failed_check"],reason);assert_eq!(records[1]["stage"],serde_json::to_value(stage).unwrap());
            assert_eq!(clock_reads.load(Ordering::SeqCst),clocks);assert_eq!(target_reads.load(Ordering::SeqCst),targets);
            assert_eq!(f.calls.lock().unwrap().len(),if case=="target"{2}else{0});
        }
    }
    #[test]fn cached_policy_snapshot_appends_first_event_without_replacing_reason(){
        use crate::auto_paste::{CachedWatchReason,ValidityFailure};
        use crate::platform::auto_paste::WatchEventSnapshot;
        let event=ReturnDiagnostic{schema:1,kind:"session_check_return_diagnostic",stage:ReturnStage::PreRestoreCancel,outcome:"refused",validity_failure:Some(ValidityFailure::TargetInvalid),watch_reason:Some(CachedWatchReason::PolicyInvalid)};
        let snapshot=WatchEventSnapshot{event:"focus",relation:"target",object:"client",child:"nonself",previous_policy:10,next_policy:14};
        let mut reads=0;
        let bytes=return_diagnostic_output_with_snapshot(&event,||{reads+=1;Some(snapshot)}).unwrap();
        let records:Vec<serde_json::Value>=bytes.split(|b|*b==b'\n').filter(|b|!b.is_empty()).map(|b|serde_json::from_slice(b).unwrap()).collect();
        assert_eq!(records.len(),4,"first invalidating event is lost before restore");
        assert_eq!(reads,1);assert!(bytes.starts_with(&return_diagnostic_output(&event).unwrap()));
        assert_eq!(records[3],serde_json::json!({"schema":1,"kind":"session_check_return_watch_snapshot","stage":"pre_restore_cancel","event":"focus","relation":"target","object":"client","child":"nonself","previous_policy":10,"next_policy":14}));
    }
    #[test]fn cached_watch_reason_same_evaluation_reaches_return_report_at_all_five_checks(){
        use crate::auto_paste::{CachedWatchReason::*,TargetValidity,TargetValidityResult};
        use std::sync::atomic::AtomicUsize;
        struct Cached{reads:Arc<AtomicUsize>,fail_on:usize,later:AtomicBool,reason:crate::auto_paste::CachedWatchReason}
        impl TargetValidity for Cached{
            fn valid(&self)->bool{self.reads.fetch_add(1,Ordering::SeqCst)+1!=self.fail_on}
            fn cached_validity(&self)->TargetValidityResult{
                let valid=self.valid();TargetValidityResult{valid,watch_reason:if valid{None}else{Some(if self.later.load(Ordering::SeqCst){WatchStopped}else{self.reason})}}
            }
        }
        for (fail_on,stage,outcome,calls) in [(1,ReturnStage::EntryCancel,"cancelled",0),(2,ReturnStage::PreHideCancel,"gui_failed",1),(3,ReturnStage::PreRestoreCancel,"refused",2),(4,ReturnStage::PreObserveCancel,"cancelled",4),(5,ReturnStage::PostObserveCancel,"cancelled",5)]{
            for reason in [WatchMissing,WatchNotReady,WatchInvalid,WatchStopped,PolicyInvalid,DiagnosticUnavailable]{
                for sink_fails in [false,true]{
                    let reads=Arc::new(AtomicUsize::new(0));let cached=Arc::new(Cached{reads:reads.clone(),fail_on,later:AtomicBool::new(false),reason});
                    let token=Arc::new(Cancellation::new(Instant::now()+Duration::from_secs(5)));assert!(token.bind_target(cached.clone()));
                    let f=Fake{calls:Mutex::new(Vec::new()),refuse:"",changed:false,ineligible:false,cancel_at:"",token:token.clone()};let mut reports=0;
                    let result=observe_return_reporting(&f,&target(),&token,Observation::eligible,None,||f.call("hide"),|event|{
                        reports+=1;cached.later.store(true,Ordering::SeqCst);token.cancel();
                        let bytes=return_diagnostic_output(event).unwrap();let records:Vec<serde_json::Value>=bytes.split(|b|*b==b'\n').filter(|b|!b.is_empty()).map(|b|serde_json::from_slice(b).unwrap()).collect();
                        assert_eq!(records.len(),3,"missing same-evaluation watch reason at {stage:?}");
                        assert_eq!(records[0]["kind"],"session_check_return_diagnostic");assert_eq!(records[0].as_object().unwrap().len(),4);
                        assert_eq!(records[1]["kind"],"session_check_return_validity");assert_eq!(records[1]["first_failed_check"],"target_invalid");assert_eq!(records[1].as_object().unwrap().len(),4);
                        assert_eq!(records[2],serde_json::json!({"schema":1,"kind":"session_check_return_watch_reason","stage":stage,"reason":reason}));
                        assert!(bytes.len()<=512);assert!(bytes.split_inclusive(|b|*b==b'\n').all(|line|line.len()<=256));
                        let mut snapshot_reads=0;
                        let extended=return_diagnostic_output_with_snapshot(event,||{snapshot_reads+=1;Some(crate::platform::auto_paste::WatchEventSnapshot{event:"focus",relation:"target",object:"client",child:"nonself",previous_policy:10,next_policy:14})}).unwrap();
                        assert!(extended.starts_with(&bytes));assert_eq!(snapshot_reads,usize::from(reason==PolicyInvalid));
                        assert_eq!(extended.split(|b|*b==b'\n').filter(|line|!line.is_empty()).count(),if reason==PolicyInvalid{4}else{3});
                        assert_eq!(reads.load(Ordering::SeqCst),fail_on,"report must not sample the later target state");
                        if sink_fails{Err(())}else{Ok(())}
                    });
                    assert_eq!(result.unwrap_err(),outcome);assert_eq!(reports,1);assert_eq!(reads.load(Ordering::SeqCst),fail_on);assert_eq!(f.calls.lock().unwrap().len(),calls);
                }
            }
        }
    }
    #[test]fn cached_policy_snapshot_is_bounded_and_only_queries_after_policy_invalidation(){
        use crate::auto_paste::{CachedWatchReason::*,ValidityFailure::*};
        use crate::platform::auto_paste::WatchEventSnapshot;
        for stage in [ReturnStage::EntryCancel,ReturnStage::BeginReturn,ReturnStage::PreHideCancel,ReturnStage::Hide,ReturnStage::PreRestoreCancel,ReturnStage::Restore,ReturnStage::Released,ReturnStage::PreObserveCancel,ReturnStage::Observe,ReturnStage::PostObserveCancel,ReturnStage::Eligibility,ReturnStage::Identity,ReturnStage::ObservedNoSend]{
            for failure in [None,Some(CancelRequested),Some(DeadlineElapsed),Some(TargetInvalid)]{for reason in [None,Some(WatchMissing),Some(WatchNotReady),Some(WatchInvalid),Some(WatchStopped),Some(PolicyInvalid),Some(DiagnosticUnavailable)]{
                let event=ReturnDiagnostic{schema:1,kind:"session_check_return_diagnostic",stage,outcome:"refused",validity_failure:failure,watch_reason:reason};
                let original=return_diagnostic_output(&event).unwrap();let expected=usize::from(failure==Some(TargetInvalid)&&reason==Some(PolicyInvalid));
                for available in [false,true]{
                    let mut reads=0;let bytes=return_diagnostic_output_with_snapshot(&event,||{reads+=1;available.then_some(WatchEventSnapshot{event:"foreground",relation:"target_process_other_window",object:"client",child:"nonself",previous_policy:11,next_policy:15})}).unwrap();
                    assert_eq!(reads,expected);assert!(bytes.starts_with(&original));assert!(bytes.len()<=896);assert!(bytes.split_inclusive(|b|*b==b'\n').all(|line|line.len()<=384));
                    if expected==0||!available{assert_eq!(bytes,original);}else{let snapshot:serde_json::Value=serde_json::from_slice(&bytes[original.len()..]).unwrap();assert_eq!(snapshot.as_object().unwrap().len(),9);assert_eq!(snapshot["stage"],serde_json::to_value(stage).unwrap());}
                }
            }}
        }
    }
    #[test]fn cached_watch_reason_is_absent_for_other_gates_success_and_internal_refusal(){
        use crate::auto_paste::{CachedWatchReason,TargetValidity,TargetValidityResult,Clock,CancellationRequest};
        use std::sync::atomic::AtomicUsize;
        struct ProbeClock{at:Instant,reads:Arc<AtomicUsize>}
        impl Clock for ProbeClock{fn now(&self)->Instant{self.reads.fetch_add(1,Ordering::SeqCst);self.at}}
        struct Request;impl CancellationRequest for Request{fn requested(&self)->bool{true}}
        struct Cached(Arc<AtomicUsize>);
        impl TargetValidity for Cached{
            fn valid(&self)->bool{panic!("return checks must use the one cached result")}
            fn cached_validity(&self)->TargetValidityResult{self.0.fetch_add(1,Ordering::SeqCst);TargetValidityResult{valid:true,watch_reason:Some(CachedWatchReason::WatchInvalid)}}
        }
        for (case,stop,expected_lines,probes) in [("flag","",2,0),("request","",2,0),("deadline","",2,0),("success","",1,5),("internal","restore",1,3)]{
            let at=Instant::now();let clocks=Arc::new(AtomicUsize::new(0));let reads=Arc::new(AtomicUsize::new(0));
            let token=Arc::new(Cancellation::with_test_clock(at+Duration::from_secs(1),Arc::new(ProbeClock{at:if case=="deadline"{at+Duration::from_secs(2)}else{at},reads:clocks.clone()})));
            assert!(token.bind_target(Arc::new(Cached(reads.clone()))));if case=="flag"{token.cancel();}if case=="request"{assert!(token.bind_request(Arc::new(Request)));}
            let f=Fake{calls:Mutex::new(Vec::new()),refuse:stop,changed:false,ineligible:false,cancel_at:"",token:token.clone()};
            let result=observe_return_reporting(&f,&target(),&token,Observation::eligible,None,||f.call("hide"),|event|{
                let bytes=return_diagnostic_output(event).unwrap();let lines:Vec<_>=bytes.split(|b|*b==b'\n').filter(|b|!b.is_empty()).collect();assert_eq!(lines.len(),expected_lines,"{case}");
                assert!(!String::from_utf8(bytes).unwrap().contains("session_check_return_watch_reason"));Ok(())
            });
            assert_eq!(result.is_ok(),case=="success");assert_eq!(reads.load(Ordering::SeqCst),probes);assert_eq!(clocks.load(Ordering::SeqCst),if case=="deadline"{1}else{probes});
        }
    }
    #[test]fn cached_watch_reason_output_keeps_old_records_exact_and_exhaustively_bounds_all_variants(){
        use crate::auto_paste::{CachedWatchReason::*,ValidityFailure::*};use ReturnStage::*;
        for stage in [EntryCancel,BeginReturn,PreHideCancel,Hide,PreRestoreCancel,Restore,Released,PreObserveCancel,Observe,PostObserveCancel,Eligibility,Identity,ObservedNoSend]{
            for outcome in ["cancelled","gui_failed","refused","observed_no_send"]{for reason in [WatchMissing,WatchNotReady,WatchInvalid,WatchStopped,PolicyInvalid,DiagnosticUnavailable]{
                for failure in [None,Some(CancelRequested),Some(DeadlineElapsed),Some(TargetInvalid)]{
                    let mut event=ReturnDiagnostic{schema:1,kind:"session_check_return_diagnostic",stage,outcome,validity_failure:failure,watch_reason:None};
                    let old=return_diagnostic_output(&event).unwrap();event.watch_reason=Some(reason);let bytes=return_diagnostic_output(&event).unwrap();
                    assert!(bytes.starts_with(&old),"old records changed");assert!(bytes.len()<=512);assert!(bytes.split_inclusive(|b|*b==b'\n').all(|line|line.len()<=256));
                    if failure!=Some(TargetInvalid){assert_eq!(bytes,old);}else{
                        let line=&bytes[old.len()..];let value:serde_json::Value=serde_json::from_slice(line).unwrap();let mut keys:Vec<_>=value.as_object().unwrap().keys().map(String::as_str).collect();keys.sort();assert_eq!(keys,vec!["kind","reason","schema","stage"]);assert_eq!(value["reason"],serde_json::to_value(reason).unwrap());
                    }
                }
            }}
        }
    }
    #[test]fn session_check_return_diagnostic_schema_is_bounded_and_contains_no_identity(){
        use ReturnStage::*;
        for stage in [EntryCancel,BeginReturn,PreHideCancel,Hide,PreRestoreCancel,Restore,Released,PreObserveCancel,Observe,PostObserveCancel,Eligibility,Identity,ObservedNoSend]{
            for outcome in ["cancelled","gui_failed","refused","observed_no_send"]{
                let bytes=return_diagnostic_line(&ReturnDiagnostic{schema:1,kind:"session_check_return_diagnostic",stage,outcome,validity_failure:None,watch_reason:None}).unwrap();
                assert!(bytes.len()<=256);let value:serde_json::Value=serde_json::from_slice(&bytes).unwrap();
                assert_eq!(value.as_object().unwrap().len(),4);assert!(value["stage"].is_string());assert_eq!(value["outcome"],outcome);
                for field in ["target","window","focus","pid","tid","created","control","text","title","runtime_id","authorizes_paste"]{assert!(value.get(field).is_none(),"unexpected private field: {field}");}
            }
        }
    }
    #[test]fn session_check_validity_detail_is_bounded_private_and_absent_without_check_failure(){
        use crate::auto_paste::ValidityFailure::*;
        for stage in [ReturnStage::EntryCancel,ReturnStage::PreHideCancel,ReturnStage::PreRestoreCancel,ReturnStage::PreObserveCancel,ReturnStage::PostObserveCancel]{
            for failure in [CancelRequested,DeadlineElapsed,TargetInvalid]{
                let event=ReturnDiagnostic{schema:1,kind:"session_check_return_diagnostic",stage,outcome:"refused",validity_failure:Some(failure),watch_reason:None};
                let bytes=return_diagnostic_output(&event).unwrap();assert!(bytes.len()<=512&&bytes.ends_with(b"\n"));
                let lines:Vec<_>=bytes.split(|b|*b==b'\n').filter(|b|!b.is_empty()).collect();assert_eq!(lines.len(),2);
                for line in &lines{assert!(line.len()+1<=256);let value:serde_json::Value=serde_json::from_slice(line).unwrap();assert_eq!(value.as_object().unwrap().len(),4);for field in ["target","window","focus","pid","tid","created","control","text","title","runtime_id","authorizes_paste"]{assert!(value.get(field).is_none());}}
                let detail:serde_json::Value=serde_json::from_slice(lines[1]).unwrap();let mut keys:Vec<_>=detail.as_object().unwrap().keys().map(String::as_str).collect();keys.sort();assert_eq!(keys,vec!["first_failed_check","kind","schema","stage"]);assert_eq!(detail["schema"],1);
            }
        }
        for outcome in ["refused","observed_no_send"]{let event=ReturnDiagnostic{schema:1,kind:"session_check_return_diagnostic",stage:ReturnStage::BeginReturn,outcome,validity_failure:None,watch_reason:None};assert_eq!(return_diagnostic_output(&event).unwrap(),return_diagnostic_line(&event).unwrap());}
    }
    #[test]fn session_check_return_diagnostic_does_not_add_clock_or_target_probes(){
        use std::sync::atomic::AtomicUsize;
        struct Clock{at:Instant,reads:Arc<AtomicUsize>}
        impl crate::auto_paste::Clock for Clock{fn now(&self)->Instant{self.reads.fetch_add(1,Ordering::SeqCst);self.at}}
        struct Validity{invalid_on:usize,reads:Arc<AtomicUsize>}
        impl crate::auto_paste::TargetValidity for Validity{fn valid(&self)->bool{self.reads.fetch_add(1,Ordering::SeqCst)+1<self.invalid_on}}
        for (invalid_on,stage,outcome,calls,probes) in [
            (1,ReturnStage::EntryCancel,"cancelled",0,1),
            (2,ReturnStage::PreHideCancel,"gui_failed",1,2),
            (3,ReturnStage::PreRestoreCancel,"refused",2,3),
            (4,ReturnStage::PreObserveCancel,"cancelled",4,4),
            (5,ReturnStage::PostObserveCancel,"cancelled",5,5),
            (6,ReturnStage::ObservedNoSend,"observed_no_send",5,5),
        ]{
            let at=Instant::now();let clock_reads=Arc::new(AtomicUsize::new(0));let target_reads=Arc::new(AtomicUsize::new(0));
            let token=Arc::new(Cancellation::with_test_clock(at+Duration::from_secs(5),Arc::new(Clock{at,reads:clock_reads.clone()})));
            assert!(token.bind_target(Arc::new(Validity{invalid_on,reads:target_reads.clone()})));
            let f=Fake{calls:Mutex::new(Vec::new()),refuse:"",changed:false,ineligible:false,cancel_at:"",token:token.clone()};
            let mut reports=Vec::new();let result=observe_return_reporting(&f,&target(),&token,Observation::eligible,None,||f.call("hide"),|event|{reports.push((event.stage,event.outcome));Ok(())});
            assert_eq!(reports,vec![(stage,outcome)]);assert_eq!(result.as_ref().map(|_|"observed_no_send").unwrap_or_else(|e|*e),outcome);
            assert_eq!(f.calls.lock().unwrap().len(),calls);assert_eq!(clock_reads.load(Ordering::SeqCst),probes);assert_eq!(target_reads.load(Ordering::SeqCst),probes);
        }
    }
    #[test]fn session_check_state_consumes_once_and_cannot_revive(){let mut s=State::new();s.reserve("arm",None).unwrap();assert!(s.reserve("arm",None).is_err());s.phase("armed");s.reserve("capture",None).unwrap();assert!(s.reserve("capture",None).is_err());s.session=Some("current".into());s.phase("panel_ready");assert!(s.reserve("return",Some("old")).is_err());s.reserve("return",Some("current")).unwrap();assert!(s.reserve("return",Some("current")).is_err());s.finish("refused");s.finish("cancelled");assert_eq!(s.outcome,Some("refused"));assert!(s.reserve("arm",None).is_err());}
    #[test]fn session_check_late_phase_update_cannot_revive_a_closing_lease(){let mut s=State::new();s.finish("cancelled");s.phase("armed");assert_eq!(s.phase,"closing");s.phase("closed");s.phase("panel_ready");assert_eq!(s.phase,"closed");}
    #[test]fn session_check_late_ready_cannot_rearm_a_consumed_return(){let mut s=State::new();s.session=Some("current".into());s.phase("panel_ready");s.reserve("return",Some("current")).unwrap();s.phase("panel_ready");assert_eq!(s.phase,"returning");assert!(s.reserve("return",Some("current")).is_err());}
    #[test]fn session_check_return_deadline_never_outlives_the_round(){let now=Instant::now();assert_eq!(return_deadline(110,Duration::from_secs(100),now),now+Duration::from_secs(3));assert_eq!(return_deadline(101,Duration::from_millis(100900),now),now+Duration::from_millis(100));assert_eq!(return_deadline(99,Duration::from_secs(100),now),now);}
    #[test]fn session_check_private_requests_reject_host_commands_and_unknown_fields(){
        assert!(request(&serde_json::json!({"schema":1,"action":"status"})).is_ok());
        for name in ["copy_clip_text","set_capture_enabled","request_auto_paste_v1","apply_excluded_apps","manage_history"]{assert!(request(&serde_json::json!({"schema":1,"action":name})).is_err());}
        assert!(request(&serde_json::json!({"schema":1,"action":"status","extra":true})).is_err());assert!(request(&serde_json::json!({"schema":true,"action":"status"})).is_err());assert!(request(&serde_json::json!({"schema":1,"action":"return","generation":"g","session_id":"s"})).is_err());
    }
    fn assembly_allowed(source:&str)->bool{
        let code=source.split("#[cfg(test)]").next().unwrap().chars().filter(|c|!c.is_whitespace()).collect::<String>();
        code.contains(".invoke_handler(tauri::generate_handler![session_check_v1,focus_evidence_v1])")&&code.contains("PanelHost::new(app.handle().clone(),true,false)")
            &&!["HostRuntime", "NativePorts", "CapturePipeline", "Store::", "PasteWrite", "Coordinator::", "GetClipboardSequenceNumber", "SendInput", "auto_paste::send(", "copy_clip_text", "set_capture_enabled", "request_auto_paste_v1"].iter().any(|s|code.contains(s))
    }
    #[test]fn session_check_actual_private_assembly_excludes_host_and_write_handlers(){
        let source=include_str!("session_check.rs").split("#[cfg(test)]").next().unwrap().chars().filter(|c|!c.is_whitespace()).collect::<String>();assert!(assembly_allowed(&source));
        for (before,after) in [("generate_handler![session_check_v1,focus_evidence_v1]","generate_handler![session_check_v1,focus_evidence_v1,crate::commands::copy_clip_text]"),("letgrant=ifletSome(p)=&permission","let runtime=crate::host::HostRuntime::start();letgrant=ifletSome(p)=&permission"),("PanelHost::new(app.handle().clone(),true,false)","PanelHost::new(app.handle().clone(),true,true)")]{assert!(source.contains(before));assert!(!assembly_allowed(&source.replace(before,after)),"bad assembly accepted");}
        let private_grant=include_str!("session_check/grant.rs");for name in ["HostRuntime","CapturePipeline","Store::","SendInput","GetClipboard"]{assert!(!private_grant.contains(name));}
    }
}

#[cfg(test)]mod evidence_regressions {
    use super::*;
    struct Refused;
    impl ReadOnlySession for Refused {fn begin_return(&self)->bool{false}fn restore(&self,_:&Target,_:&Cancellation)->bool{panic!("refused")}fn released(&self,_:&Cancellation)->bool{panic!("refused")}fn observe(&self,_:&Target,_:&Cancellation)->Option<Observation>{panic!("refused")}}
    #[test]fn focus_panel_policy_refusal_preserves_recorded_evidence(){
        let mut owner=crate::focus_evidence::tests::synthetic_owner();let cancel=Cancellation::new(Instant::now()+Duration::from_secs(1));
        let result=evidence_return(&Refused,&crate::focus_evidence::tests::synthetic_target(),&cancel,&mut owner,||true,||true);
        assert_eq!(result.unwrap_err(),"refused");owner.close(Instant::now()+Duration::from_secs(1));assert_eq!(owner.evidence.result,"recorded");
    }
}

#[cfg(test)]mod evidence_lifetime_regressions {
    use super::*;
    #[test]fn focus_instance_mismatch_invalidates_on_finalization_including_cancel_timeout(){
        for reason in ["return","cancel","timeout"]{let mut owner=crate::focus_evidence::tests::synthetic_owner();check_evidence_binding(Some(&mut owner),||false);close_evidence(&mut owner,Instant::now()+Duration::from_secs(1),||false);assert_eq!(owner.evidence.result,"unknown","{reason}");}
    }
}

#[cfg(test)]mod evidence_close_race {
    use super::*;
    #[test]fn focus_monitor_freshness_at_real_close_and_final_status_preserves_cleanup_and_sticky_unknown(){
        for boundary in ["healthy","before_close","after_close","final_status"]{
            let(p,args,_,ready,mut snapshot)=crate::focus_evidence::permission::child_tests::fixture();let generation=ready["generation"].as_str().unwrap();p.ready(&args,generation).unwrap();
            let path=args.grant_file.with_file_name("FOCUS-EVIDENCE-MONITOR.json");let mut owner=crate::focus_evidence::tests::synthetic_owner();let mut calls=0;
            close_evidence(&mut owner,Instant::now()+Duration::from_secs(1),||{
                calls+=1;
                if (boundary=="before_close"&&calls==1)||(boundary=="after_close"&&calls==2){snapshot["sequence"]=serde_json::json!(2);snapshot["updated_ms"]=serde_json::json!(crate::focus_evidence::monitor::now_ms().unwrap()-4000);std::fs::write(&path,serde_json::to_vec(&snapshot).unwrap()).unwrap();}
                p.evidence_healthy(&args,generation)
            });
            assert_eq!(calls,2);assert_eq!(owner.cleanup.terminal,"closed_confirmed");assert!(owner.cleanup.owned_resources_closed);assert_eq!(owner.cleanup.subscription_cleanup,"confirmed");
            if boundary=="final_status"{snapshot["sequence"]=serde_json::json!(2);snapshot["updated_ms"]=serde_json::json!(crate::focus_evidence::monitor::now_ms().unwrap()-4000);std::fs::write(&path,serde_json::to_vec(&snapshot).unwrap()).unwrap();}
            std::fs::write(args.grant_file.with_file_name("FOCUS-EVIDENCE-CLOSED.json"),b"{}").unwrap();
            let cleanup=owner.cleanup.clone();invalidate_monitor_evidence(&mut owner.evidence,p.evidence_healthy(&args,generation));
            assert_eq!(owner.evidence.result,if boundary=="healthy"{"recorded"}else{"unknown"},"{boundary}");assert_eq!(owner.cleanup,cleanup);
            snapshot["sequence"]=serde_json::json!(3);snapshot["updated_ms"]=serde_json::json!(crate::focus_evidence::monitor::now_ms().unwrap());std::fs::write(&path,serde_json::to_vec(&snapshot).unwrap()).unwrap();
            assert_eq!(p.evidence_healthy(&args,generation),boundary=="healthy","late heartbeat revived {boundary}");
        }
    }
    #[test]fn focus_instance_lost_during_close_invalidates_final_snapshot(){let mut owner=crate::focus_evidence::tests::synthetic_owner();let mut calls=0;close_evidence(&mut owner,Instant::now()+Duration::from_secs(1),||{calls+=1;calls==1});assert_eq!(calls,2);assert_eq!(owner.evidence.result,"unknown");assert_eq!(owner.cleanup.terminal,"closed_confirmed");}
    #[test]fn focus_monitor_failure_during_cleanup_and_after_close_invalidates_evidence_only(){
        let monitor=crate::focus_evidence::monitor::Monitor::synthetic();let mut owner=crate::focus_evidence::tests::synthetic_owner();let mut calls=0;
        close_evidence(&mut owner,Instant::now()+Duration::from_secs(1),||{calls+=1;if calls==2{monitor.fail();}!monitor.requested()});
        assert_eq!(owner.evidence.result,"unknown");assert_eq!(owner.cleanup.terminal,"closed_confirmed");assert!(owner.cleanup.owned_resources_closed);assert_eq!(owner.cleanup.subscription_cleanup,"confirmed");
        let mut completed=crate::focus_evidence::tests::synthetic_owner();completed.close(Instant::now()+Duration::from_secs(1));let cleanup=completed.cleanup.clone();assert_eq!(completed.evidence.result,"recorded");invalidate_monitor_evidence(&mut completed.evidence,false);assert_eq!(completed.evidence.result,"unknown");assert_eq!(completed.cleanup,cleanup);
    }
}

#[cfg(test)]mod evidence_wiring_guard {
    #[test]fn focus_controller_uses_instance_probe_in_wait_return_and_finalization(){
        let source=include_str!("session_check.rs").split("#[cfg(test)]").next().unwrap();
        assert_eq!(source.matches("session.binding_valid()").count(),1,"old policy probe is allowed only before initial prepare");
        for code in ["while self.alive(){", "Instance::capture(&session.bound.target)", "evidence_return(session.as_ref()", "close_evidence(owner,deadline", "instance.as_ref().is_some_and(crate::focus_evidence::instance::Instance::valid)"]{assert!(source.contains(code),"{code}");}
    }
}

#[cfg(test)]mod activation_reservation_tests {
    use super::*;
    #[test]fn focus_only_first_successful_arm_reservation_activates_operation(){
        let mut state=State::new();let calls=std::cell::Cell::new(0);
        assert!(state.reserve_with_activation("status",None,||panic!("status must not activate")).is_err());
        state.reserve_with_activation("arm",None,||{calls.set(calls.get()+1);Ok(())}).unwrap();
        assert!(state.reserve_with_activation("arm",None,||panic!("duplicate must not reset")).is_err());
        state.phase("armed");state.reserve_with_activation("capture",None,||panic!("capture must not reset")).unwrap();
        state.phase("panel_ready");state.session=Some("current".into());state.reserve_with_activation("return",Some("current"),||panic!("return must not reset")).unwrap();
        assert_eq!(calls.get(),1);
    }
    #[test]fn focus_expired_activation_closes_instead_of_enqueuing_hotkey_work(){
        let mut state=State::new();assert_eq!(state.reserve_with_activation("arm",None,||Err("preparation_expired")),Err("preparation_expired"));
        assert_eq!(state.phase,"closing");assert_eq!(state.outcome,Some("timeout"));
        assert!(state.reserve_with_activation("arm",None,||panic!("closed activation must not retry")).is_err());
    }
}
