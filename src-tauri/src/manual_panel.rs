//! Session decisions shared by the real adapter and synthetic tests.
#[cfg(not(test))]
use std::io::Write;
use std::sync::{Mutex,Arc,Condvar,atomic::{AtomicBool,AtomicU8,AtomicU64,AtomicUsize,Ordering}};
use crate::contracts::{ContractError,ContractResult,ErrorCode,HotkeyBinding,HotkeySettingsSnapshot};
use crate::host::HostRuntime;
use crate::native_ime_gate::{Presentation,PresentPermit};
use crate::auto_paste::editor::broker::{EditorPairing, windows::{observe_editor, ObservedEditor, ReturnFailure}};
use crate::auto_paste::{
    editor::native::{self, ForegroundSample, NativeEditorTarget, CAPTURE_BUDGET},
    editor::pairing::Pair,
    EditorTarget,
};
use serde::Serialize;
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{GetForegroundWindow, IsWindow, IsWindowVisible, SetForegroundWindow, ShowWindow, SW_HIDE, SW_SHOWNOACTIVATE},
};
#[derive(Debug,Clone,Serialize)]
pub struct PanelSnapshot { pub revision:String,pub session_id:Option<String>,pub phase:String,pub hotkey:String,pub error:Option<String> }
#[derive(Clone,Copy,PartialEq,Eq)]
enum Phase { Hidden,Waiting,Presenting,Ready,Stopping,Unavailable }
type CopyForeground = Arc<dyn Fn() -> bool + Send + Sync>;
struct State { revision:u64,session:Option<String>,phase:Phase,hotkey:String,error:Option<String>,live:Arc<AtomicBool>,auto:Option<Arc<Presentation>>,editor:Option<ObservedEditor>,native:Option<Arc<NativeEditorTarget>>,copy_origin:Option<CopyForeground>,auto_hiding:Option<(String,u64)> }
enum NativePresentation {
    Ready(PanelSnapshot),
    Wait,
    Begin { live: Arc<AtomicBool>, target: Arc<NativeEditorTarget> },
}
pub trait PanelWindow: Send + Sync + Sized {
    // Execute visibility effects and their ownership checks on the window thread.
    // Synchronous callbacks on that thread may enter the session again.
    fn dispatch_effect(&self, effect: impl FnOnce(&Self) + Send + 'static) -> Result<(), String> {
        effect(self);
        Ok(())
    }
    fn run_effect<T: Send + 'static>(
        &self,
        effect: impl FnOnce(&Self) -> T + Send + 'static,
    ) -> Result<T, String> {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        self.dispatch_effect(move |window| { let _ = send.send(effect(window)); })?;
        receive.recv().map_err(|_| "快捷面板操作未完成。".into())
    }
    fn run_effect_until<T: Send + 'static>(
        &self,
        deadline: Instant,
        effect: impl FnOnce(&Self) -> T + Send + 'static,
    ) -> Result<T, String> {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        self.dispatch_effect(move |window| { let _ = send.send(effect(window)); })?;
        receive.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| "快捷面板操作未确认完成。".into())
    }
    fn hide(&self)->Result<(),String>;
    fn show(&self)->Result<(),String>;
    fn focus(&self)->Result<(),String>;
    fn focus_guarded(&self,live:&dyn Fn()->bool)->Result<(),String>{if !live(){return Err("presentation revoked".into());}self.focus()}
    fn show_without_activation(&self) -> Result<(), String> { self.show() }
    fn focus_from_origin(&self, live: &dyn Fn() -> bool, origin: &dyn Fn() -> bool) -> Result<(), String> {
        self.focus_guarded(&|| live() && origin())
    }
    fn publish(&self,snapshot:&PanelSnapshot)->Result<(),String>;
}
pub struct PanelSessions { state:Arc<Mutex<State>>,changed:Condvar,editor_trace:Option<EditorPanelTrace> }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditorPanelEvent {
    Bound,
    Ready,
    HideCommandReceived,
    HideCommandUnauthorized,
    HideCommandInvalid,
    HideSessionRejected,
    HidePanelNotReady,
    HideObservationMissing,
    HideObservationClaimed,
    ReturnVerificationScheduled,
    DismissedOnFocusLoss,
    DismissedOnWindowClose,
    DismissedProgrammatically,
    DismissedAfterCopy,
    Replaced,
    PresentationFailed,
    Stopping,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HideCause { Command, AfterCopy, FocusLoss, WindowClose, Programmatic }

#[derive(Default)]
struct EditorPanelTrace {
    emitted: AtomicU8,
    #[cfg(test)]
    recorded: Mutex<Vec<EditorPanelEvent>>,
}

impl EditorPanelTrace {
    fn record(&self, event: EditorPanelEvent) {
        const EVENT_LIMIT: u8 = 64;
        if self.emitted.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
            (count < EVENT_LIMIT).then(|| count + 1)
        }).is_err() { return; }
        #[cfg(test)]
        self.recorded.lock().unwrap_or_else(|error| error.into_inner()).push(event);
        #[cfg(not(test))]
        let _ = writeln!(std::io::stderr().lock(), "pinfeather editor panel v1: {event:?}");
    }
}

