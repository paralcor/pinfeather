//! Private service and native bridge. Production Host does not construct this source.
use crate::{auto_paste::Target,native_ime_contract::{Composition,Reply,Scope,Stage,Ticket},native_ime_wire::{Frame,Kind}};
use std::{ptr::NonNull,sync::{Arc,Weak,Mutex,atomic::{AtomicBool,AtomicU64,Ordering}},time::Instant};

unsafe extern "C"{
    fn pf_ime_cell_release(p:*mut std::ffi::c_void);
    fn pf_ime_cell_current(p:*mut std::ffi::c_void)->u64;
    fn pf_ime_cell_context(p:*mut std::ffi::c_void)->u64;
    fn pf_ime_cell_cancel(p:*mut std::ffi::c_void);
    fn pf_ime_parent_exchange(p:*mut std::ffi::c_void,input:*const u8,size:u32,out:*mut u8,out_size:*mut u32,timeout:u32)->bool;
    fn pf_ime_parent_cell(p:*mut std::ffi::c_void,binding:u64)->*mut std::ffi::c_void;
    fn pf_ime_parent_retire(p:*mut std::ffi::c_void);
    fn pf_ime_parent_ready(p:*mut std::ffi::c_void)->bool;
    fn pf_ime_parent_stop_lease(p:*mut std::ffi::c_void,binding:u64);
}
pub(crate) trait Backend:Send+Sync {
    fn send(&self,bytes:&[u8],deadline:Instant)->bool;
    fn receive(&self,deadline:Instant)->Option<Vec<u8>>;
    fn cell(&self,binding:u64)->Option<NonNull<std::ffi::c_void>>;
    fn ready(&self)->bool;
    fn stop_lease(&self,binding:u64);
    fn retire(&self);
}
pub(crate) struct NativeBackend(NonNull<std::ffi::c_void>);
// Parent is an internal native root; IO serialization and cell lifetime live there.
unsafe impl Send for NativeBackend{} unsafe impl Sync for NativeBackend{}
fn remaining(deadline:Instant)->u32{deadline.saturating_duration_since(Instant::now()).as_millis().min(3000) as u32}
impl Backend for NativeBackend {
    fn send(&self,bytes:&[u8],deadline:Instant)->bool{let mut size=0;let ms=remaining(deadline);ms!=0&&unsafe{pf_ime_parent_exchange(self.0.as_ptr(),bytes.as_ptr(),bytes.len() as u32,std::ptr::null_mut(),&mut size,ms)}}
    fn receive(&self,deadline:Instant)->Option<Vec<u8>>{let mut bytes=vec![0;4096];let mut size=4096;let ms=remaining(deadline);if ms==0||!unsafe{pf_ime_parent_exchange(self.0.as_ptr(),std::ptr::null(),0,bytes.as_mut_ptr(),&mut size,ms)}||size>4096{return None;}bytes.truncate(size as usize);Some(bytes)}
    fn cell(&self,binding:u64)->Option<NonNull<std::ffi::c_void>>{NonNull::new(unsafe{pf_ime_parent_cell(self.0.as_ptr(),binding)})}
    fn ready(&self)->bool{unsafe{pf_ime_parent_ready(self.0.as_ptr())}}
    fn stop_lease(&self,binding:u64){unsafe{pf_ime_parent_stop_lease(self.0.as_ptr(),binding)}}
    fn retire(&self){unsafe{pf_ime_parent_retire(self.0.as_ptr())}}
}
impl Drop for NativeBackend{fn drop(&mut self){self.retire();}}
struct View {pointer:NonNull<std::ffi::c_void>,_root:Arc<dyn Backend>}
unsafe impl Send for View{} unsafe impl Sync for View{}
impl View {
    fn version(&self)->u64{unsafe{pf_ime_cell_current(self.pointer.as_ptr())}}
    fn context(&self)->u64{unsafe{pf_ime_cell_context(self.pointer.as_ptr())}}
    fn cancel(&self){unsafe{pf_ime_cell_cancel(self.pointer.as_ptr())}}
}
impl Drop for View{fn drop(&mut self){unsafe{pf_ime_cell_release(self.pointer.as_ptr())}}}
struct State {sequence:u64,context:u64,route:Option<(u128,Scope)>,pending:Option<Ticket>}
pub(crate) struct Lease {
    view:View,backend:Arc<dyn Backend>,target:Target,helper:[u8;16],build:[u8;16],binding:u64,
    state:Mutex<State>,closed:AtomicBool,probe:Arc<dyn Fn()->bool+Send+Sync>,
}
impl Lease {
    fn frame(&self,kind:Kind)->Frame{Frame{kind,helper:self.helper,build:self.build,binding:self.binding,publication:0,request:0,subject:[0;16],version:0,context:0,stage:0,state:0,reason:0,remaining_ms:0,payload:vec![]}}
    pub(crate) fn available(&self)->bool{!self.closed.load(Ordering::Acquire)&&self.view.version()!=0}
    pub(crate) fn version(&self)->u64{if self.closed.load(Ordering::Acquire){0}else{self.view.version()}}
    pub(crate) fn scope(&self,target:&Target,subject:u128)->Option<Scope>{
        if target!=&self.target||!self.available(){return None;}
        let scope=Scope::new(u128::from_be_bytes(self.helper),self.binding,subject)?;
        let mut state=self.state.lock().unwrap_or_else(|e|e.into_inner());if state.pending.is_some(){return None;}state.route=Some((subject,scope));Some(scope)
    }
    pub(crate) fn revoke(&self){self.closed.store(true,Ordering::Release);self.view.cancel();}
    pub(crate) fn read(&self,ticket:Ticket,deadline:Instant)->Option<Reply>{
        if !self.available()||remaining(deadline)==0||!(self.probe)(){self.revoke();return None;}
        let version=self.version();
        let subject={let mut state=self.state.lock().unwrap_or_else(|e|e.into_inner());
            let (subject,scope)=state.route?;if scope!=ticket.scope||state.pending.is_some(){return None;}state.pending=Some(ticket);subject};
        struct Pending<'a>(&'a Lease,Ticket);impl Drop for Pending<'_>{fn drop(&mut self){let mut s=self.0.state.lock().unwrap_or_else(|e|e.into_inner());if s.pending==Some(self.1){s.pending=None;}}}
        let _pending=Pending(self,ticket);
        let mut frame=self.frame(Kind::Snapshot);frame.request=ticket.request;frame.subject=subject.to_be_bytes();frame.stage=stage(ticket.stage);frame.remaining_ms=remaining(deadline);
        let result=(||{
            let bytes=frame.encode().ok()?;if !self.backend.send(&bytes,deadline){return None;}
            loop{
                if remaining(deadline)==0{return None;}
                let incoming=Frame::decode(&self.backend.receive(deadline)?).ok()?;
                match self.accept(incoming,Some((ticket,subject,version)))?{
                    Some(reply)=>{
                        if !(self.probe)()||Instant::now()>=deadline||self.version()!=reply.version||version!=reply.version{return None;}return Some(reply);
                    },None=>continue,
                }
            }
        })();
        if result.is_none(){self.revoke();}result
    }
    fn accept(&self,frame:Frame,pending:Option<(Ticket,u128,u64)>)->Option<Option<Reply>>{
        if frame.helper!=self.helper||frame.build!=self.build||frame.binding!=self.binding{return Some(None);}
        if !matches!(frame.kind,Kind::Result|Kind::Invalidate){return None;}
        let mut state=self.state.lock().unwrap_or_else(|e|e.into_inner());
        if state.sequence.checked_add(1)!=Some(frame.publication)||frame.context<state.context{return None;}
        state.sequence=frame.publication;state.context=frame.context;
        if frame.kind==Kind::Invalidate{
            if frame.version==0{self.closed.store(true,Ordering::Release);self.view.cancel();return None;}
            if let Some((_,_,pinned))=pending{if pinned!=frame.version{return None;}}return Some(None);
        }
        let (ticket,subject,pinned)=pending?;
        if frame.request!=ticket.request||frame.subject!=subject.to_be_bytes()||frame.stage!=stage(ticket.stage)||frame.version!=pinned||frame.version!=self.view.version()||frame.context!=self.view.context(){return None;}
        Some(Some(Reply{ticket,version:frame.version,composition:match frame.state{2=>Composition::NoComposition,1=>Composition::Composing,_=>Composition::Unknown}}))
    }
    pub(crate) fn ingest(&self,bytes:&[u8])->bool{
        if self.closed.load(Ordering::Acquire){return false;}
        let accepted=Frame::decode(bytes).ok().and_then(|f|self.accept(f,None)).is_some();
        if !accepted{self.revoke();}accepted
    }
}
impl Drop for Lease{fn drop(&mut self){self.view.cancel();self.backend.stop_lease(self.binding);}}
pub(crate) struct Service {
    backend:Arc<dyn Backend>,target:Target,helper:[u8;16],build:[u8;16],probe:Arc<dyn Fn()->bool+Send+Sync>,
    next_binding:AtomicU64,binding_busy:AtomicBool,current:Mutex<Weak<Lease>>,stopped:AtomicBool,
}
impl Service {
    // Only a fixture can currently authenticate a service. Production activation
    // needs separate target-capability evidence and an explicit caller.
    #[cfg(test)]
    fn authenticate(backend:Arc<dyn Backend>,target:Target,helper:[u8;16],build:[u8;16],identity:Vec<u8>,probe:Arc<dyn Fn()->bool+Send+Sync>,deadline:Instant)->Option<Self>{
        let f=Frame{kind:Kind::Hello,helper,build,binding:0,publication:0,request:0,subject:[0;16],version:0,context:0,stage:0,state:0,reason:0,remaining_ms:0,payload:identity.clone()};
        if !backend.send(&f.encode().ok()?,deadline){return None;}let ack=Frame::decode(&backend.receive(deadline)?).ok()?;
        if ack.kind!=Kind::HelloAck||ack.helper!=helper||ack.build!=build||ack.payload!=identity{return None;}
        Some(Self{backend,target,helper,build,probe,next_binding:AtomicU64::new(2),binding_busy:AtomicBool::new(false),current:Mutex::new(Weak::new()),stopped:AtomicBool::new(false)})
    }
    pub(crate) fn available(&self)->bool{!self.stopped.load(Ordering::Acquire)}
    pub(crate) fn bind_target(&self,target:&Target,deadline:Instant)->Option<Arc<Lease>>{if target!=&self.target{return None;}self.bind(deadline)}
    pub(crate) fn bind(&self,deadline:Instant)->Option<Arc<Lease>>{
        if !self.available(){return None;}
        if self.binding_busy.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).is_err(){return None;}
        struct Busy<'a>(&'a AtomicBool);impl Drop for Busy<'_>{fn drop(&mut self){self.0.store(false,Ordering::Release);}}
        let _busy=Busy(&self.binding_busy);
        let live={self.current.lock().unwrap_or_else(|e|e.into_inner()).upgrade()};
        if live.is_some(){drop(live);return None;}
        if !self.backend.ready()||Instant::now()>=deadline{return None;}
        let binding=self.next_binding.fetch_update(Ordering::AcqRel,Ordering::Acquire,|v|v.checked_add(1)).ok()?;
        struct BindGuard<'a>{backend:&'a dyn Backend,binding:u64,armed:bool}
        impl Drop for BindGuard<'_>{fn drop(&mut self){if self.armed{self.backend.stop_lease(self.binding);}}}
        let mut guard=BindGuard{backend:&*self.backend,binding,armed:true};
        let f=Frame{kind:Kind::Bind,helper:self.helper,build:self.build,binding,publication:0,request:0,subject:[0;16],version:0,context:0,stage:0,state:0,reason:0,remaining_ms:0,payload:vec![]};
        if !self.backend.send(&f.encode().ok()?,deadline){return None;}
        let bound=Frame::decode(&self.backend.receive(deadline)?).ok()?;
        if bound.kind!=Kind::Bound||bound.helper!=self.helper||bound.build!=self.build||bound.binding!=binding{return None;}
        let view=View{pointer:self.backend.cell(binding)?,_root:self.backend.clone()};
        if view.version()!=bound.version||view.context()!=bound.context||Instant::now()>=deadline||!self.available(){return None;}
        let lease=Arc::new(Lease{view,backend:self.backend.clone(),target:self.target.clone(),helper:self.helper,build:self.build,binding,state:Mutex::new(State{sequence:0,context:bound.context,route:None,pending:None}),closed:AtomicBool::new(false),probe:self.probe.clone()});
        *self.current.lock().unwrap_or_else(|e|e.into_inner())=Arc::downgrade(&lease);guard.armed=false;
        if !self.available(){lease.revoke();return None;}Some(lease)
    }
    pub(crate) fn stop(&self){if self.stopped.swap(true,Ordering::AcqRel){return;}let live={self.current.lock().unwrap_or_else(|e|e.into_inner()).upgrade()};if let Some(lease)=live{lease.revoke();}self.backend.retire();}
}
fn stage(stage:Stage)->u32{match stage{Stage::Capture=>1,Stage::Present=>2,Stage::PreWrite=>3,Stage::Final=>4}}
#[cfg(all(test,feature="test-fixtures"))]
mod tests {
    use super::*;
    use crate::native_ime_wire::{Frame,tests::GOLDEN};
    #[repr(C)]
    struct Report {failed:u32,phase:u32,claims:u32,roots:u32,dispatchers:u32,workers:u32,core_clean:u32,disposed:u32,frame_size:u32,bytes:[u8;4096]}
    unsafe extern "C"{
        fn pf_ime_test_wire(input:*const u8,size:u32,output:*mut u8,output_size:*mut u32)->bool;
        fn pf_ime_runtime_case(case:u32,report:*mut Report)->bool;
        fn pf_ime_runtime_contract(case:u32)->u32;
        fn pf_ime_io_contract(case:u32)->u32;
        fn pf_ime_parent_retirement(case:u32)->u32;
        fn pf_ime_synthetic_open()->*mut std::ffi::c_void;
        fn pf_ime_synthetic_send(p:*mut std::ffi::c_void,bytes:*const u8,size:u32)->bool;
        fn pf_ime_synthetic_receive(p:*mut std::ffi::c_void,bytes:*mut u8,size:*mut u32)->bool;
        fn pf_ime_synthetic_cell(p:*mut std::ffi::c_void,binding:u64)->*mut std::ffi::c_void;
        fn pf_ime_synthetic_event(p:*mut std::ffi::c_void,kind:u32);
        fn pf_ime_synthetic_retire(p:*mut std::ffi::c_void);
        fn pf_ime_synthetic_ready(p:*mut std::ffi::c_void)->bool;
        fn pf_ime_synthetic_stop_lease(p:*mut std::ffi::c_void,binding:u64)->bool;
        fn pf_ime_synthetic_close(p:*mut std::ffi::c_void)->bool;
    }
    struct Synthetic {pointer:NonNull<std::ffi::c_void>,guard:Mutex<()>,defer_stop:AtomicBool,pending_stop:Mutex<Option<u64>>}
    unsafe impl Send for Synthetic{}unsafe impl Sync for Synthetic{}
    impl Backend for Synthetic {
        fn send(&self,bytes:&[u8],deadline:Instant)->bool{let _guard=self.guard.lock().unwrap();Instant::now()<deadline&&unsafe{pf_ime_synthetic_send(self.pointer.as_ptr(),bytes.as_ptr(),bytes.len() as u32)}}
        fn receive(&self,deadline:Instant)->Option<Vec<u8>>{let _guard=self.guard.lock().unwrap();let mut bytes=vec![0;4096];let mut size=4096;if Instant::now()>=deadline||!unsafe{pf_ime_synthetic_receive(self.pointer.as_ptr(),bytes.as_mut_ptr(),&mut size)}{return None;}bytes.truncate(size as usize);Some(bytes)}
        fn cell(&self,binding:u64)->Option<NonNull<std::ffi::c_void>>{let _guard=self.guard.lock().unwrap();NonNull::new(unsafe{pf_ime_synthetic_cell(self.pointer.as_ptr(),binding)})}
        fn ready(&self)->bool{if self.pending_stop.lock().unwrap().is_some(){return false;}let _guard=self.guard.lock().unwrap();unsafe{pf_ime_synthetic_ready(self.pointer.as_ptr())}}
        fn stop_lease(&self,binding:u64){
            if self.defer_stop.load(Ordering::Acquire){assert!(self.pending_stop.lock().unwrap().replace(binding).is_none());return;}
            let _guard=self.guard.lock().unwrap();assert!(unsafe{pf_ime_synthetic_stop_lease(self.pointer.as_ptr(),binding)});
        }
        fn retire(&self){let _guard=self.guard.lock().unwrap();unsafe{pf_ime_synthetic_retire(self.pointer.as_ptr())}}
    }
    impl Synthetic{
        fn event(&self){self.event_kind(7);}
        fn event_kind(&self,kind:u32){let _guard=self.guard.lock().unwrap();unsafe{pf_ime_synthetic_event(self.pointer.as_ptr(),kind)}}
        fn complete_stop(&self){let pending=self.pending_stop.lock().unwrap().take();if let Some(binding)=pending{let _guard=self.guard.lock().unwrap();assert!(unsafe{pf_ime_synthetic_stop_lease(self.pointer.as_ptr(),binding)});}}
    }
    impl Drop for Synthetic{fn drop(&mut self){self.complete_stop();assert!(unsafe{pf_ime_synthetic_close(self.pointer.as_ptr())},"synthetic resources remain retained");}}
    fn target()->Target{Target{window:1,focus:2,pid:22,tid:33,created:66,control:vec![6]}}
    fn service(probe:Arc<dyn Fn()->bool+Send+Sync>)->(Service,Arc<Synthetic>){
        let backend=Arc::new(Synthetic{pointer:NonNull::new(unsafe{pf_ime_synthetic_open()}).unwrap(),guard:Mutex::new(()),defer_stop:AtomicBool::new(false),pending_stop:Mutex::new(None)});
        let mut identity=vec![0;104];for (offset,value) in [(0,11u32),(4,22),(8,33),(12,44)]{identity[offset..offset+4].copy_from_slice(&value.to_le_bytes());}
        for (offset,value) in [(16,55u64),(24,66),(32,77)]{identity[offset..offset+8].copy_from_slice(&value.to_le_bytes());}
        identity[40..72].fill(68);identity[72..104].fill(85);
        let root=Service::authenticate(backend.clone(),target(),[17;16],[160;16],identity,probe,Instant::now()+std::time::Duration::from_secs(2)).unwrap();(root,backend)
    }
    fn lease(probe:Arc<dyn Fn()->bool+Send+Sync>)->(Arc<Lease>,Arc<Synthetic>){let(root,backend)=service(probe);let l=root.bind(Instant::now()+std::time::Duration::from_secs(2)).unwrap();(l,backend)}
    fn run(case:u32)->Report{
        let mut r=Report{failed:0,phase:0,claims:0,roots:0,dispatchers:0,workers:0,core_clean:0,disposed:0,frame_size:0,bytes:[0;4096]};
        assert!(unsafe{pf_ime_runtime_case(case,&mut r)});assert_eq!(r.failed,0,"runtime scenario {case}");r
    }
    #[test]fn native_ime_service_cpp_and_rust_share_the_manual_wire_golden(){
        let mut bytes=[0;4096];let mut size=4096;
        assert!(unsafe{pf_ime_test_wire(GOLDEN.as_ptr(),128,bytes.as_mut_ptr(),&mut size)});assert_eq!(size,128);assert_eq!(&bytes[..128],GOLDEN);
        for offset in [0,4,6,12,100,108]{let mut bad=GOLDEN;bad[offset]=255;size=4096;assert!(!unsafe{pf_ime_test_wire(bad.as_ptr(),128,bytes.as_mut_ptr(),&mut size)});}
    }
    #[test]fn native_ime_service_bootstrap_claim_precedes_root_dispatcher_and_worker(){for c in 1..=4{run(c);}}
    #[test]fn native_ime_service_authentication_and_bind_fail_closed(){for c in 5..=7{run(c);}}
    #[test]fn native_ime_service_actual_core_crosses_the_native_runtime_and_wire(){let r=run(0);let f=Frame::decode(&r.bytes[..r.frame_size as usize]).unwrap();assert_eq!(f.state,2);assert_eq!(f.binding,2);assert_eq!(r.core_clean,1);assert_eq!(r.disposed,1);}
    #[test]fn native_ime_service_reentrant_core_and_delayed_invalidate(){run(8);run(9);}
    #[test]fn native_ime_service_retirement_disconnect_and_overload(){for c in 10..=12{run(c);}}
    #[test]fn native_ime_service_private_source_consumes_actual_runtime_and_shared_version(){
        use crate::{auto_paste::Observation,native_ime_gate::{Source,OperationGate}};
        let(l,backend)=lease(Arc::new(||true));let source=Source::native_test(l);
        let facts=Observation{target:target(),normal:true,same_desktop:true,editable_edge:true,ime:crate::auto_paste::Ime::Unknown,watch_valid:true};
        let mut gate=OperationGate::new(source,facts.target.clone(),123,Instant::now()+std::time::Duration::from_secs(3)).unwrap();
        assert!(gate.qualify(Stage::PreWrite,facts.clone()).is_some());let permit=gate.permit().unwrap();assert!(permit.write_valid());
        backend.event();assert!(!permit.write_valid(),"shared revocation must precede queued Invalidate");assert!(gate.qualify(Stage::Final,facts).is_none());assert!(!gate.consume_send());
    }
    #[test]fn native_ime_service_target_recheck_and_expired_budget_cannot_grant(){
        use std::sync::atomic::AtomicUsize;
        let calls=Arc::new(AtomicUsize::new(0));let count=calls.clone();let(l,_)=lease(Arc::new(move||count.fetch_add(1,Ordering::AcqRel)==0));
        let scope=l.scope(&target(),123).unwrap();assert!(l.read(Ticket{scope,request:1,stage:Stage::Capture},Instant::now()+std::time::Duration::from_secs(1)).is_none());assert_eq!(l.version(),0);
        let(l,_)=lease(Arc::new(||true));let scope=l.scope(&target(),1).unwrap();assert!(l.read(Ticket{scope,request:1,stage:Stage::Capture},Instant::now()).is_none());
    }
    #[test]fn native_ime_service_retired_lease_keeps_the_service_for_a_new_binding(){
        let(root,backend)=service(Arc::new(||true));let deadline=||Instant::now()+std::time::Duration::from_secs(2);
        let first=root.bind(deadline()).unwrap();let pinned=first.clone();assert_eq!(first.binding,2);drop(first);
        assert!(root.bind(deadline()).is_none(),"live consumers retain the old view");drop(pinned);assert!(backend.ready());
        let second=root.bind(deadline()).unwrap();assert_eq!(second.binding,3);let scope=second.scope(&target(),7).unwrap();
        assert_eq!(second.read(Ticket{scope,request:1,stage:Stage::Capture},deadline()).unwrap().composition,Composition::NoComposition);
        root.stop();assert_eq!(second.version(),0);
    }
    #[test]fn native_ime_service_claim_layout_queue_capacity_and_stable_name(){assert_eq!(unsafe{pf_ime_runtime_contract(0)},0);}
    #[test]fn native_ime_service_partial_pending_cancelled_and_truncated_io(){for case in 0..=5{assert_eq!(unsafe{pf_ime_io_contract(case)},0,"IO case {case}");}}
    #[test]fn native_ime_service_parent_retirement_disconnects_after_the_io_owner_returns(){for case in 0..=2{assert_eq!(unsafe{pf_ime_parent_retirement(case)},0,"retirement case {case}");}}
    #[test]fn native_ime_service_exported_hook_forwards_negative_and_nonremoved_messages(){assert_eq!(unsafe{pf_ime_runtime_contract(1)},0);}
    #[test]fn native_ime_service_core_retains_the_shared_view_and_zero_is_absorbing(){assert_eq!(unsafe{pf_ime_runtime_contract(2)},0);}
    #[test]fn native_ime_service_old_binding_and_queued_deadline_cannot_grant(){assert_eq!(unsafe{pf_ime_runtime_contract(3)},0);}
    #[test]fn native_ime_service_reentrant_wake_cannot_destroy_an_active_callback(){assert_eq!(unsafe{pf_ime_runtime_contract(4)},0);}
    #[test]fn native_ime_service_native_present_uses_the_mapped_version_at_consumption(){
        use crate::{auto_paste::{Observation,Ime,TargetValidity},native_ime_gate::{Presentation,Prepare,Source}};
        struct Watch;impl TargetValidity for Watch{fn valid(&self)->bool{true}}
        let(l,backend)=lease(Arc::new(||true));let source=Source::native_test(l);
        let facts=Observation{target:target(),normal:true,same_desktop:true,editable_edge:true,ime:Ime::Unknown,watch_valid:true};
        let p=Presentation::capture(source,&facts,Arc::new(Watch),Instant::now()+std::time::Duration::from_secs(2)).unwrap();
        let Prepare::Permit(permit)=p.prepare()else{panic!("native present permit")};backend.event();assert!(!permit.consume());
    }
    #[test]fn native_ime_service_invalidate_without_pending_and_old_scope_are_isolated(){
        let(l,backend)=lease(Arc::new(||true));backend.event();
        let mut f=l.frame(Kind::Invalidate);f.publication=1;f.version=l.version();f.context=1;f.reason=3;
        let bytes=f.encode().unwrap();assert!(l.ingest(&bytes));assert_eq!(l.state.lock().unwrap().sequence,1);
        let mut old=f.clone();old.binding=999;old.publication=u64::MAX;old.context=u64::MAX;assert!(l.ingest(&old.encode().unwrap()));
        assert_eq!(l.state.lock().unwrap().sequence,1);assert!(l.available());assert!(!l.ingest(&bytes));assert_eq!(l.version(),0);
    }
    #[test]fn native_ime_service_cached_writer_check_never_waits_for_the_transport(){
        use crate::{auto_paste::{Cancellation,Observation,Ime},native_ime_gate::{OperationGate,Source}};
        let(l,backend)=lease(Arc::new(||true));let source=Source::native_test(l);
        let facts=Observation{target:target(),normal:true,same_desktop:true,editable_edge:true,ime:Ime::Unknown,watch_valid:true};
        let deadline=Instant::now()+std::time::Duration::from_secs(3);let mut gate=OperationGate::new(source,facts.target.clone(),9,deadline).unwrap();
        gate.qualify(Stage::PreWrite,facts).unwrap();let token=Cancellation::new(deadline);assert!(token.bind_ime(gate.permit().unwrap()));
        {let _io=backend.guard.lock().unwrap();assert!(token.write_valid());}
        backend.event();{let _io=backend.guard.lock().unwrap();assert!(!token.write_valid());}
    }
    fn owned_presentation()->(Arc<Service>,Arc<Synthetic>,Arc<crate::native_ime_gate::Presentation>,crate::auto_paste::Observation){
        use crate::{auto_paste::{Observation,Ime,TargetValidity},native_ime_gate::SourceFactory};
        struct Watch;impl TargetValidity for Watch{fn valid(&self)->bool{true}}
        let(root,backend)=service(Arc::new(||true));let root=Arc::new(root);
        let facts=Observation{target:target(),normal:true,same_desktop:true,editable_edge:true,ime:Ime::Unknown,watch_valid:true};
        let p=SourceFactory::native_test(root.clone()).capture(&facts,Arc::new(Watch),Instant::now()+std::time::Duration::from_secs(2)).unwrap();
        (root,backend,p,facts)
    }
    #[test]fn native_ime_service_present_and_return_use_different_native_bindings(){
        use crate::native_ime_gate::Prepare;
        let(root,backend,p,facts)=owned_presentation();let old=root.current.lock().unwrap().upgrade().unwrap();assert_eq!(old.binding,2);
        let mut stale=old.frame(Kind::Invalidate);stale.publication=99;stale.version=1;stale.context=1;stale.reason=3;
        let stale_invalidation=stale.encode().unwrap();stale.kind=Kind::Result;stale.request=91;stale.subject=[4;16];stale.stage=3;stale.state=2;stale.reason=0;stale.remaining_ms=100;
        let stale_result=stale.encode().unwrap();
        let Prepare::Permit(permit)=p.prepare()else{panic!("present permission")};assert!(permit.consume());assert_eq!(old.version(),0);
        assert!(root.bind(Instant::now()+std::time::Duration::from_secs(2)).is_none());drop(old);assert!(backend.ready());
        backend.event_kind(6);backend.event_kind(5);
        let admission=p.source().admit(&facts.target,9,Instant::now()+std::time::Duration::from_secs(3)).unwrap();
        let mut gate=admission.returned(&facts).unwrap();let new=root.current.lock().unwrap().upgrade().unwrap();assert_eq!(new.binding,3);
        assert!(new.ingest(&stale_invalidation));assert!(new.ingest(&stale_result));assert_eq!(new.state.lock().unwrap().sequence,0);assert!(new.available());
        assert!(gate.qualify(Stage::PreWrite,facts.clone()).is_some());let token=gate.permit().unwrap();assert!(token.write_valid());
        backend.event_kind(6);backend.event_kind(5);assert!(!token.write_valid());assert!(gate.qualify(Stage::Final,facts).is_none());assert!(!gate.consume_send());
        drop(new);drop(gate);drop(token);drop(admission);assert!(!root.available());assert_eq!(p.source().available(),false);
    }
    #[test]fn native_ime_service_return_waits_for_stop_ack_not_only_reference_release(){
        use crate::native_ime_gate::Prepare;
        let(root,backend,p,facts)=owned_presentation();backend.defer_stop.store(true,Ordering::Release);
        let Prepare::Permit(permit)=p.prepare()else{panic!("present permission")};assert!(permit.consume());
        assert!(root.current.lock().unwrap().upgrade().is_none());assert!(!backend.ready());
        assert!(root.bind(Instant::now()+std::time::Duration::from_secs(2)).is_none());
        backend.complete_stop();assert!(backend.ready());
        let admission=p.source().admit(&facts.target,9,Instant::now()+std::time::Duration::from_secs(3)).unwrap();
        let mut gate=admission.returned(&facts).unwrap();assert!(gate.qualify(Stage::PreWrite,facts).is_some());
        backend.defer_stop.store(false,Ordering::Release);drop(gate);drop(admission);
    }
    #[test]fn native_ime_service_unconfirmed_stop_makes_the_return_attempt_terminal(){
        use crate::native_ime_gate::Prepare;
        let(root,backend,p,facts)=owned_presentation();backend.defer_stop.store(true,Ordering::Release);
        let Prepare::Permit(permit)=p.prepare()else{panic!("present permission")};assert!(permit.consume());
        let admission=p.source().admit(&facts.target,9,Instant::now()+std::time::Duration::from_secs(3)).unwrap();
        assert!(admission.returned(&facts).is_none());assert!(!root.available());backend.complete_stop();
        assert!(admission.returned(&facts).is_none());assert!(root.bind(Instant::now()+std::time::Duration::from_secs(2)).is_none());
    }
    #[test]fn native_ime_service_wrong_target_cannot_take_an_unused_binding(){
        let(root,_)=service(Arc::new(||true));let mut wrong=target();wrong.control.push(99);
        assert!(root.bind_target(&wrong,Instant::now()+std::time::Duration::from_secs(2)).is_none());
        let good=root.bind_target(&target(),Instant::now()+std::time::Duration::from_secs(2)).unwrap();assert_eq!(good.binding,2);
        root.stop();assert_eq!(good.version(),0);assert!(!root.available());assert!(root.bind(Instant::now()+std::time::Duration::from_secs(2)).is_none());
    }
    #[test]fn native_ime_service_not_ready_never_sends_bind_or_allocates_an_id(){
        use std::sync::atomic::AtomicUsize;
        struct Pending{sent:AtomicUsize,stops:AtomicUsize}
        impl Backend for Pending{
            fn send(&self,_:&[u8],_:Instant)->bool{self.sent.fetch_add(1,Ordering::AcqRel);false}
            fn receive(&self,_:Instant)->Option<Vec<u8>>{None}
            fn cell(&self,_:u64)->Option<NonNull<std::ffi::c_void>>{panic!("unconfirmed stop cannot open a view")}
            fn ready(&self)->bool{false}
            fn stop_lease(&self,_:u64){self.stops.fetch_add(1,Ordering::AcqRel);}
            fn retire(&self){}
        }
        let backend=Arc::new(Pending{sent:AtomicUsize::new(0),stops:AtomicUsize::new(0)});
        let root=Service{backend:backend.clone(),target:target(),helper:[17;16],build:[160;16],probe:Arc::new(||true),next_binding:AtomicU64::new(2),binding_busy:AtomicBool::new(false),current:Mutex::new(Weak::new()),stopped:AtomicBool::new(false)};
        assert!(root.bind(Instant::now()+std::time::Duration::from_secs(2)).is_none());
        assert_eq!(backend.sent.load(Ordering::Acquire),0,"must reject before a Bind reaches the transport");
        assert_eq!(backend.stops.load(Ordering::Acquire),0);assert_eq!(root.next_binding.load(Ordering::Acquire),2);
    }
    #[test]fn native_ime_service_real_coordinator_binds_only_after_return_and_fresh_target_check(){
        use crate::{auto_paste::*,native_ime_gate::{Admission,SessionSource,Prepare}};
        use std::sync::atomic::AtomicUsize;
        struct Writer{root:Arc<Service>,writes:Arc<AtomicUsize>}
        impl PasteWrite for Writer{
            fn write(&mut self,_:&str,_:u32,cancel:Arc<Cancellation>)->Result<Receipt,ClipboardFact>{
                assert!(cancel.write_valid());assert_eq!(self.root.current.lock().unwrap().upgrade().unwrap().binding,3);
                self.writes.fetch_add(1,Ordering::AcqRel);Ok(Receipt{operation:1,owner:1,sequence:20,marker:[0;28]})
            }
            fn matches(&mut self,_:&Receipt)->ReceiptCheck{ReceiptCheck::Match}
        }
        struct Flow{root:Arc<Service>,source:SessionSource,facts:Observation,scenario:u8,returned:AtomicBool,observes:AtomicUsize,writes:Arc<AtomicUsize>,sends:AtomicUsize}
        impl Ports for Flow{
            fn ime_admission(&self,target:&Target,subject:u128,deadline:Instant)->Option<Admission>{
                assert!(self.root.current.lock().unwrap().upgrade().is_none());self.source.admit(target,subject,deadline)
            }
            fn sequence(&self)->Option<u32>{Some(10)}
            fn writer(&self)->Option<Box<dyn PasteWrite>>{Some(Box::new(Writer{root:self.root.clone(),writes:self.writes.clone()}))}
            fn hide(&self,_:&str,_:&Cancellation)->bool{true}
            fn restore(&self,_:&Target,_:&Cancellation)->bool{self.returned.store(true,Ordering::Release);true}
            fn released(&self,_:&Cancellation)->bool{self.returned.load(Ordering::Acquire)}
            fn observe(&self,_:&Target,cancel:&Cancellation)->Option<Observation>{
                assert!(self.returned.load(Ordering::Acquire));
                if self.observes.fetch_add(1,Ordering::AcqRel)==0{assert!(self.root.current.lock().unwrap().upgrade().is_none());}
                let mut facts=self.facts.clone();if self.scenario==1{cancel.cancel();}if self.scenario==2{facts.target.control.push(99);}Some(facts)
            }
            fn ready_to_send(&self,_:&Target,cancel:&Cancellation)->bool{cancel.valid()}
            fn send(&self)->u32{self.sends.fetch_add(1,Ordering::AcqRel);4}
        }
        for scenario in 0..3{
            let(root,_backend,p,facts)=owned_presentation();
            let Prepare::Permit(permit)=p.prepare()else{panic!("present permission")};assert!(permit.consume());
            let mut initial=facts.clone();initial.ime=Ime::Idle;let c=Coordinator::new(true);c.bind("panel",Some(initial));
            let flow=Flow{root:root.clone(),source:p.source(),facts,scenario,returned:AtomicBool::new(false),observes:AtomicUsize::new(0),writes:Arc::new(AtomicUsize::new(0)),sends:AtomicUsize::new(0)};
            let result=c.execute("panel","request","clip",&flow);
            let expected=usize::from(scenario==0);assert_eq!(flow.writes.load(Ordering::Acquire),expected);assert_eq!(flow.sends.load(Ordering::Acquire),expected);
            assert_eq!(root.next_binding.load(Ordering::Acquire),if scenario==0{4}else{3});assert!(!root.available());
            assert_eq!(result.clipboard,if scenario==0{ClipboardFact::Written}else{ClipboardFact::NotWritten});
            assert_eq!(result.input,if scenario==0{InputFact::Complete}else{InputFact::NotSent});
        }
    }
}
