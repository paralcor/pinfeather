//! One operation authority; platform and history IO run outside the state lock.
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
use std::time::{Duration, Instant};
pub use crate::native_ime_gate::Source as ImeSource;
use crate::native_ime_contract::Stage as ImeStage;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub window: usize, pub focus: usize, pub pid: u32, pub tid: u32,
    pub created: u64, pub control: Vec<i32>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all="snake_case")]
pub enum Ime { Idle, Composing, Unknown }
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub target: Target, pub normal: bool, pub same_desktop: bool,
    pub editable_edge: bool, pub ime: Ime, pub watch_valid: bool,
}
impl Observation {
    // The initial Win32 sample identifies a possible origin. Only the subsequent
    // UIA sample can supply the composition evidence needed for desktop input.
    pub(crate) fn desktop_origin_candidate(&self) -> bool {
        self.normal && self.same_desktop && self.watch_valid && self.ime != Ime::Composing
            && self.target.window != 0 && self.target.focus != 0 && self.target.pid != 0
            && self.target.tid != 0 && self.target.created != 0
    }

    pub(crate) fn desktop_eligible(&self) -> bool {
        self.desktop_origin_candidate() && self.ime == Ime::Idle
    }

    pub fn eligible(&self) -> bool {
        self.target_eligible() && self.ime == Ime::Idle
    }
    pub(crate) fn target_eligible(&self)->bool {
        self.normal && self.same_desktop && self.editable_edge
            && self.watch_valid && self.target.window != 0 && self.target.focus != 0
            && self.target.pid != 0 && self.target.tid != 0 && self.target.created != 0
            && !self.target.control.is_empty()
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt { pub operation: u64, pub owner: usize, pub sequence: u32, pub marker: [u8;28] }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ReceiptCheck { Match, Changed, Unknown }
#[derive(Clone, Debug, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all="snake_case")]
pub enum ClipboardFact { NotWritten, Written, Changed, Unknown }
#[derive(Clone, Debug, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all="snake_case")]
pub enum InputFact { NotSent, Zero, Complete, Partial, Unknown }
#[derive(Clone, Debug, serde::Serialize)]
pub struct Snapshot {
    pub revision: String, pub enabled: bool, pub eligible: bool,
    pub session_id: Option<String>, pub request_id: Option<String>, pub clip_id: Option<String>,
    pub operation_id: Option<String>, pub phase: String,
    pub clipboard: ClipboardFact, pub input: InputFact, pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editor_result: Option<EditorResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unresolved_editor: Option<bool>,
}

impl Snapshot {
    pub(crate) fn can_copy_after_failure(&self) -> bool {
        self.phase == "terminal" && self.clipboard == ClipboardFact::NotWritten
            && self.input == InputFact::NotSent
            && (self.editor_result == Some(EditorResult::Refused)
                || matches!(self.reason.as_deref(),
                    Some("busy" | "permission_unknown" | "write_not_executed" | "timeout" | "target_changed")))
    }
}
mod desktop;
pub(crate) mod editor;
pub use editor::EditorResult;
pub(crate) use editor::EditorTarget;
#[derive(serde::Serialize)]
struct AttemptDiagnostic {
    schema:u8,kind:&'static str,stage:&'static str,
    clipboard:ClipboardFact,input:InputFact,reason:Option<&'static str>,
}
impl AttemptDiagnostic {
    fn line(&self)->Option<Vec<u8>>{
        let mut bytes=serde_json::to_vec(self).ok()?;
        if bytes.len()>=512{return None;}
        bytes.push(b'\n');Some(bytes)
    }
    fn write_stderr(&self){
        use std::io::Write;
        if let Some(bytes)=self.line(){let _=std::io::stderr().lock().write_all(&bytes);}
    }
}
pub trait Clock:Send+Sync {fn now(&self)->Instant;}
struct RealClock;impl Clock for RealClock{fn now(&self)->Instant{Instant::now()}}
/// Only cached sticky state: this may run under state or clipboard locks.
pub trait TargetValidity:Send+Sync {
    fn valid(&self)->bool;
    /// Only a freshly armed origin watch reports 1. A detected event retires it permanently.
    fn desktop_ime_epoch(&self) -> Option<u32> { None }
    /// One cached evaluation; bool-only targets cannot supply an exact watch reason.
    fn cached_validity(&self)->TargetValidityResult{TargetValidityResult{valid:self.valid(),watch_reason:None}}
}
#[derive(Clone,Copy,Debug,PartialEq,Eq,serde::Serialize)]
#[serde(rename_all="snake_case")]
pub enum CachedWatchReason {WatchMissing,WatchNotReady,WatchInvalid,WatchStopped,PolicyInvalid,DiagnosticUnavailable}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct TargetValidityResult {pub(crate) valid:bool,pub(crate) watch_reason:Option<CachedWatchReason>}
/// Optional private source; implementations must use cached state or nonblocking kernel checks.
pub(crate) trait CancellationRequest:Send+Sync {fn requested(&self)->bool;}
#[derive(Clone,Copy,Debug,PartialEq,Eq,serde::Serialize)]
#[serde(rename_all="snake_case")]
pub(crate) enum ValidityFailure {CancelRequested,DeadlineElapsed,TargetInvalid}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) struct ValidityCheckFailure {pub(crate) check:ValidityFailure,pub(crate) watch_reason:Option<CachedWatchReason>}
pub struct Cancellation { cleaning_failed: AtomicBool, desktop_stage: std::sync::atomic::AtomicU8, cancelled: AtomicBool, deadline: Instant, clock:Arc<dyn Clock>, target:std::sync::OnceLock<Arc<dyn TargetValidity>>, request:std::sync::OnceLock<Arc<dyn CancellationRequest>>, ime:std::sync::OnceLock<Arc<crate::native_ime_gate::ImePermit>> }
impl Cancellation {
    // Keep the classified pre-write failure on this operation only. Neither
    // the clipboard fact nor the event payload carries the cleaning input.
    pub(crate) fn mark_cleaning_failure(&self) { self.cleaning_failed.store(true, Ordering::Release); }
    fn cleaning_failed(&self) -> bool { self.cleaning_failed.load(Ordering::Acquire) }
    pub fn new(deadline: Instant) -> Self { Self {cleaning_failed:Default::default(),desktop_stage:Default::default(),cancelled:AtomicBool::new(false),deadline,clock:Arc::new(RealClock),target:std::sync::OnceLock::new(),request:std::sync::OnceLock::new(),ime:std::sync::OnceLock::new()} }
    #[cfg(test)]
    pub(crate) fn with_test_clock(deadline:Instant,clock:Arc<dyn Clock>)->Self{Self{cleaning_failed:Default::default(),desktop_stage:Default::default(),cancelled:AtomicBool::new(false),deadline,clock,target:std::sync::OnceLock::new(),request:std::sync::OnceLock::new(),ime:std::sync::OnceLock::new()}}
    pub fn valid(&self) -> bool { self.check_validity().is_ok() }
    pub(crate) fn write_valid(&self)->bool {
        self.valid() && match self.desktop_stage.load(Ordering::Acquire) {
            desktop::COPY => true,
            desktop::WRITE => self.target.get().and_then(|target| target.desktop_ime_epoch()) == Some(1),
            _ => self.ime.get().is_some_and(|ime|ime.write_valid()),
        }
    }
    pub(crate) fn bind_ime(&self,ime:Arc<crate::native_ime_gate::ImePermit>)->bool{self.ime.set(ime).is_ok()}
    fn consume_ime_send(&self)->bool{self.valid()&&self.ime.get().is_some_and(|ime|ime.consume_send())}
    pub(crate) fn check_validity(&self)->Result<(),ValidityFailure>{
        self.check_validity_using(|target|TargetValidityResult{valid:target.valid(),watch_reason:None}).map_err(|failure|failure.check)
    }
    pub(crate) fn check_cached_validity(&self)->Result<(),ValidityCheckFailure>{
        self.check_validity_using(|target|target.cached_validity())
    }
    fn check_validity_using(&self,evaluate:impl FnOnce(&dyn TargetValidity)->TargetValidityResult)->Result<(),ValidityCheckFailure>{
        let failure=|check|ValidityCheckFailure{check,watch_reason:None};
        if self.cancelled.load(Ordering::Acquire){return Err(failure(ValidityFailure::CancelRequested));}
        if self.request.get().is_some_and(|source|source.requested()){self.cancel();return Err(failure(ValidityFailure::CancelRequested));}
        if self.clock.now()>=self.deadline{return Err(failure(ValidityFailure::DeadlineElapsed));}
        if self.ime.get().is_some_and(|ime|!ime.valid()){self.cancel();return Err(failure(ValidityFailure::CancelRequested));}
        if let Some(target)=self.target.get().filter(|_| self.desktop_stage.load(Ordering::Acquire) != desktop::COPY){
            if matches!(self.desktop_stage.load(Ordering::Acquire), desktop::VERIFY | desktop::WRITE)
                && target.desktop_ime_epoch() != Some(1) {
                return Err(failure(ValidityFailure::TargetInvalid));
            }
            let result=evaluate(target.as_ref());
            if !result.valid{return Err(ValidityCheckFailure{check:ValidityFailure::TargetInvalid,watch_reason:result.watch_reason});}
        }
        Ok(())
    }
    pub fn bind_target(&self,target:Arc<dyn TargetValidity>)->bool{self.target.set(target).is_ok()}
    pub(crate) fn bind_request(&self,source:Arc<dyn CancellationRequest>)->bool{self.request.set(source).is_ok()}
    pub fn cancel(&self) { self.cancelled.store(true,Ordering::Release); }
    pub fn deadline(&self) -> Instant { self.deadline }
    pub(crate) fn diagnostic_state(&self)->(bool,bool){(self.cancelled.load(Ordering::Acquire),self.clock.now()>=self.deadline)}
}
/// An implementation must keep the internal-copy lease until this value drops.
pub trait PasteWrite: Send {
    fn write(&mut self, clip: &str, baseline: u32, cancel: Arc<Cancellation>) -> Result<Receipt, ClipboardFact>;
    fn matches(&mut self, receipt: &Receipt) -> ReceiptCheck;
}
pub trait Ports: Send + Sync {
    fn ime_admission(&self,_target:&Target,_subject:u128,_deadline:Instant)->Option<crate::native_ime_gate::Admission>{
        #[cfg(test)]{crate::native_ime_gate::Admission::test(&self.ime_source(),_target,_subject,_deadline)}
        #[cfg(not(test))]{None}
    }
    // Existing memory-writer fixtures provide a synthetic source, never a live adapter.
    #[cfg(test)]
    fn ime_source(&self)->ImeSource{ImeSource::unavailable()}
    fn sequence(&self) -> Option<u32>;
    fn writer(&self) -> Option<Box<dyn PasteWrite>>;
    fn observe(&self, target: &Target, cancel: &Cancellation) -> Option<Observation>;
    fn hide(&self, session: &str, cancel: &Cancellation) -> bool;
    /// At most one activation request; verify actual focus within 300ms.
    fn restore(&self, target: &Target, cancel: &Cancellation) -> bool;
    /// All modifiers and trigger keys, bounded by 500ms and the common deadline.
    fn released(&self, cancel: &Cancellation) -> bool;
    fn hide_copied(&self, session: &str, cancel: &Cancellation) -> bool { self.hide(session, cancel) }
    fn ready_to_send(&self, target: &Target, cancel: &Cancellation) -> bool;
    fn send(&self) -> u32;
}
enum BoundTarget {
    Copy,
    Desktop(Target),
    Native(Target),
    Editor,
}
struct State { snapshot: Snapshot, target: Option<BoundTarget>, cancel: Option<Arc<Cancellation>>, stopping: bool, disabled: bool, uncertain_editor_receipt: Option<Snapshot>, last_terminal: Option<Snapshot>, revision: u64, retired_requests: std::collections::HashSet<String> }
pub struct Coordinator { state: Mutex<State>, send_gate: Mutex<()>, clock:Arc<dyn Clock> }
pub struct Operation {target:Target,cancel:Arc<Cancellation>,operation:Option<String>,session:String,clip:String,baseline:Option<u32>}
impl Coordinator {
    pub fn new(enabled: bool) -> Self {
        Self::with_clock(enabled,Arc::new(RealClock))
    }
    pub fn with_clock(enabled:bool,clock:Arc<dyn Clock>)->Self {
        Self {state:Mutex::new(State {snapshot: Snapshot {revision:"0".into(),enabled,eligible:false,session_id:None,request_id:None,clip_id:None,operation_id:None,phase:"idle".into(),clipboard:ClipboardFact::NotWritten,input:InputFact::NotSent,reason:None,editor_result:None,unresolved_editor:None},target:None,cancel:None,stopping:false,disabled:false,uncertain_editor_receipt:None,last_terminal:None,revision:0,retired_requests:Default::default()}),send_gate:Mutex::new(()),clock}
    }
    pub fn snapshot(&self) -> Snapshot {self.state.lock().unwrap_or_else(|e|e.into_inner()).snapshot.clone()}
    pub(crate) fn editor_request(&self, request: &Request) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.snapshot.session_id.as_ref() == Some(&request.session_id) &&
            (matches!(state.target, Some(BoundTarget::Editor)) ||
                (state.snapshot.editor_result.is_some() && !matches!(state.target, Some(BoundTarget::Copy))))) ||
            state.uncertain_editor_receipt.as_ref().is_some_and(|s| s.session_id.as_ref() == Some(&request.session_id) &&
                s.request_id.as_ref() == Some(&request.request_id) && s.clip_id.as_ref() == Some(&request.clip_id))
    }
    pub(crate) fn latest_receipt_or_snapshot(&self) -> Snapshot {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut snapshot = state.last_terminal.as_ref().unwrap_or(&state.snapshot).clone();
        if state.uncertain_editor_receipt.is_some() && snapshot.editor_result.is_none() {
            snapshot.unresolved_editor = Some(true);
        }
        snapshot.revision.clone_from(&state.snapshot.revision);
        snapshot
    }
    pub(crate) fn unknown_editor_receipt(&self) -> Option<Snapshot> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut receipt = state.uncertain_editor_receipt.clone()?;
        receipt.revision.clone_from(&state.snapshot.revision);
        Some(receipt)
    }
    pub fn running_valid(&self,session:&str)->bool{let s=self.state.lock().unwrap_or_else(|e|e.into_inner());!s.stopping&&s.snapshot.session_id.as_deref()==Some(session)&&s.snapshot.phase=="running"&&s.cancel.as_ref().is_some_and(|c|c.valid())}
    pub fn bind(&self, session: &str, observation: Option<Observation>) {
        drop(self.bind_deferred(session,observation));
    }
    pub(crate) fn bind_deferred(&self, session: &str, observation: Option<Observation>)->Option<Arc<Cancellation>> {
        let target = observation.filter(Observation::eligible).map(|o| BoundTarget::Native(o.target));
        self.bind_target(session, target).0
    }
    pub(crate) fn bind_editor(&self, session: &str) -> bool {
        self.bind_target(session, Some(BoundTarget::Editor)).1
    }
    #[cfg(all(test, feature = "test-fixtures"))]
    pub(crate) fn bind_editor_fixture(&self, session: &str) {
        self.bind_editor(session);
    }
    fn bind_target(&self, session: &str, target: Option<BoundTarget>) -> (Option<Arc<Cancellation>>, bool) {
        let _send=self.send_gate.lock().unwrap_or_else(|e|e.into_inner());
        let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());
        // A copy-only session uses panel state and leaves the uncertain editor receipt readable.
        if s.uncertain_editor_receipt.is_some() && matches!(&target, Some(BoundTarget::Editor)) {
            return (None, false);
        }
        let retired=s.cancel.take();if let Some(c)=&retired{c.cancel();}
        let available = target.is_some();
        let copy = target.is_none() || matches!(target, Some(BoundTarget::Desktop(_)));
        let eligible=s.snapshot.enabled && !s.stopping && !s.disabled && available;
        s.target = if eligible { target } else if copy && s.snapshot.enabled && !s.stopping { Some(BoundTarget::Copy) } else { None };
        s.snapshot.session_id=Some(session.into());s.snapshot.eligible=eligible;
        s.retired_requests.clear();
        s.snapshot.request_id=None;s.snapshot.clip_id=None;s.snapshot.operation_id=None;
        s.snapshot.phase="bound".into();s.snapshot.clipboard=ClipboardFact::NotWritten;s.snapshot.input=InputFact::NotSent;s.snapshot.editor_result=None;
        s.snapshot.reason=if s.disabled{Some("input_state_unknown".into())}else{(!eligible).then(||"permission_unknown".into())};s.bump();
        drop(s);drop(_send);(retired, eligible)
    }
    pub fn cancel(&self) {
        let _send=self.send_gate.lock().unwrap_or_else(|e|e.into_inner());
        let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());
        let retired=s.cancel.take();if let Some(c)=&retired{c.cancel();}s.snapshot.eligible=false;s.target=None;
        // Clearing the old binding does not change an already terminal unknown receipt.
        if s.snapshot.editor_result != Some(EditorResult::Unknown) { s.bump(); }
        drop(s);drop(_send);drop(retired);
    }
    pub fn cancel_session(&self,session:&str)->bool{
        let _send=self.send_gate.lock().unwrap_or_else(|e|e.into_inner());let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());
        if s.snapshot.session_id.as_deref()!=Some(session){return false;}
        let retired=s.cancel.take();if let Some(c)=&retired{c.cancel();}s.snapshot.eligible=false;s.target=None;s.bump();
        drop(s);drop(_send);drop(retired);true
    }
    pub fn seal(&self) {let _send=self.send_gate.lock().unwrap_or_else(|e|e.into_inner());let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());let retired=s.cancel.take();if let Some(c)=&retired{c.cancel();}s.stopping=true;s.snapshot.eligible=false;s.target=None;s.bump();drop(s);drop(_send);drop(retired);}
    pub fn execute(&self, session: &str, request: &str, clip: &str, ports: &dyn Ports) -> Snapshot {
        let Some(operation)=self.admit(session,request,clip,ports.sequence()) else{return self.snapshot();};
        self.run(operation,ports)
    }
    pub fn admit(&self,session:&str,request:&str,clip:&str,baseline:Option<u32>)->Option<Operation> {
        let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());
        let Some(BoundTarget::Native(target)) = &s.target else { return None; };
        let target = target.clone();
        let (cancel, operation) = self.begin_attempt(&mut s, session, request, clip, false)?;
        Some(Operation{target,cancel,operation:Some(operation),session:session.into(),clip:clip.into(),baseline})
    }
    fn begin_attempt(&self, s: &mut State, session: &str, request: &str, clip: &str, allow_copy: bool) -> Option<(Arc<Cancellation>, String)> {
        if s.snapshot.session_id.as_deref()!=Some(session) || (!allow_copy && (!s.snapshot.eligible || s.disabled)) || s.stopping || s.snapshot.operation_id.is_some(){return None;}
        let cancel=Arc::new(Cancellation{cleaning_failed:Default::default(),desktop_stage:Default::default(),cancelled:AtomicBool::new(false),deadline:self.clock.now()+Duration::from_secs(3),clock:self.clock.clone(),target:std::sync::OnceLock::new(),request:std::sync::OnceLock::new(),ime:std::sync::OnceLock::new()});
        s.cancel=Some(cancel.clone());s.snapshot.eligible=false;s.snapshot.phase="running".into();
        s.snapshot.request_id=Some(request.into());s.snapshot.clip_id=Some(clip.into());
        let operation = uuid::Uuid::new_v4().simple().to_string();
        s.snapshot.operation_id=Some(operation.clone());s.snapshot.reason=None;s.bump();
        Some((cancel, operation))
    }
    pub fn run(&self,operation:Operation,ports:&dyn Ports)->Snapshot {
        self.run_with_diagnostic(operation,ports,AttemptDiagnostic::write_stderr)
    }
    fn run_with_diagnostic(&self,operation:Operation,ports:&dyn Ports,emit:impl FnOnce(&AttemptDiagnostic))->Snapshot {
        let Operation{target,cancel,operation,session,clip,baseline}=operation;
        let mut clipboard=ClipboardFact::NotWritten;let mut input=InputFact::NotSent;
        let mut stage="entry";
        let result=std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(), &'static str> {
            if !cancel.valid(){return Err("cancelled");}
            stage="clipboard_baseline";
            let baseline=baseline.filter(|s|*s!=0).ok_or("clipboard_changed")?;
            stage="ime_source";
            let subject=operation.as_deref().and_then(|id|uuid::Uuid::parse_str(id).ok()).map(|id|id.as_u128()).ok_or("permission_unknown")?;
            let admission=ports.ime_admission(&target,subject,cancel.deadline()).ok_or("permission_unknown")?;
            stage="writer_acquire";
            let mut writer=ports.writer().ok_or("busy")?;
            stage="hide";
            if !ports.hide(&session,&cancel){return Err("cancelled");}
            stage="restore";
            if !cancel.valid() || !ports.restore(&target,&cancel){return Err("target_changed");}
            stage="key_release";
            if !cancel.valid() || !ports.released(&cancel){return Err("timeout");}
            // Returning first makes the native observation fresh before clipboard mutation.
            stage="initial_observation";
            let before=ports.observe(&target,&cancel).ok_or("permission_unknown")?;
            if !before.target_eligible() || before.target!=target{return Err("target_changed");}
            if !cancel.valid(){return Err("cancelled");}
            let mut ime=admission.returned(&before).ok_or("permission_unknown")?;
            let _before=ime.qualify(ImeStage::PreWrite,before).ok_or("target_changed")?;
            if !cancel.bind_ime(ime.permit().ok_or("permission_unknown")?){return Err("permission_unknown");}
            if !cancel.valid(){return Err("cancelled");}
            stage="write";
            let receipt=writer.write(&clip,baseline,cancel.clone()).map_err(|fact|{
                clipboard=fact.clone();
                if fact==ClipboardFact::NotWritten && cancel.cleaning_failed() { "cleaning_failed" }
                else if !cancel.valid(){"cancelled"}
                else{match fact{ClipboardFact::Changed=>"clipboard_changed",ClipboardFact::Unknown=>"write_result_unknown",_=>"write_not_executed"}}
            })?;
            clipboard=ClipboardFact::Written;
            stage="after_write";
            if !cancel.valid(){return Err("cancelled");}
            stage="initial_receipt";
            match writer.matches(&receipt){ReceiptCheck::Match=>{},ReceiptCheck::Changed=>{clipboard=ClipboardFact::Changed;return Err("clipboard_changed");},ReceiptCheck::Unknown=>{clipboard=ClipboardFact::Unknown;return Err("clipboard_check_unknown");}}
            stage="final_observation";
            let final_observation=ports.observe(&target,&cancel).ok_or("permission_unknown")?;
            if !final_observation.target_eligible() || final_observation.target!=target{return Err("target_changed");}
            let _final_observation=ime.qualify(ImeStage::Final,final_observation).ok_or("target_changed")?;
            stage="final_receipt";
            match writer.matches(&receipt){ReceiptCheck::Match=>{},ReceiptCheck::Changed=>{clipboard=ClipboardFact::Changed;return Err("clipboard_changed");},ReceiptCheck::Unknown=>{clipboard=ClipboardFact::Unknown;return Err("clipboard_check_unknown");}}
            stage="ready_to_send";
            if !ports.ready_to_send(&target,&cancel){return Err("target_changed");}
            // Seal and send share a short gate. No observation or clipboard IO while held.
            stage="send_gate";
            let _send=self.send_gate.lock().unwrap_or_else(|e|e.into_inner());
            if !cancel.valid()||!ime.consume_send()||!cancel.consume_ime_send(){return Err("cancelled");}
            stage="input_dispatch";
            input=match ports.send(){0=>InputFact::Zero,4=>InputFact::Complete,_=>InputFact::Partial};
            Ok(())
        }));
        let result=match result{Ok(result)=>result,Err(_)=>{input=InputFact::Unknown;Err("input_result_unknown")}};
        // Local attempt facts only; diagnostics never grant authority or revive a session.
        let diagnostic=AttemptDiagnostic{schema:1,kind:"auto_paste_attempt_result",stage,clipboard:clipboard.clone(),input:input.clone(),reason:result.as_ref().err().copied()};
        let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());
        if matches!(input,InputFact::Partial|InputFact::Unknown){s.disabled=true;s.snapshot.eligible=false;s.snapshot.reason=Some("input_state_unknown".into());}
        let retired=if s.snapshot.operation_id==operation {
            let retired=s.cancel.take();
            s.snapshot.clipboard=clipboard;s.snapshot.input=input;s.snapshot.phase="terminal".into();
            s.snapshot.reason=result.err().map(str::to_owned);s.bump();retired
        }else{None};
        let snapshot=s.snapshot.clone();drop(s);
        drop(retired);
        emit(&diagnostic);snapshot
    }
}
impl State {fn bump(&mut self){self.revision+=1;self.snapshot.revision=self.revision.to_string();}}
/// Shared by the real same-EXE observer and synthetic process tests.
pub trait ObservationProcess<T=Observation>:Send {
    fn wait(&mut self,deadline:Instant)->bool;
    fn terminate(&mut self);
    fn reap(&mut self,deadline:Instant)->bool;
    fn response(&mut self)->Option<T>;
}
pub struct ObserverSupervisor<T=Observation> {process:Option<Box<dyn ObservationProcess<T>>>,disabled:bool,last_outcome:&'static str}
impl<T> ObserverSupervisor<T> {
    pub const fn new()->Self{Self{process:None,disabled:false,last_outcome:"idle"}}
    pub fn disabled(&self)->bool{self.disabled}
    pub(crate) fn last_outcome(&self)->&'static str{self.last_outcome}
    pub fn observe(&mut self,factory:impl FnOnce()->Option<Box<dyn ObservationProcess<T>>>,deadline:Instant)->Option<T>{
        if self.disabled{self.last_outcome="disabled";return None;}
        if self.process.is_some(){self.last_outcome="busy";return None;}
        if Instant::now()>=deadline{self.last_outcome="deadline";return None;}
        self.last_outcome="spawn_failed";
        self.process=factory();let process=self.process.as_mut()?;
        let exited=process.wait(deadline.min(Instant::now()+Duration::from_millis(600)));
        if !exited{process.terminate();}
        if !process.reap(deadline){self.disabled=true;self.last_outcome="unreaped";return None;}
        let mut process=self.process.take()?;
        if exited{let result=process.response();self.last_outcome=if result.is_some(){"observed"}else{"response_none"};result}else{self.last_outcome="timed_out";None}
    }
    pub fn cleanup(&mut self,deadline:Instant)->bool{
        if let Some(process)=&mut self.process{process.terminate();if !process.reap(deadline){self.disabled=true;return false;}self.process=None;}true
    }
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {pub session_id:String,pub request_id:String,pub clip_id:String}
pub fn parse_request(value:&serde_json::Value)->crate::contracts::ContractResult<Request>{
    let request:Request=serde_json::from_value(value.clone()).map_err(|_|crate::contracts::ContractError::invalid_input("invalid auto paste request"))?;
    crate::contracts::parse_panel_session(&serde_json::json!({"session_id":request.session_id}))?;
    crate::contracts::parse_copy_clip_text_request(&serde_json::json!({"request_id":request.request_id,"clip_id":request.clip_id}))?;
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]fn native_ime_unarmed_token_is_not_clipboard_permission(){
        let token=Cancellation::new(Instant::now()+Duration::from_secs(3));
        assert!(token.valid(),"prewrite cancellation checks must remain usable before arming");
        assert!(!token.write_valid(),"a live cancellation token alone must not authorize mutation");
    }
    use std::sync::atomic::{AtomicU32,AtomicUsize};
    #[test]fn cached_watch_reason_cancellation_preserves_all_gates_and_ordinary_bool_path(){
        struct ProbeClock{at:Instant,reads:Arc<AtomicUsize>}
        impl Clock for ProbeClock{fn now(&self)->Instant{self.reads.fetch_add(1,Ordering::SeqCst);self.at}}
        struct Request{value:bool,reads:Arc<AtomicUsize>}
        impl CancellationRequest for Request{fn requested(&self)->bool{self.reads.fetch_add(1,Ordering::SeqCst);self.value}}
        struct Cached{value:bool,reads:Arc<AtomicUsize>,details:Arc<AtomicUsize>}
        impl TargetValidity for Cached{
            fn valid(&self)->bool{self.reads.fetch_add(1,Ordering::SeqCst);self.value}
            fn cached_validity(&self)->TargetValidityResult{self.details.fetch_add(1,Ordering::SeqCst);TargetValidityResult{valid:self.valid(),watch_reason:Some(CachedWatchReason::PolicyInvalid)}}
        }
        for (flag,request,expired,bound,value,expected,requests,clocks,targets) in [
            (true,Some(true),true,true,false,Some(ValidityFailure::CancelRequested),0,0,0),
            (false,Some(true),true,true,false,Some(ValidityFailure::CancelRequested),1,0,0),
            (false,Some(false),true,true,false,Some(ValidityFailure::DeadlineElapsed),1,1,0),
            (false,None,true,true,false,Some(ValidityFailure::DeadlineElapsed),0,1,0),
            (false,Some(false),false,true,false,Some(ValidityFailure::TargetInvalid),1,1,1),
            (false,None,false,true,false,Some(ValidityFailure::TargetInvalid),0,1,1),
            (false,None,false,true,true,None,0,1,1),
            (false,None,false,false,false,None,0,1,0),
        ]{
            for rich in [false,true]{
                let at=Instant::now();let request_reads=Arc::new(AtomicUsize::new(0));let clock_reads=Arc::new(AtomicUsize::new(0));let target_reads=Arc::new(AtomicUsize::new(0));let details=Arc::new(AtomicUsize::new(0));
                let token=Cancellation::with_test_clock(at+Duration::from_secs(1),Arc::new(ProbeClock{at:if expired{at+Duration::from_secs(2)}else{at},reads:clock_reads.clone()}));
                if let Some(value)=request{assert!(token.bind_request(Arc::new(Request{value,reads:request_reads.clone()})));}
                if bound{assert!(token.bind_target(Arc::new(Cached{value,reads:target_reads.clone(),details:details.clone()})));}if flag{token.cancel();}
                if rich{
                    let result=token.check_cached_validity();assert_eq!(result.as_ref().err().map(|f|f.check),expected);
                    assert_eq!(result.err().and_then(|f|f.watch_reason),if expected==Some(ValidityFailure::TargetInvalid){Some(CachedWatchReason::PolicyInvalid)}else{None});
                }else{assert_eq!(token.valid(),expected.is_none());}
                assert_eq!(request_reads.load(Ordering::SeqCst),requests);assert_eq!(clock_reads.load(Ordering::SeqCst),clocks);assert_eq!(target_reads.load(Ordering::SeqCst),targets);assert_eq!(details.load(Ordering::SeqCst),if rich{targets}else{0});
            }
        }
    }
    #[test]fn cached_watch_reason_bool_only_default_evaluates_exactly_once_without_reason(){
        struct BoolOnly(AtomicUsize,bool);impl TargetValidity for BoolOnly{fn valid(&self)->bool{self.0.fetch_add(1,Ordering::SeqCst);self.1}}
        for valid in [false,true]{let target=BoolOnly(AtomicUsize::new(0),valid);assert_eq!(target.cached_validity(),TargetValidityResult{valid,watch_reason:None});assert_eq!(target.0.load(Ordering::SeqCst),1);}
    }
    #[test]fn cancellation_checked_result_and_boolean_preserve_short_circuit_order(){
        struct ProbeClock{at:Instant,reads:Arc<AtomicUsize>}
        impl Clock for ProbeClock{fn now(&self)->Instant{self.reads.fetch_add(1,Ordering::SeqCst);self.at}}
        struct ProbeTarget{value:bool,reads:Arc<AtomicUsize>}
        impl TargetValidity for ProbeTarget{fn valid(&self)->bool{self.reads.fetch_add(1,Ordering::SeqCst);self.value}}
        for (requested,expired,bound,target_valid,expected,clocks,targets) in [
            (true,true,true,false,Err(ValidityFailure::CancelRequested),0,0),
            (false,true,true,false,Err(ValidityFailure::DeadlineElapsed),1,0),
            (false,false,true,false,Err(ValidityFailure::TargetInvalid),1,1),
            (false,false,true,true,Ok(()),1,1),
            (false,false,false,false,Ok(()),1,0),
        ]{
            for checked in [true,false]{
                let at=Instant::now();let clock_reads=Arc::new(AtomicUsize::new(0));let target_reads=Arc::new(AtomicUsize::new(0));
                let sampled=if expired{at+Duration::from_secs(2)}else{at};
                let token=Cancellation::with_test_clock(at+Duration::from_secs(1),Arc::new(ProbeClock{at:sampled,reads:clock_reads.clone()}));
                if bound{assert!(token.bind_target(Arc::new(ProbeTarget{value:target_valid,reads:target_reads.clone()})));}if requested{token.cancel();}
                if checked{assert_eq!(token.check_validity(),expected);}else{assert_eq!(token.valid(),expected.is_ok());}
                assert_eq!(clock_reads.load(Ordering::SeqCst),clocks);assert_eq!(target_reads.load(Ordering::SeqCst),targets);
            }
        }
    }
    #[test]fn auto_paste_v1_shared_request_contract_and_default_snapshot(){let fixture:serde_json::Value=serde_json::from_str(include_str!("../../tests/fixtures/contracts/auto_paste_v1.json")).unwrap();for c in fixture["requests"].as_array().unwrap(){assert_eq!(parse_request(&c["value"]).is_ok(),c["valid"].as_bool().unwrap());}assert_eq!(serde_json::to_value(Coordinator::new(false).snapshot()).unwrap(),fixture["default"]);}
    fn observation() -> Observation { Observation {target:Target{window:1,focus:2,pid:3,tid:4,created:5,control:vec![1]},normal:true,same_desktop:true,editable_edge:true,ime:Ime::Idle,watch_valid:true} }
    #[test] fn unknown_and_composing_never_qualify() {for ime in [Ime::Unknown,Ime::Composing]{let mut o=observation();o.ime=ime;assert!(!o.eligible());assert!(!o.desktop_eligible());}}
    #[test] fn permission_and_observer_failure_never_qualify() {let mut o=observation();o.normal=false;assert!(!o.eligible());o.normal=true;o.watch_valid=false;assert!(!o.eligible());}
    #[test] fn cancelled_session_cannot_regain_old_target() {let c=Coordinator::new(true);c.bind("a",Some(observation()));assert!(c.snapshot().eligible);c.cancel();assert!(!c.snapshot().eligible);}
    struct Time {base:Instant,ms:AtomicUsize}
    impl Clock for Time{fn now(&self)->Instant{self.base+Duration::from_millis(self.ms.load(Ordering::SeqCst) as u64)}}
    #[test]fn auto_paste_cancel_diagnostic_does_not_recheck_target(){
        struct TargetChecks(Arc<AtomicUsize>);impl TargetValidity for TargetChecks{fn valid(&self)->bool{self.0.fetch_add(1,Ordering::SeqCst);true}}
        let clock=Arc::new(Time{base:Instant::now(),ms:AtomicUsize::new(0)});let checks=Arc::new(AtomicUsize::new(0));
        let token=Cancellation{cleaning_failed:Default::default(),desktop_stage:Default::default(),cancelled:AtomicBool::new(false),deadline:clock.base+Duration::from_secs(3),clock:clock.clone(),target:std::sync::OnceLock::new(),request:std::sync::OnceLock::new(),ime:std::sync::OnceLock::new()};
        assert!(token.bind_target(Arc::new(TargetChecks(checks.clone()))));assert_eq!(token.diagnostic_state(),(false,false));token.cancel();assert_eq!(token.diagnostic_state(),(true,false));
        clock.ms.store(3000,Ordering::SeqCst);assert_eq!(token.diagnostic_state(),(true,true));assert_eq!(checks.load(Ordering::SeqCst),0);
    }
    struct Effects {sequence:AtomicU32,writes:AtomicUsize,sends:AtomicUsize,observes:AtomicUsize,checks:AtomicUsize,unknown_check:AtomicUsize,change_before:AtomicBool,count:u32,hook:Box<dyn Fn(&str)+Send+Sync>}
    impl Effects{fn at(&self,stage:&str){(self.hook)(stage);}}
    struct Fake {e:Arc<Effects>,observation:Observation,final_observation:Option<Observation>,source:ImeSource}
    struct Writer(Arc<Effects>);
    impl PasteWrite for Writer {
        fn write(&mut self,clip:&str,baseline:u32,cancel:Arc<Cancellation>)->Result<Receipt,ClipboardFact>{
            assert_eq!(clip,"1");self.0.at("before_empty");if self.0.change_before.swap(false,Ordering::SeqCst){self.0.sequence.store(11,Ordering::SeqCst);}
            if !cancel.valid(){return Err(ClipboardFact::NotWritten);}
            if self.0.sequence.load(Ordering::SeqCst)!=baseline{return Err(ClipboardFact::Changed);}
            self.0.writes.fetch_add(1,Ordering::SeqCst);self.0.sequence.store(20,Ordering::SeqCst);self.0.at("after_write");
            Ok(Receipt{operation:1,owner:9,sequence:20,marker:[1;28]})
        }
        fn matches(&mut self,_:&Receipt)->ReceiptCheck{let check=self.0.checks.fetch_add(1,Ordering::SeqCst)+1;if self.0.unknown_check.load(Ordering::SeqCst)==check{return ReceiptCheck::Unknown;}if self.0.sequence.load(Ordering::SeqCst)==20{ReceiptCheck::Match}else{ReceiptCheck::Changed}}
    }
    impl Ports for Fake {
        fn ime_admission(&self,target:&Target,subject:u128,deadline:Instant)->Option<crate::native_ime_gate::Admission>{crate::native_ime_gate::Admission::test(&self.source,target,subject,deadline)}
        fn sequence(&self)->Option<u32>{Some(self.e.sequence.load(Ordering::SeqCst))}
        fn writer(&self)->Option<Box<dyn PasteWrite>>{Some(Box::new(Writer(self.e.clone())))}
        fn observe(&self,_:&Target,_:&Cancellation)->Option<Observation>{let index=self.e.observes.fetch_add(1,Ordering::SeqCst);self.e.at(if index==0{"before_observation"}else{"final_observation"});let o=if index==0{&self.observation}else{self.final_observation.as_ref().unwrap_or(&self.observation)}.clone();test_ime(&self.source,o.ime);Some(o)}
        fn hide(&self,_:&str,cancel:&Cancellation)->bool{self.e.at("hide");cancel.valid()}
        fn restore(&self,_:&Target,cancel:&Cancellation)->bool{self.e.at("restore");cancel.valid()}
        fn released(&self,cancel:&Cancellation)->bool{self.e.at("released");cancel.valid()}
        fn ready_to_send(&self,_:&Target,cancel:&Cancellation)->bool{self.e.at("ready");let valid=cancel.valid();self.e.at("ready_checked");valid}
        fn send(&self)->u32{self.e.at("send");self.e.sends.fetch_add(1,Ordering::SeqCst);self.e.count}
    }
    fn test_ime(source:&ImeSource,ime:Ime){source.set_composition(match ime{Ime::Idle=>crate::native_ime_contract::Composition::NoComposition,Ime::Composing=>crate::native_ime_contract::Composition::Composing,Ime::Unknown=>crate::native_ime_contract::Composition::Unknown});}
    fn fake(count:u32,hook:impl Fn(&str)+Send+Sync+'static)->Fake{Fake{e:Arc::new(Effects{sequence:AtomicU32::new(10),writes:AtomicUsize::new(0),sends:AtomicUsize::new(0),observes:AtomicUsize::new(0),checks:AtomicUsize::new(0),unknown_check:AtomicUsize::new(0),change_before:AtomicBool::new(false),count,hook:Box::new(hook)}),source:ImeSource::test_ready(observation().target),observation:observation(),final_observation:None}}
    fn desktop_run(coordinator: &Coordinator, ports: &Fake, list: bool) -> Snapshot {
        struct Watched;
        impl TargetValidity for Watched {
            fn valid(&self) -> bool { true }
            fn desktop_ime_epoch(&self) -> Option<u32> { Some(1) }
        }
        let attempt = coordinator.admit_desktop("a", "r", "1", ports.sequence(), list, Some(Arc::new(Watched))).unwrap();
        coordinator.run_desktop(attempt, ports)
    }
    fn desktop_fixture(count: u32) -> (Coordinator, Fake) {
        let mut ports = fake(count, |_| {});
        ports.observation.editable_edge = false;
        ports.observation.ime = Ime::Idle;
        ports.source = ImeSource::unavailable();
        let coordinator = Coordinator::new(true);
        coordinator.bind_desktop("a", &ports.observation);
        (coordinator, ports)
    }
    #[test]
    fn panel_revision_ime_change_back_to_idle_revokes_queued_write_and_final_send() {
        struct Epoch(Arc<AtomicU32>);
        impl TargetValidity for Epoch {
            fn valid(&self) -> bool { true }
            fn desktop_ime_epoch(&self) -> Option<u32> { Some(self.0.load(Ordering::Acquire)) }
        }
        for stage in ["before_empty", "after_write", "ready_checked"] {
            let epoch = Arc::new(AtomicU32::new(1));
            let events = epoch.clone();
            let ports = fake(4, move |current| {
                if current == stage {
                    events.fetch_add(2, Ordering::AcqRel); // observed composition start then end
                }
            });
            let coordinator = Coordinator::new(true);
            assert!(coordinator.bind_desktop("a", &ports.observation));
            let attempt = coordinator.admit_desktop("a", "r", "1", ports.sequence(), false,
                Some(Arc::new(Epoch(epoch)))).unwrap();
            let result = coordinator.run_desktop(attempt, &ports);
            assert_eq!(result.input, InputFact::NotSent);
            assert_eq!(ports.e.writes.load(Ordering::Acquire), usize::from(stage != "before_empty"));
            assert_eq!(ports.e.sends.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn desktop_candidate_without_ime_evidence_never_binds_or_dispatches() {
        let (coordinator, mut ports) = desktop_fixture(4);
        ports.observation.ime = Ime::Unknown;
        assert!(ports.observation.desktop_origin_candidate());
        let result = desktop_run(&coordinator, &ports, false);
        assert_eq!(result.clipboard, ClipboardFact::NotWritten);
        assert_eq!(result.input, InputFact::NotSent);
        assert_eq!(ports.e.writes.load(Ordering::SeqCst), 0);
        assert_eq!(ports.e.sends.load(Ordering::SeqCst), 0);
        assert!(!Coordinator::new(true).bind_desktop("b", &ports.observation));
    }
    #[test]
    fn panel_revision_unresolved_editor_does_not_mask_partial_or_unknown_dispatch() {
        for count in [1, 2, 3, 5] {
            let (coordinator, ports) = desktop_fixture(count);
            let mut old = coordinator.snapshot();
            old.phase = "terminal".into();
            old.eligible = false;
            old.editor_result = Some(EditorResult::Unknown);
            old.operation_id = Some("e".repeat(32));
            coordinator.state.lock().unwrap().uncertain_editor_receipt = Some(old.clone());
            let delivered = desktop_run(&coordinator, &ports, false);
            let main = coordinator.latest_receipt_or_snapshot();
            assert_eq!(main.operation_id, delivered.operation_id);
            assert_eq!(main.input, if count == 5 { InputFact::Unknown } else { InputFact::Partial });
            assert_eq!(main.unresolved_editor, Some(true));
            assert_eq!(coordinator.unknown_editor_receipt().unwrap().operation_id, old.operation_id);
            assert_eq!(coordinator.snapshot().unresolved_editor, None);
        }
    }

    #[test]
    fn desktop_dispatch_counts_and_partial_lockout() {
        for count in 0..=4 {
            let (coordinator, ports) = desktop_fixture(count);
            let result = desktop_run(&coordinator, &ports, false);
            assert_eq!(result.clipboard, ClipboardFact::Written);
            assert_eq!(result.input, match count {
                0 => InputFact::Zero, 4 => InputFact::Complete, _ => InputFact::Partial,
            });
            coordinator.execute("a", "duplicate", "1", &ports);
            assert_eq!(ports.e.writes.load(Ordering::SeqCst), 1);
            assert_eq!(ports.e.sends.load(Ordering::SeqCst), 1);
            coordinator.bind("b", Some(observation()));
            assert_eq!(coordinator.snapshot().eligible, count == 0 || count == 4);
        }
    }
    #[test]
    fn desktop_unknown_dispatch_disables_the_next_attempt() {
        let (coordinator, mut ports) = desktop_fixture(4);
        ports.e = fake(4, |stage| { if stage == "send" { panic!("unknown dispatch"); } }).e;
        let result = desktop_run(&coordinator, &ports, false);
        assert_eq!(result.input, InputFact::Unknown);
        assert!(!coordinator.bind_desktop("b", &ports.observation));
    }
    #[test]
    fn desktop_changes_before_dispatch_block_all_input() {
        for field in 0..12 {
            let (coordinator, mut ports) = desktop_fixture(4);
            let mut changed = ports.observation.clone();
            match field {
                0 => changed.target.window += 1, 1 => changed.target.focus += 1,
                2 => changed.target.pid += 1, 3 => changed.target.tid += 1,
                4 => changed.target.created += 1, 5 => changed.normal = false,
                6 => changed.same_desktop = false, 7 => changed.watch_valid = false,
                8 => changed.target.control.clear(), 9 => changed.target.control.push(7),
                10 => changed.ime = Ime::Composing,
                _ => changed.ime = Ime::Unknown,
            }
            ports.final_observation = Some(changed);
            let result = desktop_run(&coordinator, &ports, false);
            assert_eq!(result.clipboard, ClipboardFact::Written);
            assert_eq!(ports.e.sends.load(Ordering::SeqCst), 0, "field {field}");
        }
    }
    #[test]
    fn desktop_list_target_loss_copies_once_and_never_sends() {
        for change_watch in [true, false] {
            let (coordinator, mut ports) = desktop_fixture(4);
            if change_watch {
                ports.observation.watch_valid = false;
            } else {
                ports.observation.target.focus += 1;
            }
            let result = desktop_run(&coordinator, &ports, true);
            assert_eq!(result.reason.as_deref(), Some("copied"));
            assert_eq!(ports.e.writes.load(Ordering::SeqCst), 1);
            assert_eq!(ports.e.sends.load(Ordering::SeqCst), 0);
        }
    }
    fn bound()->Coordinator{let c=Coordinator::new(true);c.bind("a",Some(observation()));c}
    #[test]fn native_ime_unavailable_blocks_the_real_coordinator_before_any_effect(){
        let c=bound();let mut f=fake(4,|_|{});f.source=ImeSource::unavailable();
        let result=c.execute("a","r","1",&f);assert_eq!(result.clipboard,ClipboardFact::NotWritten);assert_eq!(result.input,InputFact::NotSent);
        assert_eq!(f.e.writes.load(Ordering::Acquire),0);assert_eq!(f.e.sends.load(Ordering::Acquire),0);assert_eq!(f.e.observes.load(Ordering::Acquire),0);
    }
    #[test]fn native_ime_postwrite_dirty_preserves_written_fact_without_sending(){
        let cell=Arc::new(Mutex::new(None::<ImeSource>));let changed=cell.clone();
        let f=fake(4,move|stage|{if stage=="after_write"{changed.lock().unwrap().as_ref().unwrap().dirty();}});
        *cell.lock().unwrap()=Some(f.source.clone());let result=bound().execute("a","r","1",&f);
        assert_eq!(result.clipboard,ClipboardFact::Written);assert_eq!(result.input,InputFact::NotSent);assert_eq!(f.e.writes.load(Ordering::Acquire),1);assert_eq!(f.e.sends.load(Ordering::Acquire),0);
    }
    #[test]fn native_ime_send_gate_rechecks_after_an_earlier_successful_ready_check(){
        let(entered,ready)=std::sync::mpsc::sync_channel(1);let(release,go)=std::sync::mpsc::sync_channel(1);let go=Mutex::new(go);
        let f=Arc::new(fake(4,move|stage|{if stage=="ready_checked"{entered.send(()).unwrap();go.lock().unwrap().recv_timeout(Duration::from_secs(3)).unwrap();}}));
        let c=Arc::new(bound());let gate=c.send_gate.lock().unwrap();let owner=c.clone();let ports=f.clone();
        let task=std::thread::spawn(move||owner.execute("a","r","1",&*ports));
        ready.recv_timeout(Duration::from_secs(3)).unwrap();f.source.dirty();release.send(()).unwrap();drop(gate);
        let result=task.join().unwrap();assert_eq!(result.clipboard,ClipboardFact::Written);assert_eq!(result.input,InputFact::NotSent);assert_eq!(f.e.sends.load(Ordering::Acquire),0);
    }
    struct Returning<'a>{inner:&'a Fake,returned:AtomicBool,failure:u8}
    impl Ports for Returning<'_>{
        fn ime_admission(&self,t:&Target,s:u128,d:Instant)->Option<crate::native_ime_gate::Admission>{self.inner.ime_admission(t,s,d)}
        fn sequence(&self)->Option<u32>{self.inner.sequence()}
        fn writer(&self)->Option<Box<dyn PasteWrite>>{self.inner.writer()}
        fn hide(&self,s:&str,c:&Cancellation)->bool{self.inner.hide(s,c)&&self.failure!=1}
        fn restore(&self,t:&Target,c:&Cancellation)->bool{
            if !self.inner.restore(t,c)||self.failure==2{return false;}
            self.returned.store(true,Ordering::SeqCst);
            if self.failure==18{self.inner.e.sequence.store(30,Ordering::SeqCst);}true
        }
        fn released(&self,c:&Cancellation)->bool{self.inner.released(c)&&self.failure!=3}
        fn observe(&self,t:&Target,c:&Cancellation)->Option<Observation>{
            let mut o=self.inner.observe(t,c)?;
            if self.returned.load(Ordering::SeqCst){match self.failure{
                4=>o.ime=Ime::Composing,5=>o.ime=Ime::Unknown,6=>o.target.control=vec![7],
                7=>o.watch_valid=false,8=>o.normal=false,9=>o.same_desktop=false,10=>o.editable_edge=false,
                11=>return None,12=>o.target.pid+=1,13=>o.target.created+=1,14=>o.target.window+=1,
                15=>o.target.focus+=1,16=>o.target.tid+=1,17=>o.target.control.clear(),_=>{}
            }}test_ime(&self.inner.source,o.ime);Some(o)
        }
        fn ready_to_send(&self,t:&Target,c:&Cancellation)->bool{self.inner.ready_to_send(t,c)}
        fn send(&self)->u32{self.inner.send()}
    }
    #[test]fn auto_paste_prewrite_return_failures_preserve_clipboard(){
        for failure in 1..=3{let c=bound();let f=fake(4,|_|{});let ports=Returning{inner:&f,returned:AtomicBool::new(false),failure};
            let r=c.execute("a","r","1",&ports);assert_eq!(r.clipboard,ClipboardFact::NotWritten,"return failure {failure}");
            assert_eq!(r.input,InputFact::NotSent);assert_eq!(f.e.writes.load(Ordering::SeqCst),0);assert_eq!(f.e.sends.load(Ordering::SeqCst),0);assert_eq!(f.e.sequence.load(Ordering::SeqCst),10);
        }
    }
    #[test]fn auto_paste_prewrite_fresh_returned_observation_is_required(){
        for failure in 4..=17{let c=bound();let f=fake(4,|_|{});let ports=Returning{inner:&f,returned:AtomicBool::new(false),failure};
            let r=c.execute("a","r","1",&ports);assert_eq!(r.clipboard,ClipboardFact::NotWritten,"returned observation {failure}");
            assert_eq!(r.input,InputFact::NotSent);assert_eq!(f.e.writes.load(Ordering::SeqCst),0);assert_eq!(f.e.sends.load(Ordering::SeqCst),0);assert_eq!(f.e.sequence.load(Ordering::SeqCst),10);
        }
    }
    #[test]fn auto_paste_prewrite_cancel_shutdown_and_deadline_preserve_clipboard(){
        for stage in ["hide","restore","released","before_observation"]{for action in 0..3{
            let clock=Arc::new(Time{base:Instant::now(),ms:AtomicUsize::new(0)});let c=Arc::new(Coordinator::with_clock(true,clock.clone()));c.bind("a",Some(observation()));let owner=c.clone();
            let f=fake(4,move|at|if at==stage{match action{0=>owner.cancel(),1=>owner.seal(),_=>clock.ms.store(3000,Ordering::SeqCst)}});
            let r=c.execute("a","r","1",&f);assert_eq!(r.clipboard,ClipboardFact::NotWritten,"{stage} action {action}");assert_eq!(r.input,InputFact::NotSent);
            assert_eq!(f.e.writes.load(Ordering::SeqCst),0);assert_eq!(f.e.sends.load(Ordering::SeqCst),0);assert_eq!(f.e.sequence.load(Ordering::SeqCst),10);
        }}
    }
    #[test]fn auto_paste_prewrite_external_copy_during_restore_is_preserved(){
        let c=bound();let f=fake(4,|_|{});let ports=Returning{inner:&f,returned:AtomicBool::new(false),failure:18};
        let r=c.execute("a","r","1",&ports);assert_eq!(r.clipboard,ClipboardFact::Changed);assert_eq!(r.input,InputFact::NotSent);
        assert_eq!(f.e.writes.load(Ordering::SeqCst),0);assert_eq!(f.e.sends.load(Ordering::SeqCst),0);assert_eq!(f.e.sequence.load(Ordering::SeqCst),30);
    }
    fn diagnosed(c:&Coordinator,f:&Fake)->(Snapshot,serde_json::Value){
        let operation=c.admit("a","r","1",f.sequence()).unwrap();let mut line=None;
        let result=c.run_with_diagnostic(operation,f,|record|{
            assert!(c.state.try_lock().is_ok(),"diagnostic under state lock");
            assert!(!matches!(c.send_gate.try_lock(),Err(std::sync::TryLockError::WouldBlock)),"diagnostic under send gate");
            assert_eq!(c.snapshot().phase,"terminal","state must finish before diagnostic IO");
            line=Some(record.line().unwrap());
        });
        let line=line.expect("every admitted attempt reports its local outcome");assert!(line.len()<=512);assert_eq!(line.last(),Some(&b'\n'));
        let record:serde_json::Value=serde_json::from_slice(&line).unwrap();
        assert_eq!(record.as_object().unwrap().keys().map(String::as_str).collect::<Vec<_>>(),vec!["clipboard","input","kind","reason","schema","stage"]);
        assert_eq!(record["schema"],1);assert_eq!(record["kind"],"auto_paste_attempt_result");
        assert_eq!(record["clipboard"],serde_json::to_value(&result.clipboard).unwrap());
        assert_eq!(record["input"],serde_json::to_value(&result.input).unwrap());
        assert_eq!(record["reason"],serde_json::to_value(&result.reason).unwrap());(result,record)
    }
    #[test]fn auto_paste_diagnostic_distinguishes_prewrite_and_postwrite_stops_without_sending(){
        for (hook,stage,reason) in [("hide","hide","cancelled"),("restore","restore","target_changed"),("released","key_release","timeout"),("ready","ready_to_send","target_changed")]{
            let c=Arc::new(bound());let owner=c.clone();let f=fake(4,move|at|if at==hook{owner.cancel()});
            let(result,record)=diagnosed(&c,&f);assert_eq!(record["stage"],stage);assert_eq!(record["reason"],reason);
            assert_eq!(result.clipboard,if hook=="ready"{ClipboardFact::Written}else{ClipboardFact::NotWritten});assert_eq!(result.input,InputFact::NotSent);assert_eq!(f.e.sends.load(Ordering::SeqCst),0);
        }
        let c=bound();let mut f=fake(4,|_|{});let mut final_observation=observation();final_observation.ime=Ime::Unknown;f.final_observation=Some(final_observation);
        let(_,record)=diagnosed(&c,&f);assert_eq!(record["stage"],"final_observation");assert_eq!(f.e.sends.load(Ordering::SeqCst),0);
        let c=bound();let f=fake(4,|_|{});f.e.unknown_check.store(2,Ordering::SeqCst);
        let(_,record)=diagnosed(&c,&f);assert_eq!(record["stage"],"final_receipt");assert_eq!(record["clipboard"],"unknown");assert_eq!(f.e.sends.load(Ordering::SeqCst),0);
    }
    #[test]fn auto_paste_diagnostic_preserves_zero_complete_partial_and_unknown_dispatch(){
        for (count,input) in [(0,InputFact::Zero),(4,InputFact::Complete),(1,InputFact::Partial)]{
            let c=bound();let f=fake(count,|_|{});let(result,record)=diagnosed(&c,&f);
            assert_eq!(record["stage"],"input_dispatch");assert_eq!(result.input,input);assert_eq!(f.e.sends.load(Ordering::SeqCst),1);
        }
        let c=bound();let f=fake(4,|at|if at=="send"{panic!("synthetic dispatch panic")});let(result,record)=diagnosed(&c,&f);
        assert_eq!(record["stage"],"input_dispatch");assert_eq!(record["reason"],"input_result_unknown");assert_eq!(result.input,InputFact::Unknown);
    }
    #[test]fn auto_paste_diagnostic_suppresses_oversized_records(){
        const TOO_LONG:[u8;512]=[b'x';512];
        let record=AttemptDiagnostic{schema:1,kind:"auto_paste_attempt_result",stage:std::str::from_utf8(&TOO_LONG).unwrap(),clipboard:ClipboardFact::Written,input:InputFact::NotSent,reason:None};
        assert!(record.line().is_none());
    }
    #[test]fn auto_paste_unknown_receipt_at_either_check_never_sends_or_claims_changed(){
        for check in [1,2]{let c=bound();let f=fake(4,|_|{});f.e.unknown_check.store(check,Ordering::SeqCst);
            let result=c.execute("a","r","1",&f);assert_eq!(result.clipboard,ClipboardFact::Unknown);
            assert_eq!(result.reason.as_deref(),Some("clipboard_check_unknown"));assert_eq!(result.input,InputFact::NotSent);
            assert_eq!(f.e.checks.load(Ordering::SeqCst),check);assert_eq!(f.e.sends.load(Ordering::SeqCst),0);
        }
    }
    #[test]fn auto_paste_target_guard_is_sticky_and_cannot_be_replaced(){
        struct Valid(AtomicBool);impl TargetValidity for Valid{fn valid(&self)->bool{self.0.load(Ordering::Acquire)}}
        let target=Arc::new(Valid(AtomicBool::new(true)));let token=Cancellation::new(Instant::now()+Duration::from_secs(3));
        assert!(token.bind_target(target.clone()));assert!(token.valid());target.0.store(false,Ordering::Release);assert!(!token.valid());
        assert!(!token.bind_target(Arc::new(Valid(AtomicBool::new(true)))));assert!(!token.valid());
    }
    #[test]fn auto_paste_default_off_manual_and_old_sessions_have_no_side_effects(){
        let f=fake(4,|_|{});let off=Coordinator::new(false);off.bind("a",Some(observation()));off.execute("a","r","1",&f);
        let manual=Coordinator::new(true);manual.bind("a",None);manual.execute("a","r","1",&f);
        bound().execute("old","r","1",&f);assert_eq!(f.e.writes.load(Ordering::SeqCst),0);assert_eq!(f.e.sends.load(Ordering::SeqCst),0);
    }
    #[test]fn auto_paste_old_hide_cannot_cancel_current_session(){let c=bound();assert!(!c.cancel_session("old"));assert!(c.snapshot().eligible);let f=fake(4,|_|{});assert_eq!(c.execute("a","r","1",&f).input,InputFact::Complete);}
    #[test]fn auto_paste_duplicate_requests_write_and_send_at_most_once(){let c=bound();let f=fake(4,|_|{});let first=c.execute("a","r","1",&f);let second=c.execute("a","different","1",&f);assert_eq!(first.input,InputFact::Complete);assert_eq!(first.operation_id,second.operation_id);assert_eq!(f.e.writes.load(Ordering::SeqCst),1);assert_eq!(f.e.sends.load(Ordering::SeqCst),1);}
    #[test]fn auto_paste_changed_control_and_lost_watch_are_rejected_before_write(){for change in 0..3{let c=bound();let mut f=fake(4,|_|{});match change{0=>f.observation.target.focus=7,1=>f.observation.watch_valid=false,_=>f.observation.target.control=vec![7]};let result=c.execute("a","r","1",&f);assert_eq!(result.input,InputFact::NotSent);assert_eq!(f.e.writes.load(Ordering::SeqCst),0);}}
    #[test]fn auto_paste_final_target_permission_and_ime_are_rechecked_after_write(){for change in 0..8{let c=bound();let mut f=fake(4,|_|{});let mut final_observation=observation();match change{0=>final_observation.target.focus=7,1=>final_observation.target.window=7,2=>final_observation.target.created=7,3=>final_observation.target.control=vec![7],4=>final_observation.normal=false,5=>final_observation.ime=Ime::Unknown,6=>final_observation.ime=Ime::Composing,_=>final_observation.watch_valid=false};f.final_observation=Some(final_observation);let result=c.execute("a","r","1",&f);assert_eq!(result.clipboard,ClipboardFact::Written);assert_eq!(result.input,InputFact::NotSent);assert_eq!(f.e.writes.load(Ordering::SeqCst),1);assert_eq!(f.e.sends.load(Ordering::SeqCst),0);}}
    #[test]fn auto_paste_external_copy_before_empty_is_never_overwritten(){let c=bound();let f=fake(4,|_|{});f.e.change_before.store(true,Ordering::SeqCst);let result=c.execute("a","r","1",&f);assert_eq!(result.clipboard,ClipboardFact::Changed);assert_eq!(f.e.writes.load(Ordering::SeqCst),0);assert_eq!(f.e.sequence.load(Ordering::SeqCst),11);}
    #[test]fn auto_paste_external_copy_after_write_prevents_send(){
        let c=bound();let f=fake(4,|_|{});let operation=c.admit("a","r","1",Some(10)).unwrap();
        struct Changed<'a>(&'a Fake);impl Ports for Changed<'_>{
            fn ime_admission(&self,t:&Target,s:u128,d:Instant)->Option<crate::native_ime_gate::Admission>{self.0.ime_admission(t,s,d)}
            fn sequence(&self)->Option<u32>{self.0.sequence()}fn writer(&self)->Option<Box<dyn PasteWrite>>{struct W(Box<dyn PasteWrite>,Arc<Effects>);impl PasteWrite for W{fn write(&mut self,c:&str,b:u32,t:Arc<Cancellation>)->Result<Receipt,ClipboardFact>{let r=self.0.write(c,b,t);self.1.sequence.store(30,Ordering::SeqCst);r}fn matches(&mut self,r:&Receipt)->ReceiptCheck{self.0.matches(r)}}Some(Box::new(W(self.0.writer().unwrap(),self.0.e.clone())))}
            fn observe(&self,t:&Target,c:&Cancellation)->Option<Observation>{self.0.observe(t,c)}fn hide(&self,s:&str,c:&Cancellation)->bool{self.0.hide(s,c)}fn restore(&self,t:&Target,c:&Cancellation)->bool{self.0.restore(t,c)}fn released(&self,c:&Cancellation)->bool{self.0.released(c)}fn ready_to_send(&self,_:&Target,_:&Cancellation)->bool{panic!("changed clipboard must stop before dispatch")}fn send(&self)->u32{panic!()}}
        let result=c.run(operation,&Changed(&f));assert_eq!(result.clipboard,ClipboardFact::Changed);assert_eq!(f.e.sequence.load(Ordering::SeqCst),30);assert_eq!(f.e.sends.load(Ordering::SeqCst),0);
    }
    #[test]fn auto_paste_cancellation_and_shutdown_at_each_boundary_never_send(){for stage in ["before_empty","after_write","hide","restore","released","final_observation","ready"]{for shutdown in [false,true]{let c=Arc::new(bound());let owner=c.clone();let f=fake(4,move|at|{if at==stage{if shutdown{owner.seal()}else{owner.cancel()}}});let result=c.execute("a","r","1",&f);assert_eq!(result.input,InputFact::NotSent,"{stage}");assert_eq!(f.e.sends.load(Ordering::SeqCst),0);}}}
    #[test]fn auto_paste_common_deadline_uses_injected_clock_without_sleep(){for stage in ["before_empty","after_write","restore","final_observation","ready"]{let clock=Arc::new(Time{base:Instant::now(),ms:AtomicUsize::new(0)});let c=Coordinator::with_clock(true,clock.clone());c.bind("a",Some(observation()));let f=fake(4,move|at|if at==stage{clock.ms.store(3000,Ordering::SeqCst)});assert_eq!(c.execute("a","r","1",&f).input,InputFact::NotSent);assert_eq!(f.e.sends.load(Ordering::SeqCst),0);}}
    #[test]fn auto_paste_partial_input_disables_future_sessions_and_zero_does_not_retry(){for count in [0,2,4]{let c=bound();let f=fake(count,|_|{});let r=c.execute("a","r","1",&f);assert_eq!(r.input,match count{0=>InputFact::Zero,4=>InputFact::Complete,_=>InputFact::Partial});c.execute("a","r","1",&f);assert_eq!(f.e.sends.load(Ordering::SeqCst),1);c.bind("b",Some(observation()));assert_eq!(c.snapshot().eligible,count!=2);}}
    #[test]fn auto_paste_late_completion_cannot_revive_old_session_barrier(){let c=Arc::new(bound());let(entered,rx)=std::sync::mpsc::channel();let(release,go)=std::sync::mpsc::channel();let go=Mutex::new(go);let f=Arc::new(fake(4,move|stage|if stage=="after_write"{entered.send(()).unwrap();go.lock().unwrap().recv().unwrap();}));let owner=c.clone();let ports=f.clone();let task=std::thread::spawn(move||owner.execute("a","r","1",&*ports));rx.recv_timeout(Duration::from_secs(2)).unwrap();c.bind("b",Some(observation()));release.send(()).unwrap();task.join().unwrap();assert_eq!(c.snapshot().session_id.as_deref(),Some("b"));assert_eq!(f.e.sends.load(Ordering::SeqCst),0);}
    #[test]fn auto_paste_observer_outcomes_preserve_response_and_retained_ownership(){
        struct Process{exited:bool,reaped:Arc<AtomicBool>,value:bool,drops:Arc<AtomicUsize>,responses:Arc<AtomicUsize>}
        impl Drop for Process{fn drop(&mut self){self.drops.fetch_add(1,Ordering::SeqCst);}}
        impl ObservationProcess for Process{
            fn wait(&mut self,_:Instant)->bool{self.exited}fn terminate(&mut self){}
            fn reap(&mut self,_:Instant)->bool{self.reaped.load(Ordering::SeqCst)}
            fn response(&mut self)->Option<Observation>{self.responses.fetch_add(1,Ordering::SeqCst);self.value.then(observation)}
        }
        for (exited,value,outcome) in [(true,true,"observed"),(true,false,"response_none"),(false,true,"timed_out")]{
            let drops=Arc::new(AtomicUsize::new(0));let responses=Arc::new(AtomicUsize::new(0));let p=Process{exited,reaped:Arc::new(AtomicBool::new(true)),value,drops:drops.clone(),responses:responses.clone()};
            let mut s=ObserverSupervisor::new();let result=s.observe(||Some(Box::new(p)),Instant::now()+Duration::from_secs(3));
            assert_eq!(s.last_outcome(),outcome);assert_eq!(result.is_some(),exited&&value);assert_eq!(responses.load(Ordering::SeqCst),usize::from(exited));assert_eq!(drops.load(Ordering::SeqCst),1);
        }
        let mut s=ObserverSupervisor::new();assert!(s.observe(||None,Instant::now()+Duration::from_secs(1)).is_none());assert_eq!(s.last_outcome(),"spawn_failed");
        assert!(s.observe(||panic!("expired deadline must not spawn"),Instant::now()-Duration::from_secs(1)).is_none());assert_eq!(s.last_outcome(),"deadline");
        let drops=Arc::new(AtomicUsize::new(0));let reaped=Arc::new(AtomicBool::new(false));let responses=Arc::new(AtomicUsize::new(0));
        let p=Process{exited:false,reaped:reaped.clone(),value:true,drops:drops.clone(),responses};
        assert!(s.observe(||Some(Box::new(p)),Instant::now()+Duration::from_secs(1)).is_none());assert_eq!(s.last_outcome(),"unreaped");assert!(s.disabled());assert_eq!(drops.load(Ordering::SeqCst),0);
        assert!(s.observe(||panic!("must not replace retained child"),Instant::now()+Duration::from_secs(1)).is_none());assert_eq!(s.last_outcome(),"disabled");
        assert!(!s.cleanup(Instant::now()));reaped.store(true,Ordering::SeqCst);assert!(s.cleanup(Instant::now()));assert_eq!(drops.load(Ordering::SeqCst),1);
    }
    #[test]fn observer_hang_reap_failure_retains_resource_and_blocks_replacement(){
        struct Process{reap:Arc<AtomicBool>,terminated:Arc<AtomicUsize>}impl ObservationProcess for Process{fn wait(&mut self,_:Instant)->bool{false}fn terminate(&mut self){self.terminated.fetch_add(1,Ordering::SeqCst);}fn reap(&mut self,_:Instant)->bool{self.reap.load(Ordering::SeqCst)}fn response(&mut self)->Option<Observation>{panic!("timed out observations cannot be consumed")}}
        let reap=Arc::new(AtomicBool::new(false));let terminated=Arc::new(AtomicUsize::new(0));let mut supervisor=ObserverSupervisor::new();let deadline=Instant::now()+Duration::from_secs(3);
        assert!(supervisor.observe(||Some(Box::new(Process{reap:reap.clone(),terminated:terminated.clone()})),deadline).is_none());assert_eq!(terminated.load(Ordering::SeqCst),1);assert!(supervisor.disabled());assert!(supervisor.observe(||panic!("must not spawn replacement"),deadline).is_none());assert!(!supervisor.cleanup(deadline));reap.store(true,Ordering::SeqCst);assert!(supervisor.cleanup(deadline));assert!(supervisor.observe(||panic!("reaping cannot clear disable latch"),deadline).is_none());
    }
    #[test]fn observer_timeout_with_confirmed_reap_cannot_use_late_response(){struct P;impl ObservationProcess for P{fn wait(&mut self,_:Instant)->bool{false}fn terminate(&mut self){}fn reap(&mut self,_:Instant)->bool{true}fn response(&mut self)->Option<Observation>{panic!()}}let mut s=ObserverSupervisor::new();assert!(s.observe(||Some(Box::new(P)),Instant::now()+Duration::from_secs(1)).is_none());assert!(!s.disabled());assert!(s.cleanup(Instant::now()));}
}