fn denied()->ContractError { ContractError::new(ErrorCode::PermissionUnknown,"panel session is not current and ready") }
impl PanelSessions {
    pub fn new(available:bool)->Self{Self{state:Arc::new(Mutex::new(State{revision:0,session:None,phase:if available{Phase::Hidden}else{Phase::Unavailable},hotkey:"not_started".into(),error:if available{None}else{Some("快捷面板创建失败，主窗口仍可使用。".into())},live:Arc::new(AtomicBool::new(false)),auto:None,editor:None,native:None,copy_origin:None,auto_hiding:None})),changed:Condvar::new(),editor_trace:None}}
    pub(crate) fn trace_editor(&self, event: EditorPanelEvent) {
        if let Some(trace) = &self.editor_trace { trace.record(event); }
    }
    pub fn snapshot(&self)->PanelSnapshot{self.state.lock().unwrap_or_else(|e|e.into_inner()).snapshot()}
    fn publish_current(state: &Mutex<State>, window: &impl PanelWindow, snapshot: &PanelSnapshot) -> Result<(), String> {
        let current = state.lock().unwrap_or_else(|e| e.into_inner()).revision.to_string() == snapshot.revision;
        if current { window.publish(snapshot)?; }
        Ok(())
    }
    fn post_snapshot(&self, window: &impl PanelWindow, snapshot: PanelSnapshot) {
        let state = self.state.clone();
        let _ = window.dispatch_effect(move |window| { let _ = Self::publish_current(&state, window, &snapshot); });
    }
    pub fn hotkey(&self,status:&str,error:Option<String>,window:&impl PanelWindow){let snapshot={let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());s.hotkey=status.into();s.error=error;s.revision+=1;s.snapshot()};self.post_snapshot(window,snapshot);}
    pub fn open(&self,window:&impl PanelWindow)->ContractResult<PanelSnapshot>{self.open_with(window,None,None,None)}
    pub(crate) fn open_auto(&self,window:&impl PanelWindow,auto:Arc<Presentation>)->ContractResult<PanelSnapshot>{self.open_with(window,Some(auto),None,None)}
    fn open_with(&self,window:&impl PanelWindow,auto:Option<Arc<Presentation>>,expected_revision:Option<u64>,editor:Option<ObservedEditor>)->ContractResult<PanelSnapshot>{
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.open_session(window, id, auto, expected_revision, editor, None, None, None, || true)
    }
    #[cfg(test)]
    fn open_guarded_copy(&self, window: &impl PanelWindow, revision: u64, deadline: Instant, origin: CopyForeground,
        dispatch: Option<(&DispatchGate, DispatchTicket)>) -> ContractResult<PanelSnapshot> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.open_session(window, id, None, Some(revision), None, None, Some((origin, deadline)), dispatch, || true)
    }
    #[cfg(test)]
    fn open_with_session_id(&self, window: &impl PanelWindow, id: String, revision: u64,
        native: Arc<NativeEditorTarget>, deadline: Instant) -> ContractResult<PanelSnapshot> {
        self.open_session(window, id, None, Some(revision), None, Some((native, deadline)), None, None, || true)
    }
    fn open_bound_desktop(&self, window: &impl PanelWindow, host: &crate::auto_paste_host::Host,
        generation: u64, revision: Option<u64>, target: Option<Arc<crate::platform::auto_paste::NativeSession>>,
        origin: Option<(CopyForeground, Instant)>, dispatch: Option<(&DispatchGate, DispatchTicket)>,
    ) -> ContractResult<PanelSnapshot> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let bind = host.prepare_desktop_binding(&id, generation, target);
        let result = self.open_session(window, id.clone(), None, revision, None, None, origin, dispatch, bind);
        if result.is_err() { host.cancel_session(&id); }
        result
    }
    fn open_bound_native(&self, window: &impl PanelWindow, host: &crate::auto_paste_host::Host,
        session: String, capture: CaptureVersion, target: Arc<NativeEditorTarget>,
        dispatch: Option<(&DispatchGate, DispatchTicket)>,
    ) -> ContractResult<PanelSnapshot> {
        let bind = host.prepare_editor_binding(&session, capture.host_generation, target.clone());
        let mut bound = false;
        let result = self.open_session(
            window, session.clone(), None, Some(capture.panel_revision), None,
            Some((target.clone(), capture.deadline)), None, dispatch, || { bound = bind(); bound },
        );
        if result.is_err() {
            if bound { host.cancel_session(&session); }
            target.revoke();
        }
        result
    }
    fn open_session(&self, window: &impl PanelWindow, id: String, auto: Option<Arc<Presentation>>,
        expected_revision: Option<u64>, editor: Option<ObservedEditor>, native: Option<(Arc<NativeEditorTarget>, Instant)>,
        copy_origin: Option<(CopyForeground, Instant)>, dispatch: Option<(&DispatchGate, DispatchTicket)>,
        bind: impl FnOnce() -> bool,
    ) -> ContractResult<PanelSnapshot> {
        let(snapshot,live,retired)={let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());
            if matches!(s.phase,Phase::Stopping|Phase::Unavailable)||expected_revision.is_some_and(|r|r!=s.revision){return Err(denied());}
            let deadline = native.as_ref().map(|(_, deadline)| *deadline)
                .or_else(|| copy_origin.as_ref().map(|(_, deadline)| *deadline));
            // Own the panel guard so an expired dispatch can release it with
            // the unused binding before notifying this same panel.
            let register = move || {
                if deadline.is_some_and(|deadline| Instant::now() >= deadline) { return Err(denied()); }
                if !bind() || auto.as_ref().is_some_and(|p|!p.bind_panel(&id)){return Err(denied());}
                if s.editor.is_some() { self.trace_editor(EditorPanelEvent::Replaced); }
                s.revoke();let retired=s.auto.take();s.auto=auto;s.editor=editor;s.native=native.map(|(target, _)| target);s.copy_origin=copy_origin.map(|(origin, _)| origin);s.live=Arc::new(AtomicBool::new(true));s.session=Some(id);s.phase=Phase::Waiting;s.error=None;s.revision+=1;
                if s.editor.is_some() { self.trace_editor(EditorPanelEvent::Bound); }
                Ok((s.snapshot(),s.live.clone(),retired))
            };
            if let Some((gate, ticket)) = dispatch {
                gate.commit(ticket, register)?
            } else {
                register()?
            }
        };
        drop(retired);self.changed.notify_all();let id=snapshot.session_id.as_deref().unwrap();
        let effects = window.run_effect({
            let (state, live, snapshot) = (self.state.clone(), live.clone(), snapshot.clone());
            move |window| {
                let waiting = {
                    let state = state.lock().unwrap_or_else(|e| e.into_inner());
                    state.phase == Phase::Waiting && Arc::ptr_eq(&state.live, &live)
                };
                if waiting { window.hide()?; }
                Self::publish_current(&state, window, &snapshot)
            }
        }).and_then(|result| result);
        if let Err(error) = effects { return Err(self.fail_current(id, &live, error, window)); }
        if !self.current(id,&live){return Err(denied());}Ok(snapshot)
    }
    fn observation_revision(&self) -> Option<u64> {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        (!matches!(state.phase, Phase::Stopping | Phase::Unavailable)).then_some(state.revision)
    }
    pub(crate) fn is_native(&self, session: &str) -> ContractResult<bool> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.session.as_deref() != Some(session) { return Err(denied()); }
        Ok(state.native.is_some())
    }
    fn start_native(&self, session: &str) -> ContractResult<NativePresentation> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.session.as_deref() != Some(session) { return Err(denied()); }
        let target = state.native.clone().ok_or_else(denied)?;
        match state.phase {
            Phase::Ready => Ok(NativePresentation::Ready(state.snapshot())),
            Phase::Presenting => Ok(NativePresentation::Wait),
            Phase::Waiting => {
                state.phase = Phase::Presenting;
                state.revision += 1;
                Ok(NativePresentation::Begin { live: state.live.clone(), target })
            }
            _ => Err(denied()),
        }
    }
    fn finish_native(&self, session: &str, live: &Arc<AtomicBool>, window: &impl PanelWindow)
        -> ContractResult<PanelSnapshot> {
        let snapshot = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !state.matches(session, live) || state.phase != Phase::Presenting { return Err(denied()); }
            state.phase = Phase::Ready;
            state.revision += 1;
            state.snapshot()
        };
        Self::publish_current(&self.state, window, &snapshot)
            .map_err(|error| self.fail_current(session, live, error, window))?;
        self.changed.notify_all();
        Ok(snapshot)
    }
    pub fn ready(&self,session:&str,window:&impl PanelWindow)->ContractResult<PanelSnapshot>{self.present(session,window,None,None)}
    pub(crate) fn ready_desktop(&self, session: &str, window: &impl PanelWindow, host: &crate::auto_paste_host::Host) -> ContractResult<PanelSnapshot> {
        let mut owner = false;
        let result = self.present(session, window, None, Some(&mut owner));
        if owner && result.is_err() { host.cancel_session(session); }
        result
    }
    pub(crate) fn present_auto(&self,session:&str,window:&impl PanelWindow,permit:&PresentPermit)->ContractResult<PanelSnapshot>{self.present(session,window,Some(permit),None)}
    fn present(&self,session:&str,window:&impl PanelWindow,permit:Option<&PresentPermit>, desktop_owner:Option<&mut bool>)->ContractResult<PanelSnapshot>{
        let (live,editor_valid,auto,copy_origin)={let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());
            if s.session.as_deref()!=Some(session){return Err(denied());}
            if s.native.is_some() { return Err(denied()); }
            match (&s.auto,permit){(None,None)=>{},(Some(p),Some(token)) if token.belongs_to(p)=>{},_=>return Err(denied())}
            if s.phase == Phase::Presenting && desktop_owner.is_some() {
                drop(s);
                return self.wait_ready(session, Instant::now() + CAPTURE_BUDGET * 2);
            }
            if s.phase==Phase::Ready{return Ok(s.snapshot());}if s.phase!=Phase::Waiting{return Err(denied());}
            if let Some(owner) = desktop_owner { *owner = true; }
            s.phase=Phase::Presenting;s.revision+=1;(s.live.clone(),s.editor.as_ref().is_none_or(ObservedEditor::still_foreground),s.auto.clone(),s.copy_origin.take())};
        let live_effect=||self.current(session,&live)&&permit.is_none_or(|p|p.effects_valid());
        if !editor_valid||!live_effect()||permit.is_some_and(|p|!p.consume()){return Err(self.fail_current(session,&live,"presentation revoked".into(),window));}
        let shown = window.run_effect({
            let live = live.clone();
            move |window| {
                let live_effect = || live.load(Ordering::Acquire) && auto.as_ref().is_none_or(|p| p.effects_valid());
                if !live_effect() { return Err("presentation revoked".into()); }
                if let Some(origin) = copy_origin {
                    if !origin() { return Err("presentation revoked".into()); }
                    window.show_without_activation()?;
                    return window.focus_from_origin(&live_effect, origin.as_ref());
                }
                window.show()?;
                if !live_effect() { return Err("presentation revoked".into()); }
                window.focus_guarded(&live_effect)
            }
        }).and_then(|result| result);
        if let Err(error) = shown { return Err(self.fail_current(session, &live, error, window)); }
        if !live_effect(){return Err(self.fail_current(session,&live,"presentation revoked".into(),window));}
        let snapshot={let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());if !s.matches(session,&live)||s.phase!=Phase::Presenting{return Err(denied());}s.phase=Phase::Ready;s.revision+=1;
            if s.editor.is_some() { self.trace_editor(EditorPanelEvent::Ready); }
            s.snapshot()};
        self.changed.notify_all();
        let published = window.run_effect({
            let (state, snapshot) = (self.state.clone(), snapshot.clone());
            move |window| Self::publish_current(&state, window, &snapshot)
        }).and_then(|result| result);
        if let Err(error) = published { return Err(self.fail_current(session, &live, error, window)); }
        Ok(snapshot)
    }
    fn current(&self,session:&str,live:&Arc<AtomicBool>)->bool{self.state.lock().unwrap_or_else(|e|e.into_inner()).matches(session,live)}
    fn fail_current(&self,session:&str,live:&Arc<AtomicBool>,error:String,window:&impl PanelWindow)->ContractError{
        let failed={let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());if s.session.as_deref()!=Some(session)||!Arc::ptr_eq(&s.live,live){None}else{
            if s.editor.is_some() { self.trace_editor(EditorPanelEvent::PresentationFailed); }
            s.fail(error);Some((s.snapshot(),s.auto.take()))}};
        if let Some((snapshot, retired)) = failed {
            drop(retired);
            self.changed.notify_all();
            let (state, live) = (self.state.clone(), live.clone());
            let result = window.run_effect_until(Instant::now() + CAPTURE_BUDGET, move |window| {
                let owns = state.lock().unwrap_or_else(|e| e.into_inner()).hidden_by(&live);
                if owns {
                    if let Err(error) = window.hide() {
                        let updated = {
                            let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                            if state.hidden_by(&live) {
                                state.error = Some(error.clone());
                                state.revision += 1;
                                Some(state.snapshot())
                            } else { None }
                        };
                        if let Some(updated) = updated {
                            let _ = Self::publish_current(&state, window, &updated);
                        }
                        return Err(error);
                    }
                }
                let _ = Self::publish_current(&state, window, &snapshot);
                Ok(())
            }).and_then(|result| result);
            if let Err(error) = result {
                return ContractError::new(ErrorCode::CleanupFailed, &error);
            }
        }
        ContractError::new(ErrorCode::CleanupFailed,"panel presentation failed")
    }
    pub(crate) fn auto_presentation(&self,session:&str)->ContractResult<Option<Arc<Presentation>>>{let s=self.state.lock().unwrap_or_else(|e|e.into_inner());if s.session.as_deref()!=Some(session){return Err(denied());}Ok(s.auto.clone())}
    pub(crate) fn wait_ready(&self,session:&str,deadline:Instant)->ContractResult<PanelSnapshot>{let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());loop{
        if s.session.as_deref()!=Some(session){return Err(denied());}if s.phase==Phase::Ready{return Ok(s.snapshot());}
        if !matches!(s.phase,Phase::Waiting|Phase::Presenting)||Instant::now()>=deadline{return Err(denied());}
        s=self.changed.wait_timeout(s,deadline.saturating_duration_since(Instant::now())).unwrap_or_else(|e|e.into_inner()).0;
    }}
    pub(crate) fn reject_waiting(&self,session:&str){let retired={let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());if s.session.as_deref()!=Some(session)||s.phase!=Phase::Waiting{return;}s.fail("本次面板资格已失效。".into());s.auto.take()};drop(retired);self.changed.notify_all();}
    #[cfg(test)]
    fn presentation_active(&self)->bool{matches!(self.state.lock().unwrap_or_else(|e|e.into_inner()).phase,Phase::Presenting|Phase::Ready)}
    pub(crate) fn focus_loss_session(&self) -> Option<String> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let session = state.session.as_ref()?;
        (matches!(state.phase, Phase::Presenting | Phase::Ready) &&
            !state.auto_hiding.as_ref().is_some_and(|(hiding, _)| hiding == session)).then(|| session.clone())
    }
    pub(crate) fn mark_auto_hide(&self, session: &str, generation: u64) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.session.as_deref() != Some(session) || state.phase != Phase::Ready { return false; }
        state.auto_hiding = Some((session.into(), generation));
        true
    }
    pub(crate) fn clear_auto_hide(&self, generation: u64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.auto_hiding.as_ref().is_some_and(|(_, current)| *current == generation) {
            state.auto_hiding = None;
        }
    }
    pub fn hide(&self, session: &str, window: &impl PanelWindow, after_copy: bool) -> ContractResult<PanelSnapshot> {
        let cause = if after_copy { HideCause::AfterCopy } else { HideCause::Programmatic };
        self.hide_with_return(session, window, cause).map(|(snapshot, _)| snapshot)
    }
    fn hide_with_return(&self,session:&str,window:&impl PanelWindow,cause:HideCause)->ContractResult<(PanelSnapshot,Option<ObservedEditor>)>{
        let (snapshot,retired,editor,live)={let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());
            if s.session.as_deref()!=Some(session)||matches!(s.phase,Phase::Stopping|Phase::Unavailable){
                if matches!(cause, HideCause::Command | HideCause::AfterCopy) {
                    self.trace_editor(EditorPanelEvent::HideSessionRejected);
                }
                return Err(denied());
            }
            let editor = if cause == HideCause::Command {
                let editor = if s.phase == Phase::Ready { s.editor.take() } else { None };
                self.trace_editor(if s.phase != Phase::Ready { EditorPanelEvent::HidePanelNotReady }
                    else if editor.is_some() { EditorPanelEvent::HideObservationClaimed }
                    else { EditorPanelEvent::HideObservationMissing });
                editor
            } else {
                if s.editor.is_some() {
                    self.trace_editor(match cause {
                        HideCause::FocusLoss => EditorPanelEvent::DismissedOnFocusLoss,
                        HideCause::WindowClose => EditorPanelEvent::DismissedOnWindowClose,
                        HideCause::AfterCopy => EditorPanelEvent::DismissedAfterCopy,
                        _ => EditorPanelEvent::DismissedProgrammatically,
                    });
                }
                None
            };
            s.revoke();s.session=None;s.phase=Phase::Hidden;s.revision+=1;(s.snapshot(),s.auto.take(),editor,s.live.clone())};
        drop(retired);
        self.changed.notify_all();
        let dismissed = window.run_effect({
            let (state, snapshot) = (self.state.clone(), snapshot.clone());
            move |window| {
                let owns = state.lock().unwrap_or_else(|e| e.into_inner()).hidden_by(&live);
                if !owns { return Ok(None); }
                let editor = editor.filter(|editor| match editor.begin_hide() {
                    Ok(()) => true,
                    Err(error) => { ReturnFailure::report(Err(error)); false }
                });
                if let Err(error) = window.hide() {
                    if editor.is_some() {
                        ReturnFailure::report(Err(ReturnFailure::new("panel_hide_failed", std::io::ErrorKind::Other)));
                    }
                    return Err(error);
                }
                let _ = Self::publish_current(&state, window, &snapshot);
                Ok(Some(editor))
            }
        }).and_then(|result| result);
        match dismissed {
            Ok(Some(editor)) => Ok((snapshot, editor)),
            Ok(None) => Err(denied()),
            Err(error) => {
                let failed = {
                    let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                    if state.revision.to_string() == snapshot.revision {
                        state.error = Some(if cause == HideCause::AfterCopy {
                            "已复制，面板隐藏失败。可手动切回粘贴，或重新打开快捷面板。".into()
                        } else {
                            error
                        });
                        Some(state.snapshot())
                    } else {
                        None
                    }
                };
                if let Some(failed) = failed { self.post_snapshot(window, failed); }
                Err(ContractError::new(ErrorCode::CleanupFailed, "panel hide failed"))
            }
        }
    }
    pub fn dismiss(&self,window:&impl PanelWindow){self.dismiss_from(window,HideCause::Programmatic);}
    fn dismiss_from(&self,window:&impl PanelWindow,cause:HideCause){if let Some(session)=self.snapshot().session_id{let _=self.hide_with_return(&session,window,cause);}}
    pub fn stop(&self, window: &impl PanelWindow, deadline: Instant) -> ContractResult<()> {
        self.seal();
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let result = window.dispatch_effect(move |window| { let _ = send.send(window.hide()); })
            .and_then(|()| receive.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| "快捷面板隐藏未完成。".to_owned())?);
        let snapshot = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            if let Err(error) = &result { state.error = Some(error.clone()); }
            state.snapshot()
        };
        self.post_snapshot(window, snapshot);
        result.map_err(|_| ContractError::new(ErrorCode::CleanupFailed, "panel hide incomplete"))
    }
    pub fn seal(&self){let retired={let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());
        if s.editor.is_some() { self.trace_editor(EditorPanelEvent::Stopping); }
        s.revoke();s.session=None;s.phase=Phase::Stopping;s.revision+=1;s.auto.take()};drop(retired);self.changed.notify_all();}
    pub fn admit<T>(&self,session:&str,admission:impl FnOnce()->T)->ContractResult<T>{let s=self.state.lock().unwrap_or_else(|e|e.into_inner());if s.phase!=Phase::Ready||s.session.as_deref()!=Some(session){return Err(denied());}Ok(admission())}
    pub(crate) fn bind_waiting<T>(&self,session:&str,bind:impl FnOnce()->T)->ContractResult<T>{let s=self.state.lock().unwrap_or_else(|e|e.into_inner());if s.phase!=Phase::Waiting||s.session.as_deref()!=Some(session){return Err(denied());}Ok(bind())}
}

/// Tauri is only the effects adapter; all session decisions above are shared with tests.
pub struct TauriPanelWindow(pub tauri::AppHandle, Arc<PanelHwnd>);

#[derive(Default)]
struct PanelHwnd(AtomicUsize);

impl PanelHwnd {
    fn cached(&self) -> Option<usize> {
        let hwnd = self.0.load(Ordering::Acquire);
        (hwnd != 0).then_some(hwnd)
    }

    fn invalidate(&self) {
        self.0.store(0, Ordering::Release);
    }

    fn with_live_panel<T>(
        &self,
        lookup: impl FnOnce() -> Option<T>,
        effect: impl FnOnce(T) -> Result<(), String>,
    ) -> Result<(), String> {
        // A Destroyed callback can run before Tauri removes its window entry.
        if self.cached().is_none() { return Ok(()); }
        lookup().map_or(Ok(()), effect)
    }
}

fn ensure_hidden(visible: impl Fn() -> bool, hide: impl FnOnce()) -> Result<(), String> {
    if visible() { hide(); }
    if visible() { Err("快捷面板隐藏失败。".into()) } else { Ok(()) }
}

impl PanelWindow for TauriPanelWindow {
    fn dispatch_effect(&self, effect: impl FnOnce(&Self) + Send + 'static) -> Result<(), String> {
        let window = Self(self.0.clone(), self.1.clone());
        self.0.run_on_main_thread(move || effect(&window))
            .map_err(|_| "快捷面板操作派发失败。".into())
    }
    fn hide(&self) -> Result<(), String> {
        use tauri::Manager;
        if let Some(m) = self.0.try_state::<crate::measurement::Measurement>() {
            if let Some(host) = &m.0 { let _ = host.panel_hiding(); }
        }
        let lookup = || self.0.get_webview_window("quick-panel");
        let tauri_hide = self.1.with_live_panel(lookup,
            |window| window.hide().map_err(|_| "快捷面板隐藏失败。".to_owned()));
        self.1.with_live_panel(lookup, |window| {
            let hwnd = window.hwnd().map_err(|_| "快捷面板句柄不可用。".to_owned())?.0 as HWND;
            // Win32 nonactivating show bypasses Tao's visibility cache.
            ensure_hidden(|| unsafe { IsWindowVisible(hwnd) != 0 }, || unsafe { ShowWindow(hwnd, SW_HIDE); })
        })?;
        tauri_hide
    }
    fn show(&self)->Result<(),String>{use tauri::Manager;self.0.get_webview_window("quick-panel").ok_or("快捷面板不可用。".to_string())?.show().map_err(|_|"快捷面板显示失败。".into())}
    fn focus(&self)->Result<(),String>{
        self.focus_guarded(&||true)
    }
    fn focus_guarded(&self,live:&dyn Fn()->bool)->Result<(),String>{
        use tauri::Manager;
        let window=self.0.get_webview_window("quick-panel").ok_or("快捷面板不可用。".to_string())?;
        if !live(){return Err("presentation revoked".into());}
        window.set_focus().map_err(|_|"快捷面板聚焦失败。".to_string())?;
        let webview:&tauri::Webview=window.as_ref();
        if !live(){return Err("presentation revoked".into());}
        webview.set_focus().map_err(|_|"快捷面板输入焦点请求失败。".into())
    }
    fn show_without_activation(&self) -> Result<(), String> {
        let hwnd = self.hwnd().ok_or("快捷面板不可用。")? as HWND;
        unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE); }
        if unsafe { IsWindowVisible(hwnd) } == 0 { return Err("快捷面板显示失败。".into()); }
        Ok(())
    }
    fn focus_from_origin(&self, live: &dyn Fn() -> bool, origin: &dyn Fn() -> bool) -> Result<(), String> {
        let panel = self.hwnd().ok_or("快捷面板不可用。")? as HWND;
        if !live() || !origin() { return Err("presentation revoked".into()); }
        // Like the show, activation must use the actual HWND. Tao still sees a hidden window.
        if unsafe { SetForegroundWindow(panel) } == 0 { return Err("快捷面板聚焦失败。".into()); }
        if !live() || unsafe { GetForegroundWindow() } != panel { return Err("presentation revoked".into()); }
        self.focus_webview()
    }
    fn publish(&self,snapshot:&PanelSnapshot)->Result<(),String>{use tauri::Emitter;self.0.emit("manual_panel_changed",snapshot).map_err(|_|"快捷面板状态通知失败。".into())}
}
impl TauriPanelWindow {
    fn hwnd(&self) -> Option<usize> {
        self.1.cached().filter(|&hwnd| unsafe { IsWindow(hwnd as HWND) } != 0)
    }

