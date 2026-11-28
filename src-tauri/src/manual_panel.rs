//! Session decisions shared by the real adapter and synthetic tests.
#[cfg(not(test))]
use std::io::Write;
use std::sync::{Mutex,Arc,Condvar,atomic::{AtomicBool,AtomicU8,Ordering}};
use crate::contracts::{ContractError,ContractResult,ErrorCode};
use crate::native_ime_gate::{Presentation,PresentPermit};
use crate::auto_paste::editor::broker::{EditorPairing, windows::{observe_editor, ObservedEditor, ReturnFailure}};
use serde::Serialize;
use std::time::Instant;
#[derive(Debug,Clone,Serialize)]
pub struct PanelSnapshot { pub revision:String,pub session_id:Option<String>,pub phase:String,pub hotkey:String,pub error:Option<String> }
#[derive(Clone,Copy,PartialEq,Eq)]
enum Phase { Hidden,Waiting,Presenting,Ready,Stopping,Unavailable }
struct State { revision:u64,session:Option<String>,phase:Phase,hotkey:String,error:Option<String>,live:Arc<AtomicBool>,auto:Option<Arc<Presentation>>,editor:Option<ObservedEditor> }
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
    fn hide(&self)->Result<(),String>;
    fn show(&self)->Result<(),String>;
    fn focus(&self)->Result<(),String>;
    fn focus_guarded(&self,live:&dyn Fn()->bool)->Result<(),String>{if !live(){return Err("presentation revoked".into());}self.focus()}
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
    pub fn new(available:bool)->Self{Self{state:Arc::new(Mutex::new(State{revision:0,session:None,phase:if available{Phase::Hidden}else{Phase::Unavailable},hotkey:"not_started".into(),error:if available{None}else{Some("快捷面板创建失败，主窗口仍可使用。".into())},live:Arc::new(AtomicBool::new(false)),auto:None,editor:None})),changed:Condvar::new(),editor_trace:None}}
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
        let(snapshot,live,retired)={let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());
            if matches!(s.phase,Phase::Stopping|Phase::Unavailable)||expected_revision.is_some_and(|r|r!=s.revision){return Err(denied());}
            let id=uuid::Uuid::new_v4().simple().to_string();if auto.as_ref().is_some_and(|p|!p.bind_panel(&id)){return Err(denied());}
            if s.editor.is_some() { self.trace_editor(EditorPanelEvent::Replaced); }
            s.revoke();let retired=s.auto.take();s.auto=auto;s.editor=editor;s.live=Arc::new(AtomicBool::new(true));s.session=Some(id);s.phase=Phase::Waiting;s.error=None;s.revision+=1;
            if s.editor.is_some() { self.trace_editor(EditorPanelEvent::Bound); }
            (s.snapshot(),s.live.clone(),retired)};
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
    pub fn ready(&self,session:&str,window:&impl PanelWindow)->ContractResult<PanelSnapshot>{self.present(session,window,None)}
    pub(crate) fn present_auto(&self,session:&str,window:&impl PanelWindow,permit:&PresentPermit)->ContractResult<PanelSnapshot>{self.present(session,window,Some(permit))}
    fn present(&self,session:&str,window:&impl PanelWindow,permit:Option<&PresentPermit>)->ContractResult<PanelSnapshot>{
        let (live,editor_valid,auto)={let mut s=self.state.lock().unwrap_or_else(|e|e.into_inner());
            if s.session.as_deref()!=Some(session){return Err(denied());}
            match (&s.auto,permit){(None,None)=>{},(Some(p),Some(token)) if token.belongs_to(p)=>{},_=>return Err(denied())}
            if s.phase==Phase::Ready{return Ok(s.snapshot());}if s.phase!=Phase::Waiting{return Err(denied());}
            s.phase=Phase::Presenting;s.revision+=1;(s.live.clone(),s.editor.as_ref().is_none_or(ObservedEditor::still_foreground),s.auto.clone())};
        let live_effect=||self.current(session,&live)&&permit.is_none_or(|p|p.effects_valid());
        if !editor_valid||!live_effect()||permit.is_some_and(|p|!p.consume()){return Err(self.fail_current(session,&live,"presentation revoked".into(),window));}
        let shown = window.run_effect({
            let live = live.clone();
            move |window| {
                let live_effect = || live.load(Ordering::Acquire) && auto.as_ref().is_none_or(|p| p.effects_valid());
                if !live_effect() { return Err("presentation revoked".into()); }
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
            let _ = window.run_effect(move |window| {
                let owns = state.lock().unwrap_or_else(|e| e.into_inner()).hidden_by(&live);
                if owns { let _ = window.hide(); }
                let _ = Self::publish_current(&state, window, &snapshot);
            });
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
    pub(crate) fn presentation_active(&self)->bool{matches!(self.state.lock().unwrap_or_else(|e|e.into_inner()).phase,Phase::Presenting|Phase::Ready)}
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
    pub fn stop(&self, window: &impl PanelWindow) -> ContractResult<()> {
        self.seal();
        let result = window.hide();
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
    fn bind_waiting<T>(&self,session:&str,bind:impl FnOnce()->T)->ContractResult<T>{let s=self.state.lock().unwrap_or_else(|e|e.into_inner());if s.phase!=Phase::Waiting||s.session.as_deref()!=Some(session){return Err(denied());}Ok(bind())}
}

/// Tauri is only the effects adapter; all session decisions above are shared with tests.
pub struct TauriPanelWindow(pub tauri::AppHandle);
impl PanelWindow for TauriPanelWindow {
    fn dispatch_effect(&self, effect: impl FnOnce(&Self) + Send + 'static) -> Result<(), String> {
        let window = Self(self.0.clone());
        self.0.run_on_main_thread(move || effect(&window))
            .map_err(|_| "快捷面板操作派发失败。".into())
    }
    fn hide(&self)->Result<(),String>{use tauri::Manager;if let Some(m)=self.0.try_state::<crate::measurement::Measurement>(){if let Some(host)=&m.0{let _=host.panel_hiding();}}if let Some(w)=self.0.get_webview_window("quick-panel"){w.hide().map_err(|_|"快捷面板隐藏失败。".into())}else{Ok(())}}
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
    fn publish(&self,snapshot:&PanelSnapshot)->Result<(),String>{use tauri::Emitter;self.0.emit("manual_panel_changed",snapshot).map_err(|_|"快捷面板状态通知失败。".into())}
}
pub struct PanelHost {
    pub auto_paste:crate::auto_paste_host::Host,
    pub auto_hiding:std::sync::atomic::AtomicBool,
    pub sessions:PanelSessions,
    pub window:TauriPanelWindow,
    pub hotkey:Mutex<Option<crate::platform::hotkey::HotkeyOwner>>,
    dispatch_pending:std::sync::atomic::AtomicBool,
    editor_observation: Option<EditorPairing>,
}

enum HotkeyCapture {
    Desktop(Option<crate::auto_paste::Observation>),
    Editor(Option<(u64, ObservedEditor)>),
}
fn measured_hotkey_admission(host:&crate::measurement::MeasureHost,ticks:Vec<u64>,pending:&std::sync::atomic::AtomicBool)->(bool,Option<(String,u64)>){
    use std::sync::atomic::Ordering;
    let busy=pending.swap(true,Ordering::AcqRel);let mut accepted=None;
    for(index,tick)in ticks.into_iter().enumerate(){let reason=if busy{Some("dispatch_busy")}else if index>0{Some("coalesced")}else{None};if let Ok(attempt)=host.hotkey(tick,reason){if reason.is_none(){accepted=Some((attempt,tick));}}}
    (!busy,accepted)
}
impl PanelHost {
    pub fn new(handle:tauri::AppHandle,available:bool,auto_paste:bool)->Self{Self{auto_paste:crate::auto_paste_host::Host::new(auto_paste),auto_hiding:std::sync::atomic::AtomicBool::new(false),sessions:PanelSessions::new(available),window:TauriPanelWindow(handle),hotkey:Mutex::new(None),dispatch_pending:std::sync::atomic::AtomicBool::new(false),editor_observation:None}}
    pub(crate) fn with_editor_observation(mut self, pairing: Option<EditorPairing>) -> Self {
        if pairing.is_some() { self.sessions.editor_trace = Some(EditorPanelTrace::default()); }
        self.editor_observation = pairing;
        self
    }
    pub fn open_manual(&self)->ContractResult<PanelSnapshot>{self.auto_paste.cancel();self.open_copy_panel(None,None)}

    fn open_copy_panel(&self, expected_revision: Option<u64>, editor: Option<ObservedEditor>) -> ContractResult<PanelSnapshot> {
        self.auto_hiding.store(false, Ordering::Release);
        let snapshot = self.sessions.open_with(&self.window, None, expected_revision, editor)?;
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
    fn panel_hwnd(&self) -> Option<usize> {
        use tauri::Manager;
        self.window.0.get_webview_window("quick-panel")?.hwnd().ok().map(|handle| handle.0 as usize)
    }
    fn capture_target(&self)->Option<crate::auto_paste::Observation>{let deadline=Instant::now()+std::time::Duration::from_secs(2);self.auto_paste.capture(self.panel_hwnd()?,deadline)}
    fn capture_hotkey(&self) -> HotkeyCapture {
        let Some(pairing) = &self.editor_observation else {
            return HotkeyCapture::Desktop(self.capture_target());
        };
        let captured = self.sessions.observation_revision().and_then(|revision| {
            let live = || self.sessions.observation_revision() == Some(revision);
            observe_editor(pairing, self.panel_hwnd()?, &live).ok().map(|editor| (revision, editor))
        });
        HotkeyCapture::Editor(captured)
    }

    fn open_after_capture(&self, capture: HotkeyCapture) -> ContractResult<PanelSnapshot> {
        match capture {
            HotkeyCapture::Desktop(observation) => self.open_hotkey(observation),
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
        self.auto_hiding.store(false,Ordering::Release);
        let snapshot=if enabled{self.sessions.open_auto(&self.window,self.auto_paste.presentation().ok_or_else(denied)?)?}else{self.sessions.open(&self.window)?};
        if let Some(id)=&snapshot.session_id{let retired=self.sessions.bind_waiting(id,||self.auto_paste.coordinator.bind_deferred(id,observation))?;drop(retired);use tauri::Emitter;let _=self.window.0.emit("auto_paste_changed",self.auto_paste.coordinator.snapshot());}Ok(snapshot)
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
    pub fn start_hotkey(self:&std::sync::Arc<Self>){
        use tauri::Manager;
        if let Some(measurement)=self.window.0.try_state::<crate::measurement::Measurement>(){if measurement.0.is_some(){self.start_measured_hotkey(measurement.inner().clone());return;}}
        use std::sync::{Arc,atomic::Ordering};let weak=Arc::downgrade(self);let report=weak.clone();
        let(owner,result)=crate::platform::hotkey::HotkeyOwner::start(Box::new(crate::platform::hotkey::WindowsHotkey),Arc::new(move||{
            if let Some(panel)=weak.upgrade(){if panel.dispatch_pending.swap(true,Ordering::AcqRel){return;}let capture=panel.capture_hotkey();let target=panel.clone();if panel.window.0.run_on_main_thread(move||{if target.open_after_capture(capture).is_err(){target.sessions.hotkey("ready",Some("原目标未取得回贴资格，请从主窗口打开面板浏览或复制。".into()),&target.window);}target.dispatch_pending.store(false,Ordering::Release);}).is_err(){panel.dispatch_pending.store(false,Ordering::Release);panel.sessions.hotkey("failed",Some("快捷键派发失败，可使用主窗口入口。".into()),&panel.window);}}
        }),Arc::new(move|error|{if let Some(panel)=report.upgrade(){panel.sessions.hotkey("failed",Some(error),&panel.window);}}));
        *self.hotkey.lock().unwrap_or_else(|e|e.into_inner())=Some(owner);
        self.sessions.hotkey(if result.is_ok(){"ready"}else{"failed"},result.err(),&self.window);
    }
    fn start_measured_hotkey(self:&std::sync::Arc<Self>,measurement:crate::measurement::Measurement){
        use std::sync::{Arc,atomic::Ordering};let weak=Arc::downgrade(self);let report=weak.clone();let failures=measurement.clone();
        let(owner,result)=crate::platform::hotkey::HotkeyOwner::start_measured(Box::new(crate::platform::hotkey::WindowsHotkey),Arc::new(move|ticks|{
            if let Some(panel)=weak.upgrade(){
                let Some(host)=&measurement.0 else{return;};let(dispatch,accepted)=measured_hotkey_admission(host,ticks,&panel.dispatch_pending);
                if !dispatch{return;}
                let capture=panel.capture_hotkey();let target=panel.clone();let m=measurement.clone();
                if panel.window.0.run_on_main_thread(move||{match target.open_after_capture(capture){Ok(snapshot)=>{if let(Some(host),Some(session),Some((attempt,tick)))=(&m.0,snapshot.session_id,accepted){if host.panel_open(&attempt,tick,session).is_err(){m.invalidate_window("quick-panel","open_failed");}}},Err(_)=>m.invalidate_window("quick-panel","open_failed")};target.dispatch_pending.store(false,Ordering::Release);}).is_err(){panel.dispatch_pending.store(false,Ordering::Release);measurement.invalidate_window("quick-panel","dispatch_failed");panel.sessions.hotkey("failed",Some("快捷键派发失败，可使用主窗口入口。".into()),&panel.window);}
            }
        }),Arc::new(move|error|{failures.fail();if let Some(panel)=report.upgrade(){panel.sessions.hotkey("failed",Some(error),&panel.window);}}));
        *self.hotkey.lock().unwrap_or_else(|e|e.into_inner())=Some(owner);self.sessions.hotkey(if result.is_ok(){"ready"}else{"failed"},result.err(),&self.window);
    }
    pub fn stop(&self)->ContractResult<()> {
        self.stop_until(std::time::Instant::now()+std::time::Duration::from_secs(3))
    }
    pub fn stop_until(&self,deadline:std::time::Instant)->ContractResult<()> {
        self.auto_paste.seal();
        let hidden=self.sessions.stop(&self.window);
        if let Some(owner)=self.hotkey.lock().unwrap_or_else(|e|e.into_inner()).as_mut(){if let Err(error)=owner.stop_until(deadline){self.sessions.hotkey("failed",Some(error.clone()),&self.window);return Err(ContractError::new(ErrorCode::CleanupFailed,&format!("{}hotkey: {error}",hidden.err().map(|e|format!("{}; ",e.message)).unwrap_or_default())));}}
        hidden?;self.auto_paste.stop_until(deadline)?;self.sessions.hotkey("stopped",None,&self.window);Ok(())
    }
}
impl State {
    fn revoke(&mut self){self.live.store(false,Ordering::Release);if let Some(p)=&self.auto{p.cancel();}self.editor.take();}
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
    #[test]fn measurement_real_dispatch_gate_accounts_for_coalesced_and_pending_messages(){
        use crate::measurement::*;use std::sync::Arc;struct Clock;impl crate::measurement::Clock for Clock{fn now(&self)->crate::measurement::Result<u64>{Ok(10)}fn frequency(&self)->crate::measurement::Result<u64>{Ok(10)}}
        #[derive(Clone)]struct Writer(Arc<Mutex<Vec<u8>>>);impl std::io::Write for Writer{fn write(&mut self,b:&[u8])->std::io::Result<usize>{self.0.lock().unwrap().extend_from_slice(b);Ok(b.len())}fn flush(&mut self)->std::io::Result<()>{Ok(())}}
        let bytes=Arc::new(Mutex::new(Vec::new()));let host=MeasureHost::new(MeasureArgs{run_id:"test".into(),output:std::path::PathBuf::new(),cold:1,frequency:10},Arc::new(Clock),Box::new(Writer(bytes.clone()))).unwrap();let pending=std::sync::atomic::AtomicBool::new(false);
        let(dispatch,accepted)=measured_hotkey_admission(&host,vec![9,10,10],&pending);assert!(dispatch);assert!(accepted.is_some());let(dispatch,accepted)=measured_hotkey_admission(&host,vec![10,10],&pending);assert!(!dispatch);assert!(accepted.is_none());let events=String::from_utf8(bytes.lock().unwrap().clone()).unwrap().lines().map(|x|serde_json::from_str::<serde_json::Value>(x).unwrap()).collect::<Vec<_>>();assert_eq!(events.iter().filter(|e|e["event"]=="native_hotkey_dequeued").count(),5);assert_eq!(events.iter().filter(|e|e["reason"]=="coalesced").count(),2);assert_eq!(events.iter().filter(|e|e["reason"]=="dispatch_busy").count(),2);
        host.end().unwrap();pending.store(false,Ordering::SeqCst);let(dispatch,accepted)=measured_hotkey_admission(&host,vec![10],&pending);assert!(dispatch,"closed measurement must retain the ordinary UI dispatch");assert!(accepted.is_none());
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
        let c=p.open(&w).unwrap().session_id.unwrap();p.stop(&w).unwrap();assert!(p.ready(&c,&w).is_err());assert!(attempt(&c).is_err());assert!(p.open(&w).is_err());assert_eq!(writes.load(Ordering::SeqCst),1);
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
    #[test]fn manual_panel_unavailable_and_failed_stop_keep_closed_authority(){let p=PanelSessions::new(false);let w=Window::default();assert!(p.snapshot().error.is_some());assert!(p.open(&w).is_err());assert!(p.admit("forged",||panic!("unavailable")).is_err());let p=PanelSessions::new(true);let id=p.open(&w).unwrap().session_id.unwrap();p.ready(&id,&w).unwrap();p.ready(&id,&w).unwrap();assert_eq!(w.focused.load(Ordering::SeqCst),1,"duplicate ready must not steal focus");w.fail.store(1,Ordering::SeqCst);assert!(p.stop(&w).is_err());assert!(p.admit(&id,||panic!("stopped")).is_err());assert!(p.open(&w).is_err());w.fail.store(0,Ordering::SeqCst);p.stop(&w).unwrap();p.stop(&w).unwrap();}
    #[test]fn manual_panel_admission_and_hide_share_one_lock(){let p=std::sync::Arc::new(PanelSessions::new(true));let w=std::sync::Arc::new(Window::default());let a=p.open(&*w).unwrap().session_id.unwrap();p.ready(&a,&*w).unwrap();let(entered,rx)=std::sync::mpsc::channel();let(release,go)=std::sync::mpsc::channel();let pp=p.clone();let aa=a.clone();let copy=std::thread::spawn(move||pp.admit(&aa,||{entered.send(()).unwrap();go.recv().unwrap();}));rx.recv().unwrap();assert!(p.state.try_lock().is_err());release.send(()).unwrap();copy.join().unwrap().unwrap();p.hide(&a,&*w,false).unwrap();assert!(p.admit(&a,||panic!("no late side effect")).is_err());}
}
