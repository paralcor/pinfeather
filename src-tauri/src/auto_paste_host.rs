use crate::{auto_paste::*,contracts::*,host::HostRuntime,manual_panel::PanelHost};
use std::{sync::{Arc,Mutex,Condvar},time::Instant};
use crate::platform::auto_paste::NativeSession;
use crate::native_ime_gate::{SourceFactory,SessionSource,Presentation};
pub struct Host {
    pub coordinator:Coordinator,binding:Mutex<Option<Binding>>,factory:SourceFactory,generation:std::sync::atomic::AtomicU64,
    active:Mutex<ActiveState>,idle:Condvar,
}
#[derive(Clone)]
struct Binding {generation:u64,target:BoundSession}
#[derive(Clone)]
enum BoundSession {
    Native { session: Arc<NativeSession>, presentation: Arc<Presentation> },
    // A real constructor needs the target-side trust and IME qualification.
    #[cfg_attr(not(test), allow(dead_code))]
    Editor(Arc<dyn EditorTarget>),
}
impl Binding {
    fn cancel(self) {
        if let BoundSession::Native { presentation, .. } = self.target {
            presentation.cancel();
        }
    }
}
struct ActiveState{running:bool,stopping:bool}
impl Host {
    pub fn new(enabled:bool)->Self{Self{coordinator:Coordinator::new(enabled),binding:Mutex::new(None),factory:SourceFactory::Unavailable,generation:std::sync::atomic::AtomicU64::new(1),active:Mutex::new(ActiveState{running:false,stopping:false}),idle:Condvar::new()}}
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
    pub fn cancel(&self){self.coordinator.cancel();self.retire();}
    pub fn cancel_session(&self,session:&str){if self.coordinator.cancel_session(session){self.retire();}}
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
    pub fn seal(&self){self.active.lock().unwrap_or_else(|e|e.into_inner()).stopping=true;self.coordinator.seal();self.retire();}
    pub fn stop_until(&self,deadline:Instant)->ContractResult<()> {
        self.seal();let mut active=self.active.lock().unwrap_or_else(|e|e.into_inner());
        while active.running {let wait=deadline.saturating_duration_since(Instant::now());if wait.is_zero(){return Err(ContractError::new(ErrorCode::Timeout,"auto paste is still stopping"));}active=self.idle.wait_timeout(active,wait).unwrap_or_else(|e|e.into_inner()).0;}
        drop(active);crate::platform::auto_paste::cleanup(deadline)
    }
    pub fn request(&self,panel:&Arc<PanelHost>,runtime:Arc<HostRuntime>,request:&Request)->ContractResult<Snapshot> {
        let result = self.request_panel_action(
            &panel.sessions, &runtime, request,
            |cancel| hide_panel(panel, &request.session_id, cancel),
            |session, source| NativePorts { panel: panel.clone(), runtime: runtime.clone(), session, source },
        )?;
        panel.auto_hiding.store(false,std::sync::atomic::Ordering::Release);
        use tauri::Emitter;let _=panel.window.0.emit("auto_paste_changed",&result);Ok(result)
    }

    fn request_panel_action<P: Ports>(
        &self,
        panel: &crate::manual_panel::PanelSessions,
        runtime: &HostRuntime,
        request: &Request,
        hide_editor: impl FnOnce(&Cancellation) -> bool,
        native_ports: impl FnOnce(Arc<NativeSession>, SessionSource) -> P,
    ) -> ContractResult<Snapshot> {
        let bound={let mut active=self.active.lock().unwrap_or_else(|e|e.into_inner());if active.running||active.stopping{return Ok(self.coordinator.snapshot());}let bound=self.binding.lock().unwrap_or_else(|e|e.into_inner()).clone();if bound.is_some(){active.running=true;}bound};
        let Some(bound)=bound else{return Ok(self.coordinator.snapshot());};
        struct Active<'a>{host:&'a Host,generation:u64,retire:bool}
        impl Drop for Active<'_>{fn drop(&mut self){if self.retire{self.host.finish(self.generation);}self.host.active.lock().unwrap_or_else(|e|e.into_inner()).running=false;self.host.idle.notify_all();}}
        let mut active=Active{host:self,generation:bound.generation,retire:false};
        match bound.target {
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
                let operation = panel.admit(&request.session_id, || {
                    self.coordinator.admit_editor(&request.session_id, &request.request_id, &request.clip_id)
                })?;
                let Some(operation) = operation else { return Ok(self.coordinator.snapshot()); };
                active.retire = true;
                Ok(self.coordinator.run_editor(operation, target.as_ref(),
                    |clip, cancel| runtime.read_editor_paste_text(clip, cancel).ok(), hide_editor))
            }
        }
    }

    #[cfg(all(test, feature = "test-fixtures"))]
    pub(crate) fn bind_editor_fixture(&self, session: &str, target: Arc<dyn EditorTarget>) {
        self.cancel();
        let generation = self.generation.load(std::sync::atomic::Ordering::Acquire);
        *self.binding.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Binding { generation, target: BoundSession::Editor(target) });
        self.coordinator.bind_editor_fixture(session);
    }

    #[cfg(all(test, feature = "test-fixtures"))]
    pub(crate) fn request_editor_fixture<P: Ports>(
        &self,
        panel: &crate::manual_panel::PanelSessions,
        runtime: &HostRuntime,
        request: &Request,
        hide: impl FnOnce(&Cancellation) -> bool,
    ) -> ContractResult<Snapshot> {
        self.request_panel_action(panel, runtime, request, hide,
            |_, _| -> P { panic!("the editor route must not acquire native clipboard or input ports") })
    }
}

fn hide_panel(panel: &Arc<PanelHost>, session: &str, cancel: &Cancellation) -> bool {
    if !cancel.valid() { return false; }
    let owner = panel.clone();
    let session = session.to_owned();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let deadline = cancel.deadline();
    if panel.window.0.run_on_main_thread(move || {
        let valid = Instant::now() < deadline && owner.auto_paste.coordinator.running_valid(&session);
        if valid { owner.auto_hiding.store(true, std::sync::atomic::Ordering::Release); }
        let result = valid && owner.sessions.hide(&session, &owner.window, false).is_ok();
        let _ = tx.send(result);
    }).is_err() { return false; }
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap_or(false) && cancel.valid()
}
struct NativePorts {panel:Arc<PanelHost>,runtime:Arc<HostRuntime>,session:Arc<NativeSession>,source:SessionSource}
impl Ports for NativePorts {
    fn ime_admission(&self,target:&Target,subject:u128,deadline:Instant)->Option<crate::native_ime_gate::Admission>{self.source.admit(target,subject,deadline)}
    fn sequence(&self)->Option<u32>{let value=unsafe{windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber()};(value!=0).then_some(value)}
    fn writer(&self)->Option<Box<dyn PasteWrite>>{self.runtime.auto_paste_writer(self.session.clone())}
    fn observe(&self,target:&Target,cancel:&Cancellation)->Option<Observation>{self.session.observe_target(target,cancel)}
    fn hide(&self,session:&str,cancel:&Cancellation)->bool {
        if !cancel.valid()||!self.session.begin_return(){return false;}
        hide_panel(&self.panel,session,cancel)
    }
    fn restore(&self,target:&Target,cancel:&Cancellation)->bool{self.session.restore(target,cancel)}
    fn released(&self,cancel:&Cancellation)->bool{crate::platform::auto_paste::released(cancel)}
    fn ready_to_send(&self,target:&Target,cancel:&Cancellation)->bool{self.session.ready_to_send(target,cancel)}
    fn send(&self)->u32{crate::platform::auto_paste::send()}
}