    fn focus_webview(&self) -> Result<(), String> {
        use tauri::Manager;
        let window = self.0.get_webview_window("quick-panel").ok_or("快捷面板不可用。")?;
        let webview: &tauri::Webview = window.as_ref();
        webview.set_focus().map_err(|_| "快捷面板输入焦点请求失败。".into())
    }
}
pub struct PanelHost {
    pub auto_paste:crate::auto_paste_host::Host,
    hide_sequence: AtomicU64,
    pub sessions:PanelSessions,
    pub window:TauriPanelWindow,
    hotkey:Mutex<Option<crate::platform::hotkey::HotkeyOwner>>,
    dispatch_pending: DispatchGate,
    editor_observation: Option<EditorPairing>,
    native_editor: Option<Pair>,
}

enum HotkeyCapture {
    Desktop(Option<crate::auto_paste::Observation>),
    Editor(Option<(u64, ObservedEditor)>),
    Native(Option<NativeCapture>),
}
struct NativeCapture {
    version: CaptureVersion,
    target: NativeCaptureTarget,
}
enum NativeCaptureTarget {
    Editor(String, Arc<NativeEditorTarget>),
    Desktop(Arc<crate::platform::auto_paste::NativeSession>, bool),
}
struct CaptureVersion {
    deadline: Instant,
    panel_revision: u64,
    host_generation: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DispatchTicket { generation: u64, trigger: u32, started: Instant, deadline: Option<Instant> }

#[derive(Default)]
struct DispatchGate {
    state: Mutex<DispatchState>,
    revoked: Condvar,
}

#[derive(Default)]
struct DispatchState {
    generation: u64,
    pending: Option<PendingDispatch>,
    revoking: bool,
    closed: bool,
}

struct PendingDispatch {
    on_timeout: Option<Box<dyn FnOnce() + Send>>,
    ticket: DispatchTicket,
    expires: Option<Instant>,
    capture: Option<HotkeyCapture>,
    native_target: Option<Arc<NativeEditorTarget>>,
    committed: bool,
    measurement: Option<(Arc<crate::measurement::MeasureHost>, String)>,
}

impl PendingDispatch {
    fn invalidate_measurement(&self, reason: &'static str) {
        if let Some((host, attempt)) = &self.measurement {
            let _ = host.panel_dispatch_failed(attempt, reason);
        }
    }
}

impl DispatchState {
    fn take_expired(&mut self, now: Instant) -> Option<PendingDispatch> {
        if !self.pending.as_ref().is_some_and(|pending| {
            !pending.committed && pending.expires.is_some_and(|deadline| now >= deadline)
        }) {
            return None;
        }
        let expired = self.pending.take()?;
        self.revoking = expired.native_target.is_some() || expired.on_timeout.is_some();
        expired.invalidate_measurement("dispatch_timeout");
        Some(expired)
    }
}

impl DispatchGate {
    fn on_timeout(&self, ticket: DispatchTicket, notify: impl FnOnce() + Send + 'static) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pending) = state.pending.as_mut().filter(|p| p.ticket == ticket && !p.committed) {
            pending.on_timeout = Some(Box::new(notify));
        }
    }
    fn begin_hotkey(&self, now: Instant, native_editor: bool) -> Option<DispatchTicket> {
        self.begin_hotkey_with(now, native_editor, || {})
    }

    fn begin_hotkey_with(&self, now: Instant, native_editor: bool, on_revoking: impl Fn()) -> Option<DispatchTicket> {
        self.begin_with_trigger(now, native_editor.then_some(CAPTURE_BUDGET), 0, on_revoking)
    }
    fn begin_with_trigger(&self, now: Instant, budget: Option<Duration>, trigger: u32, on_revoking: impl Fn()) -> Option<DispatchTicket> {
        let deadline = now + budget.unwrap_or(CAPTURE_BUDGET);
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        loop {
            let current = now.max(Instant::now());
            if state.closed || current >= deadline { return None; }
            if let Some(expired) = state.take_expired(current) {
                drop(state);
                self.revoke_expired(expired, NativeEditorTarget::revoke);
                state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                continue;
            }
            if !state.revoking { break; }
            on_revoking();
            let remaining = deadline.saturating_duration_since(Instant::now());
            let (next, timeout) = self.revoked.wait_timeout_while(state, remaining, |state| state.revoking && !state.closed)
                .unwrap_or_else(|error| error.into_inner());
            if timeout.timed_out() { return None; }
            state = next;
        }
        if state.pending.is_some() { return None; }
        state.generation = state.generation.wrapping_add(1);
        let ticket = DispatchTicket { generation: state.generation, trigger, started: now, deadline: budget.map(|_| deadline) };
        state.pending = Some(PendingDispatch {
            on_timeout: None,
            ticket, expires: ticket.deadline, capture: None, native_target: None, committed: false, measurement: None,
        });
        Some(ticket)
    }

    fn shorten_deadline(&self, ticket: DispatchTicket, deadline: Instant) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(pending) = state.pending.as_mut().filter(|p| p.ticket == ticket && !p.committed) {
            pending.expires = Some(pending.expires.map_or(deadline, |current| current.min(deadline)));
        }
    }

    fn expire(&self, now: Instant) {
        let expired = self.state.lock().unwrap_or_else(|error| error.into_inner()).take_expired(now);
        if let Some(expired) = expired {
            self.revoke_expired(expired, NativeEditorTarget::revoke);
        }
    }

    fn revoke_expired(&self, mut expired: PendingDispatch, revoke: impl FnOnce(&NativeEditorTarget)) {
        if expired.native_target.is_none() && expired.on_timeout.is_none() { return; }
        // Keep the slot reserved until the captured pipe closes and the
        // current ticket's notification is published, outside the gate lock.
        if let Some(target) = &expired.native_target { revoke(target); }
        if let Some(notify) = expired.on_timeout.take() {
            let closed = self.state.lock().unwrap_or_else(|e| e.into_inner()).closed;
            if !closed { notify(); }
        }
        drop(expired);
        self.state.lock().unwrap_or_else(|error| error.into_inner()).revoking = false;
        self.revoked.notify_all();
    }

    fn track_measurement(&self, ticket: DispatchTicket, host: Arc<crate::measurement::MeasureHost>, attempt: String) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(pending) = state.pending.as_mut().filter(|pending| pending.ticket == ticket) {
            pending.measurement = Some((host, attempt));
        } else {
            let _ = host.panel_dispatch_failed(&attempt, "stopping");
        }
    }

    fn store_capture(&self, ticket: DispatchTicket, now: Instant, capture: HotkeyCapture) -> bool {
        self.expire(now);
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let Some(pending) = state.pending.as_mut().filter(|pending| pending.ticket == ticket) else { return false; };
        if let HotkeyCapture::Native(Some(NativeCapture { target: NativeCaptureTarget::Editor(_, target), .. })) = &capture {
            pending.native_target = Some(target.clone());
        }
        pending.capture = Some(capture);
        true
    }

    fn take_capture(&self, ticket: DispatchTicket, now: Instant) -> Option<HotkeyCapture> {
        self.expire(now);
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let pending = state.pending.as_mut().filter(|pending| pending.ticket == ticket)?;
        pending.capture.take()
    }

    fn commit<T>(&self, ticket: DispatchTicket, install: impl FnOnce() -> ContractResult<T>) -> ContractResult<T> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if !state.pending.as_ref().is_some_and(|pending| pending.ticket == ticket) { return Err(denied()); }
        if let Some(expired) = state.take_expired(Instant::now()) {
            drop(state);
            drop(install); // Timeout notification re-enters PanelSessions::hotkey.
            self.revoke_expired(expired, NativeEditorTarget::revoke);
            return Err(denied());
        }
        // Keep expiry serialized with registration; window effects run after this lock is released.
        let result = install()?;
        let pending = state.pending.as_mut().unwrap();
        pending.committed = true;
        let registered_target = pending.native_target.take();
        drop(state);
        drop(registered_target);
        Ok(result)
    }

    fn release(&self, ticket: DispatchTicket) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if !state.pending.as_ref().is_some_and(|pending| pending.ticket == ticket) { return false; }
        let finished = state.pending.take();
        drop(state);
        drop(finished);
        true
    }

    fn discard_queued_hotkey(&self) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        // take_capture is the main-thread admission point. A capture already taken may finish.
        if !state.pending.as_ref().is_some_and(|pending| pending.capture.is_some()) { return; }
        let pending = state.pending.take().unwrap();
        drop(state);
        pending.invalidate_measurement("hotkey_changed");
    }

    fn seal(&self) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.closed = true;
        let pending = state.pending.take();
        if let Some(pending) = &pending {
            pending.invalidate_measurement("stopping");
        }
        drop(state);
        self.revoked.notify_all();
        drop(pending);
    }
}

fn measured_hotkey_admission(host:&crate::measurement::MeasureHost,ticks:Vec<u64>,busy:bool)->Option<(String,u64)>{
    let mut accepted=None;
    for(index,tick)in ticks.into_iter().enumerate(){let reason=if busy{Some("dispatch_busy")}else if index>0{Some("coalesced")}else{None};if let Ok(attempt)=host.hotkey(tick,reason){if reason.is_none(){accepted=Some((attempt,tick));}}}
    accepted
}
fn replace_capture_origin<T>(host: &crate::auto_paste_host::Host, origin: Option<T>) -> Option<(T, u64)> {
    let origin = origin?;
    Some((origin, host.cancel()))
}

impl PanelHost {
    pub fn new(handle:tauri::AppHandle,available:bool,auto_paste:bool)->Self{Self{auto_paste:crate::auto_paste_host::Host::new(auto_paste),hide_sequence:AtomicU64::new(0),sessions:PanelSessions::new(available),window:TauriPanelWindow(handle,Arc::default()),hotkey:Mutex::new(None),dispatch_pending:DispatchGate::default(),editor_observation:None,native_editor:None}}
    pub(crate) fn with_panel_hwnd(mut self, hwnd: Option<usize>) -> Self {
        self.window.1 = Arc::new(PanelHwnd(AtomicUsize::new(hwnd.unwrap_or_default())));
        self
    }
    pub(crate) fn invalidate_panel_hwnd(&self) {
        self.window.1.invalidate();
    }
    pub(crate) fn with_native_editor(mut self, native_editor: Option<Pair>) -> Self {
        self.native_editor = native_editor;
        self
    }
    pub(crate) fn uses_native_editor(&self) -> bool { self.native_editor.is_some() }
    pub(crate) fn next_auto_hide(&self) -> u64 {
        let previous = self.hide_sequence.fetch_add(1, Ordering::Relaxed);
        if previous == u64::MAX { self.hide_sequence.fetch_add(1, Ordering::Relaxed) + 1 } else { previous + 1 }
    }
    pub(crate) fn with_editor_observation(mut self, pairing: Option<EditorPairing>) -> Self {
        if pairing.is_some() { self.sessions.editor_trace = Some(EditorPanelTrace::default()); }
        self.editor_observation = pairing;
        self
    }
    pub fn open_manual(&self) -> ContractResult<PanelSnapshot> {
        let generation = self.auto_paste.cancel();
        if self.auto_paste.coordinator.snapshot().enabled {
            self.sessions.open_bound_desktop(&self.window, &self.auto_paste, generation, None, None, None, None)
        } else {
            self.open_copy_panel(None, None)
        }
    }

    fn open_copy_panel(&self, expected_revision: Option<u64>, editor: Option<ObservedEditor>) -> ContractResult<PanelSnapshot> {
        let snapshot = self.sessions.open_with(&self.window, None, expected_revision, editor)?;
        self.bind_copy_panel(snapshot)
    }
    fn bind_copy_panel(&self, snapshot: PanelSnapshot) -> ContractResult<PanelSnapshot> {
        if let Some(id) = &snapshot.session_id {
            let retired = self.sessions.bind_waiting(id, || self.auto_paste.coordinator.bind_deferred(id, None))?;
            drop(retired);
        }
        Ok(snapshot)
    }
    pub fn dismiss(&self){self.dismiss_from(HideCause::Programmatic);}
    pub(crate) fn dismiss_from(&self, cause: HideCause) {
        self.auto_paste.cancel();
        self.sessions.dismiss_from(&self.window, cause);
    }
    pub(crate) fn dismiss_after_focus_loss(&self, session: &str) {
        self.auto_paste.cancel_session(session);
        let _ = self.sessions.hide_with_return(session, &self.window, HideCause::FocusLoss);
    }
    pub(crate) async fn hide_panel(self: &Arc<Self>, session: &str, after_copy: bool) -> ContractResult<PanelSnapshot> {
        self.auto_paste.cancel_session(session);
        let cause = if after_copy { HideCause::AfterCopy } else { HideCause::Command };
        let (snapshot, editor) = self.sessions.hide_with_return(session, &self.window, cause)?;
        if let Some(editor) = editor {
            let revision = snapshot.revision.parse().expect("panel revision is a u64");
            let owner = self.clone();
            self.sessions.trace_editor(EditorPanelEvent::ReturnVerificationScheduled);
            let outcome = tauri::async_runtime::spawn_blocking(move || {
                editor.verify_return(&|| owner.sessions.observation_revision() == Some(revision))
            }).await;
            ReturnFailure::report(outcome.unwrap_or_else(|_| {
                Err(ReturnFailure::new("return_worker_failed", std::io::ErrorKind::Other))
            }));
        }
        Ok(snapshot)
    }
    fn begin_dispatch(&self) -> Option<DispatchTicket> {
        self.dispatch_pending.begin_hotkey(Instant::now(), self.uses_native_editor())
    }
    fn capture_hotkey(&self, ticket: DispatchTicket) -> HotkeyCapture {
        if self.auto_paste.coordinator.snapshot().enabled {
            return HotkeyCapture::Native(ticket.deadline.and_then(|deadline| self.capture_native(ticket, deadline)));
        }
        let Some(pairing) = &self.editor_observation else {
            let deadline = Instant::now() + Duration::from_secs(2);
            return HotkeyCapture::Desktop(self.window.hwnd().and_then(|panel| self.auto_paste.capture(panel, deadline)));
        };
        let captured = self.sessions.observation_revision().and_then(|revision| {
            let live = || self.sessions.observation_revision() == Some(revision);
            observe_editor(pairing, self.window.hwnd()?, &live).ok().map(|editor| (revision, editor))
        });
        HotkeyCapture::Editor(captured)
    }

