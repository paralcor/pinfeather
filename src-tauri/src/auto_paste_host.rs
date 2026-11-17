use crate::{auto_paste::*,contracts::*,host::HostRuntime,manual_panel::PanelHost};
use std::{sync::{Arc,Mutex,Condvar},time::Instant};
use crate::platform::auto_paste::NativeSession;
pub struct Host {
    pub coordinator:Coordinator,session:Mutex<Option<Arc<NativeSession>>>,
    presentation:Mutex<Option<Arc<crate::native_ime_gate::Presentation>>>,source:ImeSource,generation:std::sync::atomic::AtomicU64,
    active:Mutex<ActiveState>,idle:Condvar,
}
struct ActiveState{running:bool,stopping:bool}
impl Host {
    pub fn new(enabled:bool)->Self{Self{coordinator:Coordinator::new(enabled),session:Mutex::new(None),presentation:Mutex::new(None),source:ImeSource::unavailable(),generation:std::sync::atomic::AtomicU64::new(1),active:Mutex::new(ActiveState{running:false,stopping:false}),idle:Condvar::new()}}
    pub fn capture(&self,panel:usize,deadline:Instant)->Option<Observation> {
        self.cancel();
        if !self.source.available(){return None;}
        let generation=self.generation.load(std::sync::atomic::Ordering::Acquire);if generation==0{return None;}
        {let active=self.active.lock().unwrap_or_else(|e|e.into_inner());if !self.coordinator.snapshot().enabled||active.running||active.stopping{return None;}}
        let session=NativeSession::capture_target(panel,deadline)?;let observed=session.bound.clone();
        let presentation=crate::native_ime_gate::Presentation::capture(self.source.clone(),&observed,session.clone(),deadline)?;
        let mut slot=self.session.lock().unwrap_or_else(|e|e.into_inner());
        if generation!=self.generation.load(std::sync::atomic::Ordering::Acquire)||Instant::now()>=deadline{return None;}
        *self.presentation.lock().unwrap_or_else(|e|e.into_inner())=Some(presentation);*slot=Some(session);
        Some(Observation{ime:Ime::Idle,..observed})
    }
    fn retire(&self){
        let _=self.generation.fetch_update(std::sync::atomic::Ordering::AcqRel,std::sync::atomic::Ordering::Acquire,|v|Some(crate::native_ime_contract::next_source_version(v)));
        let presentation={self.presentation.lock().unwrap_or_else(|e|e.into_inner()).take()};if let Some(p)=&presentation{p.cancel();}
        let session={self.session.lock().unwrap_or_else(|e|e.into_inner()).take()};drop(session);drop(presentation);
    }
    pub fn cancel(&self){self.coordinator.cancel();self.retire();}
    pub fn cancel_session(&self,session:&str){if self.coordinator.cancel_session(session){self.retire();}}
    pub(crate) fn presentation(&self)->Option<Arc<crate::native_ime_gate::Presentation>>{self.presentation.lock().unwrap_or_else(|e|e.into_inner()).clone()}
    pub fn returning(&self)->bool{let s={self.session.lock().unwrap_or_else(|e|e.into_inner()).clone()};s.is_some_and(|s|s.returning()&&s.valid())}
    pub fn binding_valid(&self)->bool{let s={self.session.lock().unwrap_or_else(|e|e.into_inner()).clone()};self.presentation().is_some_and(|p|p.effects_valid()&&s.as_ref().is_some_and(|s|p.target()==&s.bound.target))&&s.is_some_and(|s|s.binding_valid())}
    pub fn seal(&self){self.active.lock().unwrap_or_else(|e|e.into_inner()).stopping=true;self.coordinator.seal();self.retire();}
    pub fn stop_until(&self,deadline:Instant)->ContractResult<()> {
        self.seal();let mut active=self.active.lock().unwrap_or_else(|e|e.into_inner());
        while active.running {let wait=deadline.saturating_duration_since(Instant::now());if wait.is_zero(){return Err(ContractError::new(ErrorCode::Timeout,"auto paste is still stopping"));}active=self.idle.wait_timeout(active,wait).unwrap_or_else(|e|e.into_inner()).0;}
        crate::platform::auto_paste::cleanup(deadline)
    }
    pub fn request(&self,panel:&Arc<PanelHost>,runtime:Arc<HostRuntime>,session:&str,request:&str,clip:&str)->ContractResult<Snapshot> {
        let native={let mut active=self.active.lock().unwrap_or_else(|e|e.into_inner());if active.running||active.stopping{return Ok(self.coordinator.snapshot());}let native=self.session.lock().unwrap_or_else(|e|e.into_inner()).clone();if native.is_some(){active.running=true;}native};
        let Some(native)=native else{return Ok(self.coordinator.snapshot());};
        struct Active<'a>(&'a Host);impl Drop for Active<'_>{fn drop(&mut self){self.0.active.lock().unwrap_or_else(|e|e.into_inner()).running=false;self.0.idle.notify_all();}}
        let _active=Active(self);let source=self.presentation().map(|p|p.source()).unwrap_or_else(ImeSource::unavailable);let ports=NativePorts{panel:panel.clone(),runtime,session:native,source};
        let admitted=panel.sessions.admit(session,||self.coordinator.admit(session,request,clip,ports.sequence()))?;
        let result=if let Some(operation)=admitted{self.coordinator.run(operation,&ports)}else{self.coordinator.snapshot()};
        panel.auto_hiding.store(false,std::sync::atomic::Ordering::Release);
        use tauri::Emitter;let _=panel.window.0.emit("auto_paste_changed",&result);Ok(result)
    }
}
struct NativePorts {panel:Arc<PanelHost>,runtime:Arc<HostRuntime>,session:Arc<NativeSession>,source:ImeSource}
impl Ports for NativePorts {
    fn ime_source(&self)->ImeSource{self.source.clone()}
    fn sequence(&self)->Option<u32>{let value=unsafe{windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber()};(value!=0).then_some(value)}
    fn writer(&self)->Option<Box<dyn PasteWrite>>{self.runtime.auto_paste_writer(self.session.clone())}
    fn observe(&self,target:&Target,cancel:&Cancellation)->Option<Observation>{self.session.observe_target(target,cancel)}
    fn hide(&self,session:&str,cancel:&Cancellation)->bool {
        if !cancel.valid()||!self.session.begin_return(){return false;}
        // The original authority is consumed on the GUI thread; a new session cannot be hidden.
        let panel=self.panel.clone();let session=session.to_owned();let(tx,rx)=std::sync::mpsc::sync_channel(1);
        let deadline=cancel.deadline();
        if self.panel.window.0.run_on_main_thread(move||{let valid=Instant::now()<deadline&&panel.auto_paste.coordinator.running_valid(&session);
            if valid {panel.auto_hiding.store(true,std::sync::atomic::Ordering::Release);}
            let result=valid&&panel.sessions.hide(&session,&panel.window).is_ok();let _=tx.send(result);
        }).is_err(){return false;}
        rx.recv_timeout(cancel.deadline().saturating_duration_since(Instant::now())).unwrap_or(false)&&cancel.valid()
    }
    fn restore(&self,target:&Target,cancel:&Cancellation)->bool{self.session.restore(target,cancel)}
    fn released(&self,cancel:&Cancellation)->bool{crate::platform::auto_paste::released(cancel)}
    fn ready_to_send(&self,target:&Target,cancel:&Cancellation)->bool{self.session.ready_to_send(target,cancel)}
    fn send(&self)->u32{crate::platform::auto_paste::send()}
}
