use crate::{auto_paste::*,contracts::*,host::HostRuntime,manual_panel::PanelHost};
use std::{sync::{Arc,Mutex,Condvar},time::Instant};
use std::sync::atomic::Ordering;
use crate::platform::auto_paste::NativeSession;
use crate::native_ime_gate::{SourceFactory,SessionSource,Presentation};
pub struct Host {
    pub coordinator:Coordinator,binding:Mutex<Option<Binding>>,factory:SourceFactory,generation:std::sync::atomic::AtomicU64,
    active:Mutex<ActiveState>,idle:Condvar,
    #[cfg(all(test, feature = "test-fixtures"))]
    pub(crate) after_slot_claim: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}
#[derive(Clone)]
struct Binding {generation:u64,target:BoundSession}
#[derive(Clone)]
enum BoundSession {
    Native { session: Arc<NativeSession>, presentation: Arc<Presentation> },
    Editor(Arc<dyn EditorTarget>),
    Desktop(Arc<NativeSession>),
}
impl Binding {
    fn cancel(self) {
        match self.target {
            BoundSession::Native { presentation, .. } => presentation.cancel(),
            BoundSession::Editor(editor) => editor.revoke(),
            BoundSession::Desktop(_) => {},
        }
    }
}
struct ActiveState {
    running: bool,
    stopping: bool,
    in_flight_editor: Option<(Arc<dyn EditorTarget>, Snapshot)>,
    stopping_editors: Vec<Arc<dyn EditorTarget>>,
}
struct Active<'a>{host:&'a Host,generation:u64,retire:bool}
impl Drop for Active<'_> {
    fn drop(&mut self) {
        if self.retire { self.host.finish(self.generation); }
        let mut active = self.host.active.lock().unwrap_or_else(|e| e.into_inner());
        active.running = false;
        active.in_flight_editor = None;
        self.host.idle.notify_all();
    }
}