    fn capture_native(&self, ticket: DispatchTicket, mut deadline: Instant) -> Option<NativeCapture> {
        let panel = self.window.hwnd()?;
        let revision = self.sessions.observation_revision()?;
        let (mut origin, generation) = replace_capture_origin(&self.auto_paste,
            crate::platform::auto_paste::NativeSession::desktop_origin(panel, ticket.trigger))?;
        let sample = self.native_editor.as_ref().filter(|_| origin.bound.desktop_origin_candidate())
            .map(|pair| native::sample_foreground(pair, deadline)
                .inspect_err(|error| eprintln!("pinfeather native editor v1: identity {:?}", error.kind())));
        let target = match sample {
            Some(Ok(ForegroundSample::Editor(sample))) => {
                deadline = ticket.started + CAPTURE_BUDGET;
                self.dispatch_pending.shorten_deadline(ticket, deadline);
                if !origin.origin_valid() || !sample.matches_target(&origin.bound.target) { return None; }
                let session = uuid::Uuid::new_v4().simple().to_string();
                let target = NativeEditorTarget::capture(sample, self.native_editor.as_ref()?, panel, session.clone(), deadline)
                    .inspect_err(|error| eprintln!("pinfeather native editor v1: {}", error.code())).ok()?;
                if !origin.origin_valid() { target.revoke(); return None; }
                NativeCaptureTarget::Editor(session, target)
            }
            other => {
                let candidate = match other {
                    Some(Ok(ForegroundSample::Copy(copy))) => copy.still_foreground() && copy.matches_target(&origin.bound.target),
                    None => true,
                    _ => false,
                };
                let eligible = candidate && origin.qualify_desktop(deadline);
                if !origin.origin_valid() { return None; }
                NativeCaptureTarget::Desktop(Arc::new(origin), eligible)
            }
        };
        Some(NativeCapture {
            version: CaptureVersion { deadline, panel_revision: revision, host_generation: generation },
            target,
        })
    }

    fn open_native_capture(&self, ticket: DispatchTicket, capture: NativeCapture) -> ContractResult<PanelSnapshot> {
        let NativeCapture { version, target } = capture;
        if Instant::now() >= version.deadline ||
            self.sessions.observation_revision() != Some(version.panel_revision) ||
            !self.auto_paste.generation_is(version.host_generation) {
            return Err(denied());
        }
        let dispatch = Some((&self.dispatch_pending, ticket));
        let (session, target) = match target {
            NativeCaptureTarget::Editor(session, target) => (session, target),
            NativeCaptureTarget::Desktop(origin, eligible) => {
                if !origin.origin_valid() { return Err(denied()); }
                let result = self.sessions.open_bound_desktop(&self.window, &self.auto_paste,
                    version.host_generation, Some(version.panel_revision), eligible.then(|| origin.clone()),
                    Some((Arc::new(move || Instant::now() < version.deadline && origin.origin_valid()), version.deadline)), dispatch);
                use tauri::Emitter;
                let _ = self.window.0.emit("auto_paste_changed", self.auto_paste.coordinator.snapshot());
                return result;
            }
        };
        if !target.before_panel() || Instant::now() >= version.deadline {
            target.revoke();
            return Err(denied());
        }
        let result = self.sessions.open_bound_native(&self.window, &self.auto_paste, session,
            version, target, dispatch);
        if result.is_err() && self.dispatch_pending.commit(ticket, || Ok(())).is_err() { return result; }
        use tauri::Emitter;
        let _ = self.window.0.emit("auto_paste_changed", self.auto_paste.coordinator.snapshot());
        result
    }

    fn open_after_capture(&self, ticket: DispatchTicket, capture: HotkeyCapture) -> ContractResult<PanelSnapshot> {
        match capture {
            HotkeyCapture::Desktop(observation) => self.open_hotkey(observation),
            HotkeyCapture::Native(capture) => self.open_native_capture(ticket, capture.ok_or_else(denied)?),
            HotkeyCapture::Editor(observed) => {
                let (revision, editor) = observed.ok_or_else(denied)?;
                if !editor.still_foreground() {
                    return Err(denied());
                }
                self.open_copy_panel(Some(revision), Some(editor))
            }
        }
    }
    fn open_hotkey(&self,observation:Option<crate::auto_paste::Observation>)->ContractResult<PanelSnapshot>{
        let enabled=self.auto_paste.coordinator.snapshot().enabled;
        if enabled&&(observation.is_none()||!self.auto_paste.binding_valid()){return Err(denied());}
        let snapshot=if enabled{self.sessions.open_auto(&self.window,self.auto_paste.presentation().ok_or_else(denied)?)?}else{self.sessions.open(&self.window)?};
        if let Some(id)=&snapshot.session_id{let retired=self.sessions.bind_waiting(id,||self.auto_paste.coordinator.bind_deferred(id,observation))?;drop(retired);use tauri::Emitter;let _=self.window.0.emit("auto_paste_changed",self.auto_paste.coordinator.snapshot());}Ok(snapshot)
    }
    pub(crate) fn ready_native(self: &Arc<Self>, session: String) -> ContractResult<PanelSnapshot> {
        let deadline = Instant::now() + CAPTURE_BUDGET * 2;
        let (live, target) = match self.sessions.start_native(&session)? {
            NativePresentation::Ready(snapshot) => return Ok(snapshot),
            NativePresentation::Wait => return self.sessions.wait_ready(&session, deadline),
            NativePresentation::Begin { live, target } => (live, target),
        };
        let result = self.present_native(&session, &live, &target, deadline);
        if result.is_err() {
            target.revoke();
            self.auto_paste.cancel_session(&session);
            return Err(self.sessions.fail_current(&session, &live, "本次面板资格已失效。".into(), &self.window));
        }
        result
    }

    fn present_native(self: &Arc<Self>, session: &str, live: &Arc<AtomicBool>, target: &Arc<NativeEditorTarget>,
        deadline: Instant) -> ContractResult<PanelSnapshot> {
        let panel = self.window.hwnd().ok_or_else(denied)?;
        let shown = self.native_effect(deadline, {
            let (live, target) = (live.clone(), target.clone());
            move |owner| {
                if !live.load(Ordering::Acquire) || !target.captured() || !target.before_panel() ||
                    owner.window.show_without_activation().is_err() {
                    return Err(denied());
                }
                Ok(())
            }
        });
        if shown.is_err() || !target.handoff(panel) { return Err(denied()); }
        let (live, target, session) = (live.clone(), target.clone(), session.to_owned());
        self.native_effect(deadline, move |owner| {
            let valid = || owner.sessions.current(&session, &live) && target.panel_foreground();
            if !valid() || owner.window.focus_webview().is_err() || !valid() { return Err(denied()); }
            owner.sessions.finish_native(&session, &live, &owner.window)
        })
    }