impl Host {
    pub fn new(enabled:bool)->Self{Self{coordinator:Coordinator::new(enabled),binding:Mutex::new(None),factory:SourceFactory::Unavailable,generation:std::sync::atomic::AtomicU64::new(1),active:Mutex::new(ActiveState{running:false,stopping:false,in_flight_editor:None,stopping_editors:Vec::new()}),idle:Condvar::new(),
        #[cfg(all(test, feature = "test-fixtures"))]
        after_slot_claim: Mutex::new(None),
    }}
    pub fn capture(&self,panel:usize,deadline:Instant)->Option<Observation> {
        self.cancel();
        if !self.factory.available(){return None;}
        let generation=self.generation.load(std::sync::atomic::Ordering::Acquire);if generation==0{return None;}
        {let active=self.active.lock().unwrap_or_else(|e|e.into_inner());if !self.coordinator.snapshot().enabled||active.running||active.stopping{return None;}}
        let session=NativeSession::capture_target(panel,deadline)?;let observed=session.bound.clone();
        let presentation=self.factory.capture(&observed,session.clone(),deadline)?;
        let mut slot=self.binding.lock().unwrap_or_else(|e|e.into_inner());
        if generation!=self.generation.load(std::sync::atomic::Ordering::Acquire)||Instant::now()>=deadline{return None;}
        let retired=slot.replace(Binding{generation,target:BoundSession::Native{session,presentation}});drop(slot);
        if let Some(old)=retired{old.cancel();}
        Some(Observation{ime:Ime::Idle,..observed})
    }
    fn retire(&self){
        let _=self.generation.fetch_update(std::sync::atomic::Ordering::AcqRel,std::sync::atomic::Ordering::Acquire,|v|Some(crate::native_ime_contract::next_source_version(v)));
        let retired={self.binding.lock().unwrap_or_else(|e|e.into_inner()).take()};
        if let Some(old)=retired{old.cancel();}
    }
    fn finish(&self,generation:u64){
        let retired={let mut slot=self.binding.lock().unwrap_or_else(|e|e.into_inner());if slot.as_ref().is_some_and(|b|b.generation==generation){slot.take()}else{None}};
        if let Some(old)=retired{
            let _=self.generation.compare_exchange(generation,crate::native_ime_contract::next_source_version(generation),std::sync::atomic::Ordering::AcqRel,std::sync::atomic::Ordering::Acquire);
            old.cancel();
        }
    }
    pub fn cancel(&self) -> u64 {
        let _active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        self.coordinator.cancel();
        self.retire();
        self.generation.load(Ordering::Acquire)
    }
    pub fn cancel_session(&self,session:&str){
        let _active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if self.coordinator.cancel_session(session){self.retire();}
    }
    pub(crate) fn generation_is(&self, generation: u64) -> bool {
        generation != 0 && generation == self.generation.load(Ordering::Acquire)
    }
    pub(crate) fn prepare_editor_binding<'a>(&'a self, session: &'a str, generation: u64, target: Arc<dyn EditorTarget>)
        -> impl FnOnce() -> bool + 'a {
        // Editor admission also takes the host locks before the panel session lock.
        let active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let mut slot = self.binding.lock().unwrap_or_else(|e| e.into_inner());
        move || {
            if active.stopping || active.running || !self.generation_is(generation) || slot.is_some() {
                return false;
            }
            if !self.coordinator.bind_editor(session) { return false; }
            *slot = Some(Binding { generation, target: BoundSession::Editor(target) });
            true
        }
    }
    pub(crate) fn prepare_desktop_binding<'a>(&'a self, id: &'a str, generation: u64, target: Option<Arc<NativeSession>>)
        -> impl FnOnce() -> bool + 'a {
        let active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let mut slot = self.binding.lock().unwrap_or_else(|e| e.into_inner());
        move || {
            if (active.running && target.is_some()) || active.stopping || slot.is_some() || !self.generation_is(generation) { return false; }
            if let Some(target) = target {
                if self.coordinator.bind_desktop(id, &target.bound) {
                    *slot = Some(Binding { generation, target: BoundSession::Desktop(target) });
                }
            } else {
                self.coordinator.bind(id, None);
            }
            true
        }
    }
    pub(crate) fn presentation(&self)->Option<Arc<Presentation>>{
        let slot=self.binding.lock().unwrap_or_else(|e|e.into_inner());
        match slot.as_ref().map(|binding| &binding.target) {
            Some(BoundSession::Native { presentation, .. }) => Some(presentation.clone()),
            _ => None,
        }
    }
    pub fn returning(&self)->bool{
        let bound=self.binding.lock().unwrap_or_else(|e|e.into_inner()).clone();
        if let Some(Binding { target: BoundSession::Native { session, .. }, .. }) = bound {
            session.returning() && session.valid()
        } else {
            false
        }
    }
    pub fn binding_valid(&self)->bool{
        let bound=self.binding.lock().unwrap_or_else(|e|e.into_inner()).clone();
        if let Some(Binding { target: BoundSession::Native { session, presentation }, .. }) = bound {
            presentation.binding_valid() && presentation.target() == &session.bound.target && session.binding_valid()
        } else {
            false
        }
    }
    pub fn seal(&self) {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if active.stopping { return; }
        active.stopping = true;
        let slotted = self.binding.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
            .and_then(|binding| match &binding.target {
                BoundSession::Editor(editor) => Some(editor.clone()),
                _ => None,
            });
        let in_flight = active.in_flight_editor.as_ref().map(|(editor, _)| editor.clone());
        for editor in [slotted, in_flight].into_iter().flatten() {
            if !active.stopping_editors.iter().any(|other| Arc::ptr_eq(other, &editor)) {
                editor.revoke();
                active.stopping_editors.push(editor);
            }
        }
        self.coordinator.seal();
        self.retire();
    }
    pub fn stop_until(&self,deadline:Instant)->ContractResult<()> {
        self.seal();let mut active=self.active.lock().unwrap_or_else(|e|e.into_inner());
        while active.running {let wait=deadline.saturating_duration_since(Instant::now());if wait.is_zero(){return Err(ContractError::new(ErrorCode::Timeout,"auto paste is still stopping"));}active=self.idle.wait_timeout(active,wait).unwrap_or_else(|e|e.into_inner()).0;}
        let editors = active.stopping_editors.clone();
        drop(active);
        let mut drained = true;
        for editor in editors { drained &= editor.stop_until(deadline); }
        let cleanup = crate::platform::auto_paste::cleanup(deadline);
        if !drained { return Err(ContractError::new(ErrorCode::Timeout, "editor foreground watch is still stopping")); }
        self.active.lock().unwrap_or_else(|e| e.into_inner()).stopping_editors.clear();
        cleanup
    }
    pub fn request(&self,panel:&Arc<PanelHost>,runtime:Arc<HostRuntime>,request:&Request,list:bool)->ContractResult<Snapshot> {
        let hiding = panel.next_auto_hide();
        let editor = self.coordinator.editor_request(request);
        let result = if editor { self.request_panel_action(
            &panel.sessions, &runtime, request, true,
            list.then_some(&DesktopPorts { panel: panel.clone(), runtime: runtime.clone(), session: None, hiding } as &dyn Ports),
            |cancel, editor| {
                let cancel = cancel.clone();
                hide_panel(panel, &request.session_id, cancel.deadline(), hiding,
                    move || cancel.valid() && editor.begin_hide(&cancel))
            },
            |session, source| NativePorts { panel: panel.clone(), runtime: runtime.clone(), session, source, hiding },
        ) } else {
            self.desktop_action(panel, runtime, request, list, hiding)
        };
        panel.sessions.clear_auto_hide(hiding);
        let result = result?;
        use tauri::Emitter;
        self.publish_request_state(editor, &result, |snapshot| {
            let _ = panel.window.0.emit("auto_paste_changed", snapshot);
        });
        Ok(result)
    }

    fn desktop_action(&self, panel: &Arc<PanelHost>, runtime: Arc<HostRuntime>, request: &Request, list: bool, hiding: u64) -> ContractResult<Snapshot> {
        self.desktop_action_with(&panel.sessions, request, list, |session| {
            let guard = session.as_ref().map(|s| s.clone() as Arc<dyn TargetValidity>);
            (DesktopPorts { panel: panel.clone(), runtime, session, hiding }, guard)
        })
    }

    pub(crate) fn desktop_action_with<P: Ports>(&self, sessions: &crate::manual_panel::PanelSessions, request: &Request,
        list: bool, ports: impl FnOnce(Option<Arc<NativeSession>>) -> (P, Option<Arc<dyn TargetValidity>>)) -> ContractResult<Snapshot> {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = self.coordinator.snapshot();
        if list && !snapshot.enabled {
            return Err(ContractError::new(ErrorCode::Busy, "desktop paste disabled"));
        }
        if snapshot.session_id.as_ref() != Some(&request.session_id) { return Err(ContractError::invalid_input("stale panel session")); }
        if snapshot.request_id.as_ref() == Some(&request.request_id) && snapshot.clip_id.as_ref() == Some(&request.clip_id) {
            return Ok(snapshot);
        }
        let fresh_copy = list && snapshot.can_copy_after_failure()
            && snapshot.request_id.as_deref() != Some(&request.request_id);
        if (snapshot.operation_id.is_some() && !fresh_copy) || active.running || active.stopping {
            return Err(ContractError::new(ErrorCode::Busy, "panel operation unavailable"));
        }
        let binding = self.binding.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let session = match binding.as_ref().map(|b| &b.target) {
            Some(BoundSession::Desktop(session)) => Some(session.clone()),
            None => None,
            _ => return Err(ContractError::new(ErrorCode::TargetChanged, "panel target changed")),
        };
        let (ports, guard) = ports(session);
        let operation = sessions.admit(&request.session_id, || {
            self.coordinator.admit_desktop(&request.session_id, &request.request_id, &request.clip_id, ports.sequence(), list, guard)
        })?;
        let Some(operation) = operation else { return Ok(self.coordinator.snapshot()); };
        active.running = true;
        let _running = Active { host:self, generation:binding.as_ref().map_or(0,|b| b.generation), retire:binding.is_some() };
        drop(active);
        Ok(self.coordinator.run_desktop(operation, &ports))
    }

    pub(crate) fn publish_request_state(
        &self, native_editor: bool, result: &Snapshot, emit: impl FnOnce(Snapshot),
    ) {
        let snapshot = self.coordinator.snapshot();
        let native_local_refusal = native_editor && result.editor_result == Some(EditorResult::Refused)
            && result.operation_id != snapshot.operation_id;
        if !native_local_refusal {
            emit(snapshot);
        }
    }

    fn request_panel_action<P: Ports>(
        &self,
        panel: &crate::manual_panel::PanelSessions,
        runtime: &HostRuntime,
        request: &Request,
        native_editor: bool,
        list_ports: Option<&dyn Ports>,
        hide_editor: impl FnOnce(&Arc<Cancellation>, Arc<dyn EditorTarget>) -> bool,
        native_ports: impl FnOnce(Arc<NativeSession>, SessionSource) -> P,
    ) -> ContractResult<Snapshot> {
        let (bound, editor_operation) = {
            let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
            if active.running || active.stopping {
                return Ok(self.unadmitted(request, native_editor, active.in_flight_editor.as_ref().map(|(_, snapshot)| snapshot)));
            }
            let Some(bound) = self.binding.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
                return Ok(self.unadmitted(request, native_editor, None));
            };
            // Publish editor admission before another caller can observe the occupied slot.
            let editor_operation = if let BoundSession::Editor(editor) = &bound.target {
                let operation = panel.admit(&request.session_id, || {
                    self.coordinator.admit_editor(&request.session_id, &request.request_id, &request.clip_id)
                });
                let operation = if native_editor { operation.unwrap_or(None) } else { operation? };
                let Some(operation) = operation else { return Ok(self.unadmitted(request, native_editor, None)); };
                active.in_flight_editor = Some((editor.clone(), operation.admitted_snapshot().clone()));
                Some(operation)
            } else {
                None
            };
            active.running = true;
            (bound, editor_operation)
        };
        let mut active=Active{host:self,generation:bound.generation,retire:false};
        #[cfg(all(test, feature = "test-fixtures"))]
        {
            let hook = self.after_slot_claim.lock().unwrap().take();
            if let Some(hook) = hook { hook(); }
        }
        match bound.target {
            BoundSession::Desktop(_) => Ok(self.unadmitted(request, native_editor, None)),
            BoundSession::Native { session, presentation } => {
                let ports=native_ports(session,presentation.source());
                let admitted=panel.admit(&request.session_id,||self.coordinator.admit(&request.session_id,&request.request_id,&request.clip_id,ports.sequence()))?;
                if let Some(operation)=admitted {
                    active.retire=true;
                    Ok(self.coordinator.run(operation,&ports))
                } else {
                    Ok(self.coordinator.snapshot())
                }
            }
            BoundSession::Editor(target) => {
                let operation = editor_operation.expect("editor admission owns the active slot");
                active.retire = true;
                let read = |clip: &str, cancel: &Arc<Cancellation>| runtime.read_editor_paste_text(clip, cancel).ok();
                let hide = |cancel: &Arc<Cancellation>| hide_editor(cancel, target.clone());
                Ok(if native_editor {
                    self.coordinator.run_native_editor(operation, target.as_ref(), read, hide, list_ports)
                } else {
                    self.coordinator.run_editor(operation, target.as_ref(), read, hide)
                })
            }
        }
    }

    fn unadmitted(&self, request: &Request, native_editor: bool, in_flight: Option<&Snapshot>) -> Snapshot {
        let snapshot = self.coordinator.snapshot();
        let matches_request = |snapshot: &Snapshot| snapshot.session_id.as_deref() == Some(request.session_id.as_str())
            && snapshot.request_id.as_deref() == Some(request.request_id.as_str())
            && snapshot.clip_id.as_deref() == Some(request.clip_id.as_str());
        if matches_request(&snapshot) {
            return snapshot;
        }
        if native_editor {
            if let Some(receipt) = self.coordinator.unknown_editor_receipt().filter(matches_request) {
                return receipt;
            }
        }
        if let Some(admitted) = in_flight.filter(|snapshot| matches_request(snapshot)) {
            return admitted.clone();
        }
        if !native_editor { return snapshot; }
        Snapshot {
            revision: snapshot.revision,
            enabled: snapshot.enabled,
            eligible: false,
            session_id: Some(request.session_id.clone()),
            request_id: Some(request.request_id.clone()),
            clip_id: Some(request.clip_id.clone()),
            operation_id: Some(uuid::Uuid::new_v4().simple().to_string()),
            phase: "terminal".into(),
            clipboard: ClipboardFact::NotWritten,
            input: InputFact::NotSent,
            reason: None,
            editor_result: Some(EditorResult::Refused),
            unresolved_editor: None,
        }
    }

    #[cfg(all(test, feature = "test-fixtures"))]
    pub(crate) fn bind_editor_fixture(&self, session: &str, target: Arc<dyn EditorTarget>) {
        let generation = self.cancel();
        self.prepare_editor_binding(session, generation, target)();
    }

    #[cfg(all(test, feature = "test-fixtures"))]
    pub(crate) fn request_editor_fixture<P: Ports>(
        &self,
        panel: &crate::manual_panel::PanelSessions,
        runtime: &HostRuntime,
        request: &Request,
        hide: impl FnOnce(&Cancellation) -> bool,
    ) -> ContractResult<Snapshot> {
        self.request_panel_action(panel, runtime, request, false, None, |cancel, _| hide(cancel),
            |_, _| -> P { panic!("the editor route must not acquire native clipboard or input ports") })
    }

    #[cfg(all(test, feature = "test-fixtures"))]
    pub(crate) fn request_native_editor_fixture<P: Ports>(
        &self, panel: &crate::manual_panel::PanelSessions, runtime: &HostRuntime, request: &Request,
        hide: impl FnOnce(&Cancellation) -> bool,
    ) -> ContractResult<Snapshot> {
        self.request_panel_action(panel, runtime, request, true, None, |cancel, _| hide(cancel),
            |_, _| -> P { panic!("the editor route must not acquire native clipboard or input ports") })
    }

    #[cfg(all(test, feature = "test-fixtures"))]
    pub(crate) fn request_editor_list_fixture<P: Ports>(
        &self, panel: &crate::manual_panel::PanelSessions, runtime: &HostRuntime,
        request: &Request, list_ports: &P,
    ) -> ContractResult<Snapshot> {
        self.request_panel_action(panel, runtime, request, true, Some(list_ports), |_, _| true,
            |_, _| -> P { panic!("unexpected native route") })
    }
}

fn hide_panel(panel: &Arc<PanelHost>, session: &str, deadline: Instant, hiding: u64,
    begin: impl FnOnce() -> bool + Send + 'static) -> bool {
    let owner = panel.clone();
    let session = session.to_owned();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    if panel.window.0.run_on_main_thread(move || {
        let valid = Instant::now() < deadline && owner.auto_paste.coordinator.running_valid(&session) && begin();
        let result = if valid && owner.sessions.mark_auto_hide(&session, hiding) {
            let hidden = owner.sessions.hide(&session, &owner.window, false).is_ok();
            // The worker may have reached its deadline during the window effect.
            if Instant::now() >= deadline || !hidden { owner.sessions.clear_auto_hide(hiding); }
            hidden
        } else {
            false
        };
        let _ = tx.send(result);
    }).is_err() { return false; }
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap_or(false)
}
struct NativePorts {panel:Arc<PanelHost>,runtime:Arc<HostRuntime>,session:Arc<NativeSession>,source:SessionSource,hiding:u64}
impl Ports for NativePorts {
    fn ime_admission(&self,target:&Target,subject:u128,deadline:Instant)->Option<crate::native_ime_gate::Admission>{self.source.admit(target,subject,deadline)}
    fn sequence(&self)->Option<u32>{let value=unsafe{windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber()};(value!=0).then_some(value)}
    fn writer(&self)->Option<Box<dyn PasteWrite>>{self.runtime.auto_paste_writer(self.session.clone())}
    fn observe(&self,target:&Target,cancel:&Cancellation)->Option<Observation>{self.session.observe_target(target,cancel)}
    fn hide(&self,session:&str,cancel:&Cancellation)->bool {
        if !cancel.valid()||!self.session.begin_return(){return false;}
        hide_panel(&self.panel,session,cancel.deadline(),self.hiding,||true) && cancel.valid()
    }
    fn restore(&self,target:&Target,cancel:&Cancellation)->bool{self.session.restore(target,cancel)}
    fn released(&self,cancel:&Cancellation)->bool{crate::platform::auto_paste::released(cancel)}
    fn ready_to_send(&self,target:&Target,cancel:&Cancellation)->bool{self.session.ready_to_send(target,cancel)}
    fn send(&self)->u32{crate::platform::auto_paste::send()}
}