    fn native_effect<T: Send + 'static>(self: &Arc<Self>, deadline: Instant,
        effect: impl FnOnce(&Self) -> ContractResult<T> + Send + 'static) -> ContractResult<T> {
        let owner = self.clone();
        self.window.run_effect_until(deadline, move |_| {
            if Instant::now() < deadline { effect(&owner) } else { Err(denied()) }
        }).map_err(|_| denied())?
    }
    pub(crate) fn ready_auto(self:&Arc<Self>,session:String)->ContractResult<PanelSnapshot>{
        let source=self.sessions.auto_presentation(&session)?.ok_or_else(denied)?;
        if let Ok(snapshot)=self.sessions.wait_ready(&session,Instant::now()){return Ok(snapshot);}
        let result=match source.prepare(){
            crate::native_ime_gate::Prepare::Pending=>self.sessions.wait_ready(&session,source.deadline()),
            crate::native_ime_gate::Prepare::Rejected=>{self.auto_paste.cancel_session(&session);self.sessions.reject_waiting(&session);return Err(denied());},
            crate::native_ime_gate::Prepare::Permit(permit)=>{
                let owner=self.clone();let id=session.clone();let(tx,rx)=std::sync::mpsc::sync_channel(1);
                if self.window.0.run_on_main_thread(move||{let result=owner.sessions.present_auto(&id,&owner.window,&permit);let _=tx.send(result);}).is_err(){source.cancel();self.auto_paste.cancel_session(&session);self.sessions.reject_waiting(&session);return Err(denied());}
                rx.recv_timeout(source.deadline().saturating_duration_since(Instant::now())).unwrap_or_else(|_|Err(denied()))
            }
        };
        if result.is_err(){source.cancel();self.auto_paste.cancel_session(&session);self.sessions.reject_waiting(&session);}result
    }
    fn dispatch_hotkey(self: &Arc<Self>, ticket: DispatchTicket,
        complete: impl FnOnce(&Self, ContractResult<PanelSnapshot>) + Send + 'static) -> Result<(), ()> {
        let capture = self.capture_hotkey(ticket);
        if !self.dispatch_pending.store_capture(ticket, Instant::now(), capture) { return Ok(()); }
        let target = self.clone();
        if self.window.0.run_on_main_thread(move || {
            let Some(capture) = target.dispatch_pending.take_capture(ticket, Instant::now()) else { return; };
            let result = target.open_after_capture(ticket, capture);
            // Settle a failure only while this dispatch still owns the slot.
            if target.dispatch_pending.commit(ticket, || Ok(())).is_err() { return; }
            complete(&target, result);
            target.dispatch_pending.release(ticket);
        }).is_err() {
            self.dispatch_pending.release(ticket);
            return Err(());
        }
        Ok(())
    }
    fn report_hotkey(&self, active: Option<HotkeyBinding>, error: Option<String>) {
        use tauri::Manager;
        if let Some(runtime) = self.window.0.try_state::<Arc<HostRuntime>>() {
            runtime.report_hotkey(active, error.clone());
        }
        self.sessions.hotkey(if active.is_some() { "ready" } else { "failed" }, error, &self.window);
    }

    pub(crate) fn apply_hotkey(self: &Arc<Self>, runtime: Arc<HostRuntime>, binding: HotkeyBinding) -> ContractResult<HotkeySettingsSnapshot> {
        if runtime.hotkey_settings().blocked {
            return Err(ContractError::new(ErrorCode::StorageUnavailable, "设置文件需要核对，请退出后修正并重新启动。"));
        }
        let control = self.hotkey.lock().unwrap_or_else(|e| e.into_inner())
            .as_ref().and_then(|owner| owner.control())
            .ok_or_else(|| ContractError::new(ErrorCode::ShortcutUnavailable, "快捷键服务不可用。可使用主窗口入口。"))?;
        let panel = self.clone();
        let save = runtime.clone();
        control.apply(binding, Box::new(move |activate| {
            save.save_hotkey(binding, || {
                if activate() { panel.dispatch_pending.discard_queued_hotkey(); }
            })?;
            if save.hotkey_settings().active.is_some() {
                panel.sessions.hotkey("ready", None, &panel.window);
            }
            Ok(())
        }))?;
        Ok(runtime.hotkey_settings())
    }

    pub(crate) fn start_hotkey(self: &Arc<Self>, runtime: &HostRuntime) {
        use tauri::Manager;
        let Some(binding) = runtime.hotkey_settings().configured else {
            self.report_hotkey(None, Some("无法读取快捷键设置，可使用主窗口入口。".into()));
            return;
        };
        if let Some(measurement)=self.window.0.try_state::<crate::measurement::Measurement>(){if measurement.0.is_some(){self.start_measured_hotkey(binding, measurement.inner().clone());return;}}
        let weak=Arc::downgrade(self);let report=weak.clone();
        let(owner,result)=crate::platform::hotkey::HotkeyOwner::start_product(binding,Arc::new(move|trigger|{
            let Some(panel) = weak.upgrade() else { return; };
            let budget = panel.auto_paste.coordinator.snapshot().enabled.then_some(Duration::from_secs(2));
            let Some(ticket) = panel.dispatch_pending.begin_with_trigger(Instant::now(), budget, trigger, || {}) else { return; };
            let owner = Arc::downgrade(&panel);
            panel.dispatch_pending.on_timeout(ticket, move || {
                if let Some(panel) = owner.upgrade() {
                    panel.sessions.hotkey("ready", Some("快捷键唤出超时，请重新按快捷键或从主窗口打开面板。".into()), &panel.window);
                }
            });
            if panel.dispatch_hotkey(ticket, |target, result| {
                if result.is_err() {
                    target.sessions.hotkey("ready", Some("原目标未取得回贴资格，请从主窗口打开面板浏览或复制。".into()), &target.window);
                }
            }).is_err() {
                panel.sessions.hotkey("failed", Some("快捷键派发失败，可使用主窗口入口。".into()), &panel.window);
            }
        }),None,Arc::new(move|error|{if let Some(panel)=report.upgrade(){panel.report_hotkey(None, Some(error));}}));
        *self.hotkey.lock().unwrap_or_else(|e|e.into_inner())=Some(owner);
        self.report_hotkey(result.is_ok().then_some(binding), result.err());
    }
    fn start_measured_hotkey(self:&std::sync::Arc<Self>,binding: HotkeyBinding, measurement:crate::measurement::Measurement){
        let weak=Arc::downgrade(self);let report=weak.clone();let failures=measurement.clone();
        let native_editor = self.uses_native_editor();
        let(owner,result)=crate::platform::hotkey::HotkeyOwner::start_product(binding, Arc::new(|_| {}), Some(Arc::new(move|ticks|{
            if ticks.is_empty() && !native_editor { return; }
            if let Some(panel)=weak.upgrade(){
                if ticks.is_empty() {
                    panel.dispatch_pending.expire(Instant::now());
                    return;
                }
                let Some(host) = &measurement.0 else { return; };
                let ticket = panel.begin_dispatch();
                let accepted = measured_hotkey_admission(host, ticks, ticket.is_none());
                let Some(ticket) = ticket else { return; };
                if let (Some(_), Some((attempt, _))) = (ticket.deadline, &accepted) {
                    panel.dispatch_pending.track_measurement(ticket, host.clone(), attempt.clone());
                }
                let m = measurement.clone();
                if panel.dispatch_hotkey(ticket, move |_, result| {
                    match result {
                        Ok(snapshot) => {
                            if let (Some(host), Some(session), Some((attempt,tick))) = (&m.0, snapshot.session_id, accepted) {
                                if host.panel_open(&attempt, tick, session).is_err() {
                                    m.invalidate_window("quick-panel", "open_failed");
                                }
                            }
                        }
                        Err(_) => m.invalidate_window("quick-panel", "open_failed"),
                    }
                }).is_err() {
                    measurement.invalidate_window("quick-panel", "dispatch_failed");
                    panel.sessions.hotkey("failed", Some("快捷键派发失败，可使用主窗口入口。".into()), &panel.window);
                }
            }
        })),Arc::new(move|error|{failures.fail();if let Some(panel)=report.upgrade(){panel.report_hotkey(None, Some(error));}}));
        *self.hotkey.lock().unwrap_or_else(|e|e.into_inner())=Some(owner);
        self.report_hotkey(result.is_ok().then_some(binding), result.err());
    }
    pub fn stop(&self)->ContractResult<()> {
        self.stop_until(std::time::Instant::now()+std::time::Duration::from_secs(3))
    }
    pub fn stop_until(&self,deadline:std::time::Instant)->ContractResult<()> {
        use tauri::Manager;
        self.dispatch_pending.seal();
        if let Some(runtime) = self.window.0.try_state::<Arc<HostRuntime>>() {
            runtime.seal_hotkey();
        }
        self.auto_paste.seal();
        let hidden=self.sessions.stop(&self.window, deadline);
        let hotkey = self.hotkey.lock().unwrap_or_else(|e|e.into_inner()).as_mut()
            .map_or(Ok(()), |owner| owner.stop_until(deadline));
        if let Some(runtime) = self.window.0.try_state::<Arc<HostRuntime>>() {
            runtime.report_hotkey(None, hotkey.as_ref().err().cloned());
        }
        let auto_paste = self.auto_paste.stop_until(deadline);
        let errors: Vec<_> = [
            hidden.err().map(|e| format!("panel hide: {}", e.message)),
            hotkey.err().map(|e| format!("hotkey: {e}")),
            auto_paste.err().map(|e| format!("auto paste: {}", e.message)),
        ].into_iter().flatten().collect();
        if errors.is_empty() {
            self.sessions.hotkey("stopped",None,&self.window);
            Ok(())
        } else {
            let message = errors.join(" / ");
            self.sessions.hotkey("failed", Some(message.clone()), &self.window);
            Err(ContractError::new(ErrorCode::CleanupFailed, &message))
        }
    }
}
impl State {
    fn revoke(&mut self){self.live.store(false,Ordering::Release);if let Some(p)=&self.auto{p.cancel();}self.editor.take();self.native.take();self.copy_origin.take();}
    fn matches(&self,session:&str,live:&Arc<AtomicBool>)->bool{self.session.as_deref()==Some(session)&&Arc::ptr_eq(&self.live,live)&&live.load(Ordering::Acquire)}
    fn hidden_by(&self, live: &Arc<AtomicBool>) -> bool {
        self.phase == Phase::Hidden && Arc::ptr_eq(&self.live, live)
    }
    fn fail(&mut self,error:String){self.revoke();self.session=None;self.phase=Phase::Hidden;self.error=Some(error);self.revision+=1;}
    fn snapshot(&self)->PanelSnapshot {PanelSnapshot{revision:self.revision.to_string(),session_id:self.session.clone(),phase:match self.phase{Phase::Hidden=>"hidden",Phase::Waiting|Phase::Presenting=>"waiting",Phase::Ready=>"ready",Phase::Stopping=>"stopping",Phase::Unavailable=>"unavailable"}.into(),hotkey:self.hotkey.clone(),error:self.error.clone()}}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize,Ordering};

    #[test]
    fn review_refused_capture_origin_preserves_open_binding() {
        let host = crate::auto_paste_host::Host::new(true);
        let generation = host.cancel();
        let target = NativeEditorTarget::fixture();
        assert!(host.prepare_editor_binding("open", generation, target.clone())());
        assert!(replace_capture_origin(&host, None::<()>).is_none());
        assert!(host.generation_is(generation));
        assert!(host.coordinator.snapshot().eligible);
        assert_eq!(Arc::strong_count(&target), 2);
        let (_, next) = replace_capture_origin(&host, Some(())).unwrap();
        assert_ne!(generation, next);
        assert_eq!(Arc::strong_count(&target), 1);
    }

    #[test]
    fn panel_revision_concurrent_ready_calls_share_one_presentation() {
        use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
        struct BlockingShow {
            started: SyncSender<()>,
            resume: Mutex<Receiver<()>>,
            shown: AtomicUsize,
        }
        impl PanelWindow for BlockingShow {
            fn show(&self) -> Result<(), String> {
                self.shown.fetch_add(1, Ordering::AcqRel);
                self.started.send(()).unwrap();
                self.resume.lock().unwrap().recv_timeout(Duration::from_secs(2)).unwrap();
                Ok(())
            }
            fn hide(&self) -> Result<(), String> { Ok(()) }
            fn focus(&self) -> Result<(), String> { Ok(()) }
            fn publish(&self, _: &PanelSnapshot) -> Result<(), String> { Ok(()) }
        }
        let (started, entered) = sync_channel(1);
        let (resume, ready) = sync_channel(1);
        let window = BlockingShow { started, resume: Mutex::new(ready), shown: AtomicUsize::new(0) };
        let panel = PanelSessions::new(true);
        let session = panel.open(&window).unwrap().session_id.unwrap();
        let host = crate::auto_paste_host::Host::new(true);
        let generation = host.cancel();
        host.coordinator.bind(&session, None);
        let (send, result) = sync_channel(1);
        std::thread::scope(|scope| {
            let owner = scope.spawn(|| panel.ready_desktop(&session, &window, &host));
            entered.recv_timeout(Duration::from_secs(2)).unwrap();
            scope.spawn(|| send.send(panel.ready_desktop(&session, &window, &host)).unwrap());
            assert!(matches!(result.recv_timeout(Duration::from_millis(50)), Err(std::sync::mpsc::RecvTimeoutError::Timeout)));
            resume.send(()).unwrap();
            let shown = owner.join().unwrap().unwrap();
            let duplicate = result.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
            assert_eq!(shown.revision, duplicate.revision);
        });
        assert!(host.generation_is(generation));
        assert_eq!(window.shown.load(Ordering::Acquire), 1);
    }

    #[test]
    fn panel_revision_duplicate_ready_timeout_preserves_owner_binding() {
        let panel = PanelSessions::new(true);
        let window = Window::default();
        let host = crate::auto_paste_host::Host::new(true);
        let session = panel.open(&window).unwrap().session_id.unwrap();
        let generation = host.cancel();
        host.coordinator.bind(&session, None);
        panel.state.lock().unwrap().phase = Phase::Presenting;
        assert!(panel.ready_desktop(&session, &window, &host).is_err());
        assert!(host.generation_is(generation));
        assert!(panel.presentation_active());
        assert_eq!(window.shown.load(Ordering::Acquire), 0);
    }

    #[test]
    fn review_failed_desktop_presentation_retires_only_its_binding() {
        let panel = PanelSessions::new(true);
        let host = crate::auto_paste_host::Host::new(true);
        let window = Window::default();
        let session = panel.open(&window).unwrap().session_id.unwrap();
        let generation = host.cancel();
        let observation = crate::auto_paste::Observation {
            target: crate::auto_paste::Target { window: 1, focus: 2, pid: 3, tid: 4, created: 5, control: vec![1] },
            normal: true, same_desktop: true, editable_edge: false, ime: crate::auto_paste::Ime::Idle, watch_valid: true,
        };
        assert!(host.coordinator.bind_desktop(&session, &observation));
        window.fail.store(2, Ordering::SeqCst);
        assert!(panel.ready_desktop(&session, &window, &host).is_err());
        assert_eq!(panel.snapshot().phase, "hidden");
        assert!(!host.coordinator.snapshot().eligible);
        assert!(!host.generation_is(generation));

        let replacement = panel.open(&window).unwrap().session_id.unwrap();
        let generation = host.cancel();
        assert!(host.coordinator.bind_desktop(&replacement, &observation));
        assert!(panel.ready_desktop(&session, &window, &host).is_err());
        assert!(host.coordinator.snapshot().eligible);
        assert!(host.generation_is(generation));
    }

    #[test]
    fn followup_hotkey_expiry_at_commit_can_publish_and_reopen() {
        let panel = Arc::new(PanelSessions::new(true));
        let window = Arc::new(Window::default());
        let gate = DispatchGate::default();
        let now = Instant::now();
        let budget = Some(Duration::from_secs(2));
        let ticket = gate.begin_with_trigger(now, budget, 0, || {}).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        gate.on_timeout(ticket, {
            let (panel, window, calls) = (panel.clone(), window.clone(), calls.clone());
            move || {
                // Probe the exact re-entry lock without blocking a failing test.
                assert!(panel.state.try_lock().is_ok(), "timeout callback still holds the panel lock");
                calls.fetch_add(1, Ordering::Release);
                panel.hotkey("ready", Some("timeout".into()), window.as_ref());
            }
        });
        assert!(gate.store_capture(ticket, now, HotkeyCapture::Native(None)));
        assert!(gate.take_capture(ticket, now).is_some());
        gate.shorten_deadline(ticket, Instant::now());
        assert!(panel.open_guarded_copy(window.as_ref(), 0, ticket.deadline.unwrap(),
            Arc::new(|| true), Some((&gate, ticket))).is_err());
        assert!(gate.commit(ticket, || Ok(())).is_err());
        gate.expire(Instant::now());
        assert_eq!(calls.load(Ordering::Acquire), 1);
        let previous = window.published.lock().unwrap().clone().unwrap();
        assert_eq!(previous.phase, "hidden");
        assert_eq!(previous.error.as_deref(), Some("timeout"));

        let fresh = gate.begin_with_trigger(Instant::now(), budget, 0, || {}).unwrap();
        let opened = panel.open_guarded_copy(window.as_ref(), panel.observation_revision().unwrap(),
            fresh.deadline.unwrap(), Arc::new(|| true), Some((&gate, fresh))).unwrap();
        assert!(gate.release(fresh));
        assert!(panel.ready(opened.session_id.as_deref().unwrap(), window.as_ref()).is_ok());
        assert_eq!(calls.load(Ordering::Acquire), 1);
    }

    #[test]
    fn panel_revision_dispatch_timeout_reports_once_only_for_its_ticket() {
        for delayed_capture in [false, true] {
            let gate = DispatchGate::default();
            let now = Instant::now();
            let ticket = gate.begin_with_trigger(now, Some(Duration::from_secs(2)), 0, || {}).unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let report = calls.clone();
            gate.on_timeout(ticket, move || { report.fetch_add(1, Ordering::Release); });
            let late = now + Duration::from_secs(3);
            let time = if delayed_capture { late } else { now };
            assert_eq!(gate.store_capture(ticket, time, HotkeyCapture::Desktop(None)), !delayed_capture);
            assert!(gate.take_capture(ticket, late).is_none());
            gate.expire(late);
            assert_eq!(calls.load(Ordering::Acquire), 1);
            let fresh = gate.begin_with_trigger(late, Some(Duration::from_secs(2)), 0, || {}).unwrap();
            gate.on_timeout(fresh, || panic!("cancelled work is not a timeout"));
            assert!(gate.store_capture(fresh, late, HotkeyCapture::Desktop(None)));
            gate.discard_queued_hotkey();
            gate.expire(late + Duration::from_secs(3));
        }
    }

    #[test]
    fn review_paired_editor_shortens_only_its_pending_ticket() {
        let gate = DispatchGate::default();
        let start = Instant::now();
        let budget = Some(Duration::from_secs(2));
        let first = gate.begin_with_trigger(start, budget, 0, || {}).unwrap();
        let cutoff = start + CAPTURE_BUDGET;
        gate.shorten_deadline(first, cutoff);
        gate.shorten_deadline(first, first.deadline.unwrap());
        assert!(gate.store_capture(first, cutoff - Duration::from_millis(1), HotkeyCapture::Native(None)));
        assert!(gate.take_capture(first, cutoff - Duration::from_millis(1)).is_some());
        let next = gate.begin_with_trigger(cutoff, budget, 0, || {}).expect("expired editor slot");
        gate.shorten_deadline(first, cutoff);
        assert!(!gate.release(first));
        assert!(gate.store_capture(next, cutoff, HotkeyCapture::Native(None)));
        gate.shorten_deadline(next, cutoff + CAPTURE_BUDGET);
        gate.commit(next, || Ok(())).unwrap();
        assert!(gate.release(next));
    }

    #[test]
    fn native_hide_corrects_stale_tao_visibility_and_checks_the_hwnd() {
        let visible = AtomicBool::new(true);
        let is_visible = || visible.load(Ordering::Relaxed);
        assert!(ensure_hidden(is_visible, || {}).is_err());
        ensure_hidden(is_visible, || visible.store(false, Ordering::Relaxed)).unwrap();
        assert!(!is_visible());
        ensure_hidden(is_visible, || panic!("an already hidden HWND needs no second hide")).unwrap();
    }

    #[test]
    fn round2_destroyed_window_invalidates_the_shared_hwnd_and_skips_hide() {
        let cache = Arc::new(PanelHwnd(AtomicUsize::new(77)));
        let dispatcher_cache = cache.clone();
        assert_eq!(dispatcher_cache.cached(), Some(77));
        cache.with_live_panel(|| Some(51), |hwnd| {
            assert_eq!(hwnd, 51);
            Ok(())
        }).unwrap();
        cache.with_live_panel(|| None::<usize>, |_| panic!("hide fell back to the cached HWND")).unwrap();
        cache.invalidate();
        assert_eq!(dispatcher_cache.cached(), None);
        dispatcher_cache.with_live_panel(
            || -> Option<usize> { panic!("destroyed window may still be registered in Tauri") },
            |_| panic!("hide used a destroyed window"),
        ).unwrap();
    }

    #[test]
    fn copy_hotkey_rejects_lost_origin_before_show_or_focus() {
        for lose_during_show in [false, true] {
            struct WindowWithOrigin {
                origin: Arc<AtomicBool>,
                lose_during_show: bool,
                visible: AtomicBool,
                shows: AtomicUsize,
            }
            impl PanelWindow for WindowWithOrigin {
                fn publish(&self, _: &PanelSnapshot) -> Result<(), String> { Ok(()) }
                fn show(&self) -> Result<(), String> { panic!("copy hotkey must show without activation") }
                fn show_without_activation(&self) -> Result<(), String> {
                    self.shows.fetch_add(1, Ordering::Relaxed);
                    self.visible.store(true, Ordering::Relaxed);
                    if self.lose_during_show { self.origin.store(false, Ordering::Relaxed); }
                    Ok(())
                }
                fn focus(&self) -> Result<(), String> { panic!("the original foreground was lost") }
                fn hide(&self) -> Result<(), String> {
                    self.visible.store(false, Ordering::Relaxed);
                    Ok(())
                }
            }
            let panel = PanelSessions::new(true);
            let origin = Arc::new(AtomicBool::new(true));
            let window = WindowWithOrigin { origin: origin.clone(), lose_during_show, visible: AtomicBool::new(false),
                shows: AtomicUsize::new(0) };
            let probe = origin.clone();
            let session = panel.open_guarded_copy(&window, 0, Instant::now() + CAPTURE_BUDGET,
                Arc::new(move || probe.load(Ordering::Relaxed)), None)
                .unwrap().session_id.unwrap();
            if !lose_during_show { origin.store(false, Ordering::Relaxed); }
            assert!(panel.ready(&session, &window).is_err());
            assert_eq!(window.shows.load(Ordering::Relaxed), usize::from(lose_during_show));
            assert!(!window.visible.load(Ordering::Relaxed));
            assert_eq!(panel.snapshot().phase, "hidden");
        }
    }

    #[test]
    fn failed_handoff_hides_only_its_owned_window() {
        struct NativeWindow(AtomicBool);
        impl PanelWindow for NativeWindow {
            fn publish(&self, _: &PanelSnapshot) -> Result<(), String> { Ok(()) }
            fn show(&self) -> Result<(), String> { self.0.store(true, Ordering::Relaxed); Ok(()) }
            fn focus(&self) -> Result<(), String> { Ok(()) }
            fn hide(&self) -> Result<(), String> {
                ensure_hidden(|| self.0.load(Ordering::Relaxed), || self.0.store(false, Ordering::Relaxed))
            }
        }
        let panel = PanelSessions::new(true);
        let window = NativeWindow(AtomicBool::new(false));
        for replacement in [false, true] {
            let session = "a".repeat(32);
            panel.open_with_session_id(&window, session.clone(), panel.observation_revision().unwrap(),
                NativeEditorTarget::fixture(), Instant::now() + CAPTURE_BUDGET).unwrap();
            let NativePresentation::Begin { live, .. } = panel.start_native(&session).unwrap() else { panic!("handoff") };
            window.show_without_activation().unwrap();
            if replacement {
                let new = panel.open(&window).unwrap().session_id.unwrap();
                panel.ready(&new, &window).unwrap();
            }
            panel.fail_current(&session, &live, "handoff failed".into(), &window);
            assert_eq!(window.0.load(Ordering::Relaxed), replacement);
            assert_eq!(panel.snapshot().phase, if replacement { "ready" } else { "hidden" });
        }
    }

    #[test]
    fn round2_failed_presentation_returns_while_the_window_thread_is_blocked() {
        type Effect = Box<dyn FnOnce(&QueuedWindow) + Send>;
        struct QueuedWindow {
            visible: Arc<AtomicBool>,
            queue: std::sync::mpsc::Sender<Effect>,
        }
        impl PanelWindow for QueuedWindow {
            fn dispatch_effect(&self, effect: impl FnOnce(&Self) + Send + 'static) -> Result<(), String> {
                self.queue.send(Box::new(effect)).map_err(|e| e.to_string())
            }
            fn show(&self) -> Result<(), String> { self.visible.store(true, Ordering::Relaxed); Ok(()) }
            fn focus(&self) -> Result<(), String> { Ok(()) }
            fn hide(&self) -> Result<(), String> { self.visible.store(false, Ordering::Relaxed); Ok(()) }
            fn publish(&self, _: &PanelSnapshot) -> Result<(), String> { Ok(()) }
        }
        struct ImmediateWindow(Arc<AtomicBool>);
        impl PanelWindow for ImmediateWindow {
            fn show(&self) -> Result<(), String> { self.0.store(true, Ordering::Relaxed); Ok(()) }
            fn focus(&self) -> Result<(), String> { Ok(()) }
            fn hide(&self) -> Result<(), String> { self.0.store(false, Ordering::Relaxed); Ok(()) }
            fn publish(&self, _: &PanelSnapshot) -> Result<(), String> { Ok(()) }
        }
        for replace in [false, true] {
            let panel = PanelSessions::new(true);
            let visible = Arc::new(AtomicBool::new(false));
            let main = ImmediateWindow(visible.clone());
            let (queue, paused) = std::sync::mpsc::channel();
            let worker_window = QueuedWindow { visible: visible.clone(), queue };
            let session = "a".repeat(32);
            panel.open_with_session_id(&main, session.clone(), panel.observation_revision().unwrap(),
                NativeEditorTarget::fixture(), Instant::now() + CAPTURE_BUDGET).unwrap();
            let NativePresentation::Begin { live, .. } = panel.start_native(&session).unwrap() else { panic!("handoff") };
            main.show_without_activation().unwrap();
            let (returned, result) = std::sync::mpsc::channel();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let presentation_deadline = Instant::now();
                    let presentation = worker_window.run_effect_until(presentation_deadline, move |_| {
                        assert!(Instant::now() >= presentation_deadline);
                    });
                    assert!(presentation.is_err());
                    let error = panel.fail_current(&session, &live, "display timed out".into(), &worker_window);
                    returned.send(error).unwrap();
                });
                let presentation = paused.recv_timeout(Duration::from_secs(2)).unwrap();
                let hide = paused.recv_timeout(Duration::from_secs(2)).unwrap();
                let outcome = result.recv_timeout(Duration::from_millis(1500));
                if replace {
                    let next = panel.open(&main).unwrap().session_id.unwrap();
                    panel.ready(&next, &main).unwrap();
                }
                assert!(visible.load(Ordering::Relaxed));
                presentation(&worker_window);
                hide(&worker_window);
                assert_eq!(visible.load(Ordering::Relaxed), replace);
                let error = outcome.expect("cleanup waited for the blocked window thread");
                assert_eq!(error.code, ErrorCode::CleanupFailed);
                assert_eq!(error.message, "快捷面板操作未确认完成。");
            });
        }
    }

    #[test]
    fn a1_3_binding_switch_revokes_queued_dispatch_and_preserves_admitted_dispatch() {
        let gate = DispatchGate::default();
        let now = Instant::now();
        let old = gate.begin_hotkey(now, false).unwrap();
        assert!(gate.store_capture(old, now, HotkeyCapture::Desktop(None)));
        gate.discard_queued_hotkey();
        let current = gate.begin_hotkey(now, false).unwrap();
        assert!(gate.store_capture(current, now, HotkeyCapture::Desktop(None)));
        assert!(gate.take_capture(old, now).is_none());
        assert!(!gate.release(old));
        assert!(gate.take_capture(current, now).is_some());
        gate.discard_queued_hotkey();
        assert!(gate.commit(current, || Ok(())).is_ok());
        assert!(gate.release(current));
    }

    #[test]
    fn round2_default_copy_hotkey_opens_after_a_delayed_dispatch() {
        let gate = DispatchGate::default();
        let now = Instant::now();
        let ticket = gate.begin_hotkey(now, false).unwrap();
        assert!(gate.store_capture(ticket, now, HotkeyCapture::Desktop(None)));
        let late = now + Duration::from_secs(3);
        let was_busy = gate.begin_hotkey(late, false).is_none();
        let panel = PanelSessions::new(true);
        let window = Window::default();
        let capture = gate.take_capture(ticket, late);
        assert!(matches!(capture, Some(HotkeyCapture::Desktop(None))), "late copy dispatch was dropped");
        assert!(was_busy);
        let session = panel.open(&window).unwrap().session_id.unwrap();
        assert_eq!(panel.ready(&session, &window).unwrap().phase, "ready");
        assert!(gate.release(ticket));
        assert!(gate.begin_hotkey(late, false).is_some());
    }

    #[test]
    fn round2_native_dispatch_expires_at_500ms_without_admitting_late_closures() {
        let gate = DispatchGate::default();
        let now = Instant::now();
        let first = gate.begin_hotkey(now, true).unwrap();
        let first_deadline = now + Duration::from_millis(500);
        assert_eq!(first.deadline, Some(first_deadline));
        let target = NativeEditorTarget::fixture();
        let weak_target = Arc::downgrade(&target);
        assert!(gate.store_capture(first, now, HotkeyCapture::Native(Some(NativeCapture {
            version: CaptureVersion { deadline: first_deadline, panel_revision: 0, host_generation: 1 },
            target: NativeCaptureTarget::Editor("a".repeat(32), target),
        }))));
        assert!(gate.begin_hotkey(first_deadline - Duration::from_millis(1), true).is_none());
        let second = gate.begin_hotkey(first_deadline, true).unwrap();
        assert!(weak_target.upgrade().is_none(), "an expired queued capture must release its pipe before retry");
        assert!(gate.take_capture(first, first_deadline).is_none());
        assert!(!gate.release(first));
        assert!(gate.store_capture(second, first_deadline, HotkeyCapture::Native(None)));
        let second_deadline = second.deadline.unwrap();
        assert!(gate.take_capture(second, second_deadline).is_none());
        assert!(!gate.release(second));
        let third = gate.begin_hotkey(second_deadline, true).unwrap();
        assert!(gate.store_capture(third, second_deadline, HotkeyCapture::Native(None)));
        assert!(gate.take_capture(third, second_deadline).is_some());
        gate.seal();
        assert!(gate.begin_hotkey(third.deadline.unwrap(), true).is_none());
    }

    #[test]
    fn old_auto_hide_does_not_suppress_a_replacement_copy_panels_focus_loss() {
        let panel = PanelSessions::new(true);
        let window = Window::default();
        let first = panel.open(&window).unwrap().session_id.unwrap();
        panel.ready(&first, &window).unwrap();
        assert!(panel.mark_auto_hide(&first, 1));
        assert!(panel.focus_loss_session().is_none());
        panel.hide(&first, &window, false).unwrap();
        let second = panel.open(&window).unwrap().session_id.unwrap();
        panel.ready(&second, &window).unwrap();
        assert_eq!(panel.focus_loss_session().as_deref(), Some(second.as_str()));
        panel.hide_with_return(&second, &window, HideCause::FocusLoss).unwrap();
        assert_eq!(panel.snapshot().phase, "hidden");
        let third = panel.open(&window).unwrap().session_id.unwrap();
        panel.ready(&third, &window).unwrap();
        assert!(panel.mark_auto_hide(&third, 2));
        panel.clear_auto_hide(1);
        assert!(panel.focus_loss_session().is_none());
        panel.clear_auto_hide(2);
        let lost = panel.focus_loss_session().unwrap();
        panel.hide_with_return(&lost, &window, HideCause::FocusLoss).unwrap();
        assert_eq!(panel.snapshot().phase, "hidden");
    }

    #[test]
    fn manual_copy_action_binds_before_publishing_waiting() {
        struct Inspect<'a>(&'a crate::auto_paste_host::Host);
        impl PanelWindow for Inspect<'_> {
            fn hide(&self) -> Result<(),String> { Ok(()) }
            fn show(&self) -> Result<(),String> { Ok(()) }
            fn focus(&self) -> Result<(),String> { Ok(()) }
            fn publish(&self, panel:&PanelSnapshot) -> Result<(),String> {
                let snapshot = self.0.coordinator.snapshot();
                assert_eq!(snapshot.session_id, panel.session_id);
                assert!(!snapshot.eligible);
                Ok(())
            }
        }
        let host = crate::auto_paste_host::Host::new(true);
        let sessions = PanelSessions::new(true);
        let window = Inspect(&host);
        let generation = host.cancel();
        sessions.open_bound_desktop(&window, &host, generation, None, None, None, None).unwrap();
    }

    #[test]
    fn native_binding_precedes_waiting_and_duplicate_ready_uses_the_snapshot() {
        struct WindowWithHost<'a>(&'a crate::auto_paste_host::Host);
        impl PanelWindow for WindowWithHost<'_> {
            fn show(&self) -> Result<(), String> { panic!("native readiness does not use activating show") }
            fn focus(&self) -> Result<(), String> { panic!("native readiness does not use top-level focus") }
            fn hide(&self) -> Result<(), String> { Ok(()) }
            fn publish(&self, panel: &PanelSnapshot) -> Result<(), String> {
                let bound = self.0.coordinator.snapshot();
                assert_eq!(bound.session_id, panel.session_id);
                assert!(bound.eligible);
                Ok(())
            }
        }
        let host = crate::auto_paste_host::Host::new(true);
        let sessions = PanelSessions::new(true);
        let target = NativeEditorTarget::fixture();
        let id = "a".repeat(32);
        let window = WindowWithHost(&host);
        let revision = sessions.observation_revision().unwrap();
        let generation = host.cancel();
        let version = CaptureVersion {
            deadline: Instant::now() + CAPTURE_BUDGET, panel_revision: revision, host_generation: generation,
        };
        let snapshot = sessions.open_bound_native(&window, &host, id.clone(), version, target, None).unwrap();
        assert_eq!(snapshot.phase, "waiting");
        assert!(sessions.ready(&id, &window).is_err());
        let NativePresentation::Begin { live, .. } = sessions.start_native(&id).unwrap() else { panic!("expected presentation"); };
        assert!(matches!(sessions.start_native(&id).unwrap(), NativePresentation::Wait));
        let ready = sessions.finish_native(&id, &live, &window).unwrap();
        let NativePresentation::Ready(duplicate) = sessions.start_native(&id).unwrap() else { panic!("expected cached snapshot"); };
        assert_eq!(duplicate.revision, ready.revision);
    }

    #[test]
    fn native_binding_is_rolled_back_when_waiting_cannot_be_published() {
        let host = crate::auto_paste_host::Host::new(true);
        let sessions = PanelSessions::new(true);
        let window = Window::default();
        let revision = sessions.observation_revision().unwrap();
        window.fail.store(1, Ordering::SeqCst);
        let generation = host.cancel();
        let target = NativeEditorTarget::fixture();
        let version = CaptureVersion {
            deadline: Instant::now() + CAPTURE_BUDGET, panel_revision: revision, host_generation: generation,
        };
        assert!(sessions.open_bound_native(&window, &host, "a".repeat(32), version, target, None).is_err());
        assert!(!host.coordinator.snapshot().eligible);
        assert!(!host.generation_is(generation));
        assert_eq!(sessions.snapshot().phase, "hidden");
    }

    #[test]
    fn main_thread_rejects_an_expired_native_capture_before_publishing_waiting() {
        let host = crate::auto_paste_host::Host::new(true);
        let sessions = PanelSessions::new(true);
        let window = Window::default();
        let version = CaptureVersion {
            deadline: Instant::now(),
            panel_revision: sessions.observation_revision().unwrap(),
            host_generation: host.cancel(),
        };
        assert!(sessions.open_bound_native(&window, &host, "a".repeat(32), version, NativeEditorTarget::fixture(), None).is_err());
        assert!(!host.coordinator.snapshot().eligible);
        assert!(window.published.lock().unwrap().is_none());
    }

    fn observed_panel_fixture() -> (PanelSessions, Window, String) {
        let mut panel = PanelSessions::new(true);
        panel.editor_trace = Some(EditorPanelTrace::default());
        let window = Window::default();
        let snapshot = panel.open_with(&window, None, None, Some(ObservedEditor::expired_fixture())).unwrap();
        panel.state.lock().unwrap().phase = Phase::Ready;
        (panel, window, snapshot.session_id.unwrap())
    }

    fn editor_events(panel: &PanelSessions) -> Vec<EditorPanelEvent> {
        panel.editor_trace.as_ref().unwrap().recorded.lock().unwrap().clone()
    }

    #[test]
    fn manual_panel_observation_records_which_hide_claimed_the_session() {
        use EditorPanelEvent::*;
        for (cause, expected) in [
            (HideCause::FocusLoss, DismissedOnFocusLoss),
            (HideCause::WindowClose, DismissedOnWindowClose),
        ] {
            let (panel, window, session) = observed_panel_fixture();
            panel.dismiss_from(&window, cause);
            assert!(panel.hide_with_return(&session, &window, HideCause::Command).is_err());
            assert_eq!(editor_events(&panel), [Bound, expected, HideSessionRejected]);
        }

        let (panel, window, session) = observed_panel_fixture();
        let (hidden, editor) = panel.hide_with_return(&session, &window, HideCause::Command).unwrap();
        assert_eq!(hidden.phase, "hidden");
        assert!(editor.is_none(), "the expired fixture must still refuse return");
        panel.dismiss_from(&window, HideCause::FocusLoss);
        assert_eq!(editor_events(&panel), [Bound, HideObservationClaimed]);
    }

    #[test]
    fn manual_panel_copy_dismissal_revokes_editor_observation_without_claiming_return() {
        use EditorPanelEvent::*;
        let (panel, window, session) = observed_panel_fixture();

        let (hidden, editor) = panel.hide_with_return(&session, &window, HideCause::AfterCopy).unwrap();

        assert_eq!(hidden.phase, "hidden");
        assert!(editor.is_none());
        assert!(panel.state.lock().unwrap().editor.is_none());
        assert!(panel.hide_with_return(&session, &window, HideCause::Command).is_err());
        assert_eq!(editor_events(&panel), [Bound, DismissedAfterCopy, HideSessionRejected]);
    }

    #[test]
    fn manual_panel_superseded_hide_keeps_the_reopened_window_and_publication() {
        use std::sync::mpsc::{self, Receiver, SyncSender};
        use std::time::Duration;

        #[derive(Default)]
        struct VisibleWindow {
            visible: AtomicBool,
            published: Mutex<Option<PanelSnapshot>>,
        }
        impl PanelWindow for VisibleWindow {
            fn hide(&self) -> Result<(), String> {
                self.visible.store(false, Ordering::SeqCst);
                Ok(())
            }
            fn show(&self) -> Result<(), String> {
                self.visible.store(true, Ordering::SeqCst);
                Ok(())
            }
            fn focus(&self) -> Result<(), String> { Ok(()) }
            fn publish(&self, snapshot: &PanelSnapshot) -> Result<(), String> {
                *self.published.lock().unwrap() = Some(snapshot.clone());
                Ok(())
            }
        }

        struct PausedHide<'a> {
            window: &'a VisibleWindow,
            pending: SyncSender<()>,
            resume: Mutex<Option<Receiver<()>>>,
        }
        impl PanelWindow for PausedHide<'_> {
            fn run_effect<T: Send + 'static>(
                &self,
                effect: impl FnOnce(&Self) -> T + Send + 'static,
            ) -> Result<T, String> {
                if let Some(resume) = self.resume.lock().unwrap().take() {
                    self.pending.send(()).unwrap();
                    resume.recv_timeout(Duration::from_secs(5)).expect("replacement did not become ready");
                }
                Ok(effect(self))
            }
            fn hide(&self) -> Result<(), String> { self.window.hide() }
            fn show(&self) -> Result<(), String> { self.window.show() }
            fn focus(&self) -> Result<(), String> { self.window.focus() }
            fn publish(&self, snapshot: &PanelSnapshot) -> Result<(), String> { self.window.publish(snapshot) }
        }

        for cause in [HideCause::AfterCopy, HideCause::Command, HideCause::FocusLoss, HideCause::WindowClose, HideCause::Programmatic] {
            let panel = PanelSessions::new(true);
            let window = VisibleWindow::default();
            let first = panel.open(&window).unwrap().session_id.unwrap();
            panel.ready(&first, &window).unwrap();
            let (pending, paused) = mpsc::sync_channel(0);
            let (resume, resumed) = mpsc::sync_channel(1);
            let old_window = PausedHide { window: &window, pending, resume: Mutex::new(Some(resumed)) };

            let replacement = std::thread::scope(|scope| {
                let hide = scope.spawn(|| panel.hide_with_return(&first, &old_window, cause));
                paused.recv_timeout(Duration::from_secs(5)).expect("hide did not reach the window dispatcher");
                assert_eq!(panel.snapshot().phase, "hidden");
                let second = panel.open(&window).unwrap().session_id.unwrap();
                let ready = panel.ready(&second, &window).unwrap();
                assert!(window.visible.load(Ordering::SeqCst));
                resume.send(()).unwrap();
                let _ = hide.join().unwrap();
                ready
            });
            let current = panel.snapshot();
            let published = window.published.lock().unwrap().clone().unwrap();
            assert_eq!(current.session_id, replacement.session_id);
            assert_eq!(current.phase, "ready");
            assert_eq!((window.visible.load(Ordering::SeqCst), published.revision), (true, replacement.revision));
        }
    }

    #[test]
    fn manual_panel_observation_records_stopping_before_late_hide() {
        use EditorPanelEvent::*;
        let (panel, window, session) = observed_panel_fixture();
        panel.seal();
        assert!(panel.hide_with_return(&session, &window, HideCause::Command).is_err());
        assert_eq!(editor_events(&panel), [Bound, Stopping, HideSessionRejected]);
    }

    #[test]
    fn manual_panel_observation_trace_is_bounded_and_explicit() {
        let mut panel = PanelSessions::new(true);
        panel.trace_editor(EditorPanelEvent::HideCommandReceived);
        assert!(panel.editor_trace.is_none());
        panel.editor_trace = Some(EditorPanelTrace::default());
        for _ in 0..70 { panel.trace_editor(EditorPanelEvent::HideCommandReceived); }
        assert_eq!(editor_events(&panel).len(), 64);
    }
    #[test]fn native_ime_presentation_effects_can_cancel_without_holding_the_state_lock(){
        struct Reenter<'a>{panel:&'a PanelSessions,locked:AtomicUsize,focused:AtomicUsize}
        impl PanelWindow for Reenter<'_>{
            fn hide(&self)->Result<(),String>{Ok(())}
            fn publish(&self,_:&PanelSnapshot)->Result<(),String>{Ok(())}
            fn show(&self)->Result<(),String>{
                match self.panel.state.try_lock(){Ok(guard)=>drop(guard),Err(_)=>{self.locked.fetch_add(1,Ordering::SeqCst);return Err("state lock held during show".into());}}
                self.panel.dismiss(self);Ok(())
            }
            fn focus(&self)->Result<(),String>{self.focused.fetch_add(1,Ordering::SeqCst);Ok(())}
        }
        let p=PanelSessions::new(true);let w=Reenter{panel:&p,locked:AtomicUsize::new(0),focused:AtomicUsize::new(0)};
        let session=p.open(&w).unwrap().session_id.unwrap();assert!(p.ready(&session,&w).is_err());
        assert_eq!(w.locked.load(Ordering::SeqCst),0,"effects must not hold the reentrant session lock");
        assert_eq!(w.focused.load(Ordering::SeqCst),0);assert_eq!(p.snapshot().phase,"hidden");
    }
    fn dispatch_measurement() -> (Arc<crate::measurement::MeasureHost>, Arc<Mutex<Vec<u8>>>) {
        use crate::measurement::{self, MeasureArgs, MeasureHost};
        struct Clock;
        impl measurement::Clock for Clock {
            fn now(&self) -> measurement::Result<u64> { Ok(10) }
            fn frequency(&self) -> measurement::Result<u64> { Ok(10) }
        }
        struct Writer(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Writer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
        }
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let args = MeasureArgs { run_id: "test".into(), output: Default::default(), cold: 1, frequency: 10 };
        let host = MeasureHost::new(args, Arc::new(Clock), Box::new(Writer(bytes.clone()))).unwrap();
        (Arc::new(host), bytes)
    }

    fn dispatch_events(bytes: &Mutex<Vec<u8>>) -> Vec<serde_json::Value> {
        String::from_utf8(bytes.lock().unwrap().clone()).unwrap().lines()
            .map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    #[test]
    fn measurement_real_dispatch_gate_accounts_for_coalesced_and_pending_messages() {
        let (host, bytes) = dispatch_measurement();
        let pending = DispatchGate::default();
        let now = Instant::now();
        let first = pending.begin_hotkey(now, false).unwrap();
        let (attempt, tick) = measured_hotkey_admission(&host, vec![9, 10, 10], false).unwrap();
        assert!(pending.store_capture(first, now, HotkeyCapture::Desktop(None)));
        let late = now + Duration::from_secs(3);
        let busy = pending.begin_hotkey(late, false).is_none();
        assert!(busy);
        assert!(measured_hotkey_admission(&host, vec![10, 10], busy).is_none());
        assert!(pending.take_capture(first, late).is_some());
        host.panel_open(&attempt, tick, "a".repeat(32)).unwrap();
        let events = dispatch_events(&bytes);
        assert_eq!(events.iter().filter(|e| e["event"] == "native_hotkey_dequeued").count(), 5);
        assert_eq!(events.iter().filter(|e| e["reason"] == "coalesced").count(), 2);
        assert_eq!(events.iter().filter(|e| e["reason"] == "dispatch_busy").count(), 2);
        host.end().unwrap();
        assert!(pending.release(first));
        let dispatch = pending.begin_hotkey(late, false);
        assert!(dispatch.is_some(), "closed measurement must retain the ordinary UI dispatch");
        assert!(measured_hotkey_admission(&host, vec![10], dispatch.is_none()).is_none());
    }

    #[test]
    fn round2_native_dispatch_expiry_invalidates_only_its_measured_attempt() {
        for expire_on_poll in [false, true] {
            let (host, bytes) = dispatch_measurement();
            let gate = DispatchGate::default();
            let now = Instant::now();
            let ticket = gate.begin_hotkey(now, true).unwrap();
            let (old, tick) = measured_hotkey_admission(&host, vec![10], false).unwrap();
            gate.track_measurement(ticket, host.clone(), old.clone());
            assert!(gate.store_capture(ticket, now, HotkeyCapture::Native(None)));
            let deadline = ticket.deadline.unwrap();
            gate.expire(deadline - Duration::from_millis(1));
            assert!(!dispatch_events(&bytes).iter().any(|e| e["event"] == "invalid"));
            if expire_on_poll {
                gate.expire(deadline);
                assert_eq!(host.panel_open(&old, tick, "a".repeat(32)), Err(crate::measurement::MeasureError::Stale));
            }
            let fresh = gate.begin_hotkey(deadline, true).unwrap();
            let (next, tick) = measured_hotkey_admission(&host, vec![10], false).unwrap();
            gate.track_measurement(fresh, host.clone(), next.clone());
            assert!(gate.take_capture(ticket, deadline).is_none());
            assert!(gate.store_capture(fresh, deadline, HotkeyCapture::Native(None)));
            assert!(gate.take_capture(fresh, deadline).is_some());
            host.panel_open(&next, tick, "b".repeat(32)).unwrap();
            assert!(gate.release(fresh));
            let events = dispatch_events(&bytes);
            let invalid: Vec<_> = events.iter().filter(|e| e["event"] == "invalid").collect();
            assert_eq!(invalid.len(), 1);
            assert_eq!(invalid[0]["attempt"], old);
            assert_eq!(invalid[0]["reason"], "dispatch_timeout");
        }
    }
    #[test]
    fn round5_hotkey_waits_for_expired_native_capture_to_be_revoked() {
        use std::sync::mpsc::sync_channel;

        for native_editor in [true, false] {
            let gate = DispatchGate::default();
            let target = NativeEditorTarget::fixture();
            let now = Instant::now();
            let old = gate.begin_hotkey(now, true).unwrap();
            let deadline = old.deadline.unwrap();
            let capture = HotkeyCapture::Native(Some(NativeCapture {
                version: CaptureVersion { deadline, panel_revision: 0, host_generation: 0 },
                target: NativeCaptureTarget::Editor("a".repeat(32), target.clone()),
            }));
            assert!(gate.store_capture(old, now, capture));
            let expired = gate.state.lock().unwrap().take_expired(deadline).unwrap();

            let replacement = std::thread::scope(|scope| {
                let (in_revoke, revoking) = sync_channel(0);
                let (resume, resumed) = sync_channel(0);
                let (saw_revoking, observed) = sync_channel(0);
                let gate = &gate;
                let revoker = scope.spawn(move || gate.revoke_expired(expired, |target| {
                    in_revoke.send(()).unwrap();
                    resumed.recv_timeout(Duration::from_secs(2)).unwrap();
                    let state = gate.state.lock().unwrap();
                    assert!(state.revoking);
                    assert!(state.pending.is_none(), "replacement was admitted before revocation");
                    drop(state);
                    target.revoke();
                }));
                revoking.recv_timeout(Duration::from_secs(2)).unwrap();
                let next = scope.spawn(move || {
                    let started = Instant::now().max(deadline);
                    let ticket = gate.begin_hotkey_with(started, native_editor, || {
                        saw_revoking.send(()).unwrap();
                    });
                    (ticket, started)
                });
                observed.recv_timeout(Duration::from_secs(2)).unwrap();
                assert!(!target.fixture_revoked());
                resume.send(()).unwrap();
                revoker.join().unwrap();
                let (replacement, started) = next.join().unwrap();
                let replacement = replacement.expect("hotkey should be admitted after revocation");
                assert_eq!(replacement.deadline, native_editor.then(|| started + CAPTURE_BUDGET));
                replacement
            });

            assert!(target.fixture_revoked());
            assert!(!gate.release(old));
            assert!(gate.release(replacement));
        }
    }

    #[test]
    fn round4_taken_native_capture_is_revoked_before_replacement_connects() {
        let (measure, bytes) = dispatch_measurement();
        let gate = DispatchGate::default();
        let host = crate::auto_paste_host::Host::new(true);
        let panel = PanelSessions::new(true);
        let window = Window::default();
        let generation = host.cancel();
        let now = Instant::now();
        let old_ticket = gate.begin_hotkey(now, true).unwrap();
        let candidate = |ticket: DispatchTicket, id: &str, target| HotkeyCapture::Native(Some(NativeCapture {
            version: CaptureVersion {
                deadline: ticket.deadline.unwrap(), panel_revision: 0, host_generation: generation,
            },
            target: NativeCaptureTarget::Editor(id.repeat(32), target),
        }));
        let install = |ticket, capture| {
            let HotkeyCapture::Native(Some(NativeCapture {
                version, target: NativeCaptureTarget::Editor(id, target),
            })) = capture else { panic!("expected native editor capture"); };
            panel.open_bound_native(&window, &host, id, version, target, Some((&gate, ticket)))
        };
        let (old_attempt, old_tick) = measured_hotkey_admission(&measure, vec![10], false).unwrap();
        gate.track_measurement(old_ticket, measure.clone(), old_attempt.clone());
        let old_target = NativeEditorTarget::fixture();
        assert!(gate.store_capture(old_ticket, now, candidate(old_ticket, "a", old_target.clone())));
        let old_capture = gate.take_capture(old_ticket, now).unwrap();

        let deadline = old_ticket.deadline.unwrap();
        assert!(gate.begin_hotkey(deadline - Duration::from_millis(1), true).is_none());
        assert!(!old_target.fixture_revoked());
        let next_ticket = gate.begin_hotkey(deadline, true);
        assert!(old_target.fixture_revoked(), "replacement capture would contend with the old pipe");
        let next_measurement = measured_hotkey_admission(&measure, vec![10], next_ticket.is_none());
        let next_ticket = next_ticket.expect("a taken capture still expires before installation");
        let (next_attempt, next_tick) = next_measurement.unwrap();
        gate.track_measurement(next_ticket, measure.clone(), next_attempt.clone());
        let before = host.coordinator.snapshot().revision;
        assert!(install(old_ticket, old_capture).is_err());
        assert_eq!(host.coordinator.snapshot().revision, before);
        assert!(window.published.lock().unwrap().is_none());
        assert!(gate.commit::<()>(old_ticket, || panic!("expired dispatch reached completion")).is_err());
        assert_eq!(measure.panel_open(&old_attempt, old_tick, "a".repeat(32)), Err(crate::measurement::MeasureError::Stale));
        assert!(!gate.release(old_ticket));
        let next_target = NativeEditorTarget::fixture();
        assert!(gate.store_capture(next_ticket, deadline, candidate(next_ticket, "b", next_target.clone())));
        let next = install(next_ticket, gate.take_capture(next_ticket, deadline).unwrap()).unwrap();
        let next_session = next.session_id.unwrap();
        assert_eq!(next_session, "b".repeat(32));
        assert_eq!(host.coordinator.snapshot().session_id.as_deref(), Some(next_session.as_str()));
        assert!(gate.begin_hotkey(next_ticket.deadline.unwrap(), true).is_none());
        measure.panel_open(&next_attempt, next_tick, next_session).unwrap();
        assert!(gate.release(next_ticket));
        assert!(!next_target.fixture_revoked(), "releasing a committed ticket must leave its target live");

        let events = dispatch_events(&bytes);
        let invalid: Vec<_> = events.iter().filter(|event| event["event"] == "invalid").collect();
        assert_eq!(invalid.len(), 1);
        assert_eq!(invalid[0]["attempt"], old_attempt);
        assert_eq!(invalid[0]["reason"], "dispatch_timeout");
        assert!(!events.iter().any(|event| event["reason"] == "dispatch_busy"));
    }
    #[derive(Default)]struct Window {fail:AtomicUsize,shown:AtomicUsize,focused:AtomicUsize,published:Mutex<Option<PanelSnapshot>>}
    impl PanelWindow for Window {
        fn hide(&self)->Result<(),String>{if self.fail.load(Ordering::SeqCst)==1{Err("hide failed".into())}else{Ok(())}}
        fn show(&self)->Result<(),String>{self.shown.fetch_add(1,Ordering::SeqCst);if self.fail.load(Ordering::SeqCst)==2{Err("show failed".into())}else{Ok(())}}
        fn focus(&self)->Result<(),String>{self.focused.fetch_add(1,Ordering::SeqCst);if self.fail.load(Ordering::SeqCst)==3{Err("focus failed".into())}else{Ok(())}}
        fn publish(&self, snapshot: &PanelSnapshot) -> Result<(), String> {
            if self.fail.load(Ordering::SeqCst) == 4 { return Err("publish failed".into()); }
            *self.published.lock().unwrap() = Some(snapshot.clone());
            Ok(())
        }
    }
    #[test]
    fn manual_panel_editor_observation_recognizes_only_the_current_revision() {
        let panel = PanelSessions::new(true);
        let window = Window::default();
        let attempt = panel.observation_revision().unwrap();
        let first = panel.open_with(&window, None, Some(attempt), None).unwrap();
        assert!(panel.open_with(&window, None, Some(attempt), None).is_err());
        assert_eq!(panel.snapshot().session_id, first.session_id);
        assert!(panel.auto_presentation(first.session_id.as_deref().unwrap()).unwrap().is_none());
        assert_eq!(window.shown.load(Ordering::SeqCst), 0);
        panel.ready(first.session_id.as_deref().unwrap(), &window).unwrap();
        let pending = panel.observation_revision().unwrap();
        panel.seal();
        assert_eq!(panel.observation_revision(), None);
        assert!(panel.open_with(&window, None, Some(pending), None).is_err());
        assert_eq!(window.shown.load(Ordering::SeqCst), 1);
    }
    fn native_ime_auto()->(crate::native_ime_gate::Source,Arc<Presentation>){
        struct Watch;impl crate::auto_paste::TargetValidity for Watch{fn valid(&self)->bool{true}}
        let f=crate::auto_paste::Observation{target:crate::auto_paste::Target{window:1,focus:2,pid:3,tid:4,created:5,control:vec![6]},normal:true,same_desktop:true,editable_edge:true,ime:crate::auto_paste::Ime::Unknown,watch_valid:true};
        let source=crate::native_ime_gate::Source::test_ready(f.target.clone());
        let p=Presentation::capture(source.clone(),&f,Arc::new(Watch),Instant::now()+std::time::Duration::from_secs(2)).unwrap();(source,p)
    }
    #[test]fn native_ime_auto_ready_requires_the_real_present_permit_and_keeps_wire_shape(){
        let p=PanelSessions::new(true);let w=Window::default();let(_,auto)=native_ime_auto();let session=p.open_auto(&w,auto.clone()).unwrap().session_id.unwrap();
        assert!(p.ready(&session,&w).is_err());
        let crate::native_ime_gate::Prepare::Permit(permit)=auto.prepare()else{panic!("present qualification required")};
        assert!(matches!(auto.prepare(),crate::native_ime_gate::Prepare::Pending));
        let result=p.present_auto(&session,&w,&permit).unwrap();assert_eq!(result.phase,"ready");assert_eq!(w.shown.load(Ordering::SeqCst),1);assert_eq!(w.focused.load(Ordering::SeqCst),1);
        assert_eq!(p.present_auto(&session,&w,&permit).unwrap().phase,"ready");assert_eq!(w.shown.load(Ordering::SeqCst),1);
        assert_eq!(serde_json::to_value(result).unwrap().as_object().unwrap().len(),5);
        assert!(auto.source().available());
    }
    #[test]fn native_ime_late_ui_permit_after_cancel_dirty_or_new_session_cannot_show(){
        for action in 0..3{let p=PanelSessions::new(true);let w=Window::default();let(source,auto)=native_ime_auto();let session=p.open_auto(&w,auto.clone()).unwrap().session_id.unwrap();
            let crate::native_ime_gate::Prepare::Permit(permit)=auto.prepare()else{panic!("permit")};
            let next=match action{0=>{p.hide(&session,&w,false).unwrap();None},1=>{source.dirty();None},_=>Some(p.open(&w).unwrap().session_id.unwrap())};
            assert!(p.present_auto(&session,&w,&permit).is_err());assert_eq!(w.shown.load(Ordering::SeqCst),0);assert_eq!(w.focused.load(Ordering::SeqCst),0);
            if let Some(next)=next{assert_eq!(p.snapshot().session_id,Some(next));}
        }
    }
    #[test]fn native_ime_presenting_projects_waiting_and_focus_loss_cancels_before_focus(){
        struct Lost<'a>{p:&'a PanelSessions,focus:AtomicUsize}
        impl PanelWindow for Lost<'_>{fn hide(&self)->Result<(),String>{Ok(())}fn publish(&self,_:&PanelSnapshot)->Result<(),String>{Ok(())}
            fn show(&self)->Result<(),String>{assert!(self.p.presentation_active());assert_eq!(self.p.snapshot().phase,"waiting");self.p.dismiss(self);Ok(())}
            fn focus(&self)->Result<(),String>{self.focus.fetch_add(1,Ordering::SeqCst);Ok(())}}
        let p=PanelSessions::new(true);let w=Lost{p:&p,focus:AtomicUsize::new(0)};let(_,auto)=native_ime_auto();let session=p.open_auto(&w,auto.clone()).unwrap().session_id.unwrap();
        let crate::native_ime_gate::Prepare::Permit(permit)=auto.prepare()else{panic!("permit")};
        assert!(p.present_auto(&session,&w,&permit).is_err());assert_eq!(w.focus.load(Ordering::SeqCst),0);assert_eq!(p.snapshot().phase,"hidden");
    }
    #[test]fn manual_panel_session_rejects_missing_old_forged_not_ready_hidden_and_stopping(){
        let p=PanelSessions::new(true);let w=Window::default();let writes=AtomicUsize::new(0);
        let attempt=|session:&str|p.admit(session,||writes.fetch_add(1,Ordering::SeqCst));
        assert!(attempt("forged").is_err());
        let a=p.open(&w).unwrap().session_id.unwrap();assert!(attempt(&a).is_err());
        p.ready(&a,&w).unwrap();assert!(attempt("forged").is_err());assert!(attempt(&a).is_ok());
        let b=p.open(&w).unwrap().session_id.unwrap();assert_ne!(a,b);assert!(attempt(&a).is_err());assert!(p.ready(&a,&w).is_err());
        p.ready(&b,&w).unwrap();assert!(p.hide(&a,&w,false).is_err());p.hide(&b,&w,false).unwrap();assert!(attempt(&b).is_err());
        let c=p.open(&w).unwrap().session_id.unwrap();p.stop(&w,Instant::now()+Duration::from_secs(1)).unwrap();assert!(p.ready(&c,&w).is_err());assert!(attempt(&c).is_err());assert!(p.open(&w).is_err());assert_eq!(writes.load(Ordering::SeqCst),1);
    }
    #[test]fn manual_panel_show_focus_hide_and_notification_fail_closed(){for fail in 1..=4{let p=PanelSessions::new(true);let w=Window::default();let session=p.open(&w).unwrap().session_id.unwrap();w.fail.store(fail,Ordering::SeqCst);if fail==1{assert!(p.hide(&session,&w,false).is_err());}else{assert!(p.ready(&session,&w).is_err());}assert!(p.admit(&session,||()).is_err());assert!(p.snapshot().error.is_some());}}
    #[test]fn manual_panel_late_ready_never_shows_or_focuses(){let p=PanelSessions::new(true);let w=Window::default();let a=p.open(&w).unwrap().session_id.unwrap();let b=p.open(&w).unwrap().session_id.unwrap();assert!(p.ready(&a,&w).is_err());assert_eq!(w.shown.load(Ordering::SeqCst),0);p.hide(&b,&w,false).unwrap();assert!(p.ready(&b,&w).is_err());assert_eq!(w.focused.load(Ordering::SeqCst),0);}
    #[test]
    fn manual_panel_hide_failure_revokes_session_and_publishes_the_copy_context() {
        for (after_copy, expected) in [
            (false, "hide failed"),
            (true, "已复制，面板隐藏失败。可手动切回粘贴，或重新打开快捷面板。"),
        ] {
            let panel = PanelSessions::new(true);
            let window = Window::default();
            let session = panel.open(&window).unwrap().session_id.unwrap();
            panel.ready(&session, &window).unwrap();
            window.fail.store(1, Ordering::SeqCst);

            let error = panel.hide(&session, &window, after_copy).unwrap_err();
            assert_eq!(error.code, ErrorCode::CleanupFailed);
            assert!(panel.admit(&session, || panic!("revoked session admitted")).is_err());
            let published = window.published.lock().unwrap().clone().unwrap();
            assert!(published.session_id.is_none());
            assert_eq!(published.phase, "hidden");
            assert_eq!(published.error.as_deref(), Some(expected));

            window.fail.store(0, Ordering::SeqCst);
            let reopened = panel.open(&window).unwrap();
            assert!(reopened.error.is_none());
            let next = reopened.session_id.unwrap();
            panel.ready(&next, &window).unwrap();
            assert!(panel.hide(&session, &window, true).is_err());
            assert!(panel.snapshot().error.is_none());
            assert_eq!(panel.snapshot().session_id.as_deref(), Some(next.as_str()));
            panel.seal();
            assert!(panel.hide(&next, &window, true).is_err());
            assert_eq!(panel.snapshot().phase, "stopping");
        }
    }
    #[test]fn manual_panel_shared_strict_contract(){let fixture:serde_json::Value=serde_json::from_str(include_str!("../../tests/fixtures/contracts/manual_panel.json")).unwrap();for c in fixture["sessions"].as_array().unwrap(){assert_eq!(crate::contracts::parse_panel_session(&c["value"]).is_ok(),c["valid"].as_bool().unwrap());}for c in fixture["copies"].as_array().unwrap(){assert_eq!(crate::contracts::parse_panel_copy(&c["value"]).is_ok(),c["valid"].as_bool().unwrap());}}
    #[test]fn manual_panel_unavailable_and_failed_stop_keep_closed_authority(){let p=PanelSessions::new(false);let w=Window::default();assert!(p.snapshot().error.is_some());assert!(p.open(&w).is_err());assert!(p.admit("forged",||panic!("unavailable")).is_err());let p=PanelSessions::new(true);let id=p.open(&w).unwrap().session_id.unwrap();p.ready(&id,&w).unwrap();p.ready(&id,&w).unwrap();assert_eq!(w.focused.load(Ordering::SeqCst),1,"duplicate ready must not steal focus");let deadline=Instant::now()+Duration::from_secs(1);w.fail.store(1,Ordering::SeqCst);assert!(p.stop(&w,deadline).is_err());assert!(p.admit(&id,||panic!("stopped")).is_err());assert!(p.open(&w).is_err());w.fail.store(0,Ordering::SeqCst);p.stop(&w,deadline).unwrap();p.stop(&w,deadline).unwrap();}
    #[test]fn manual_panel_admission_and_hide_share_one_lock(){let p=std::sync::Arc::new(PanelSessions::new(true));let w=std::sync::Arc::new(Window::default());let a=p.open(&*w).unwrap().session_id.unwrap();p.ready(&a,&*w).unwrap();let(entered,rx)=std::sync::mpsc::channel();let(release,go)=std::sync::mpsc::channel();let pp=p.clone();let aa=a.clone();let copy=std::thread::spawn(move||pp.admit(&aa,||{entered.send(()).unwrap();go.recv().unwrap();}));rx.recv().unwrap();assert!(p.state.try_lock().is_err());release.send(()).unwrap();copy.join().unwrap().unwrap();p.hide(&a,&*w,false).unwrap();assert!(p.admit(&a,||panic!("no late side effect")).is_err());}
}