struct DesktopPorts {
    panel: Arc<PanelHost>,
    runtime: Arc<HostRuntime>,
    session: Option<Arc<NativeSession>>,
    hiding: u64,
}
impl Ports for DesktopPorts {
    fn sequence(&self) -> Option<u32> {
        let seq = unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() };
        (seq != 0).then_some(seq)
    }
    fn writer(&self) -> Option<Box<dyn PasteWrite>> { self.runtime.acquire_paste_writer(None) }
    fn observe(&self, target: &Target, cancel: &Cancellation) -> Option<Observation> {
        self.session.as_ref()?.observe_target(target, cancel)
    }
    fn hide(&self, session: &str, cancel: &Cancellation) -> bool {
        self.session.as_ref().is_some_and(|s| s.begin_return()) && self.hide_copied(session, cancel)
    }
    fn hide_copied(&self, session: &str, cancel: &Cancellation) -> bool {
        hide_panel(&self.panel, session, cancel.deadline(), self.hiding, || true)
    }
    fn restore(&self, target: &Target, cancel: &Cancellation) -> bool {
        self.session.as_ref().is_some_and(|s| s.restore(target, cancel))
    }
    fn released(&self, cancel: &Cancellation) -> bool {
        self.session.as_ref().is_some_and(|s| s.released(cancel))
    }
    fn ready_to_send(&self, target: &Target, cancel: &Cancellation) -> bool {
        self.session.as_ref().is_some_and(|s| s.ready_to_send(target, cancel))
    }
    fn send(&self) -> u32 { crate::platform::auto_paste::send() }
}
