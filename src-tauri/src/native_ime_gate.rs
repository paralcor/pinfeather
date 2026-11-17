//! Native IME qualification shared by production consumers and synthetic tests.
use crate::auto_paste::{Ime, Observation, Target, TargetValidity};
use crate::native_ime_contract::{Check, Composition, Invocation, InvocationPhase, PasteLease, Receive, Reply, Scope, Stage, Ticket};
use std::sync::{Arc, Mutex, OnceLock, atomic::{AtomicBool, AtomicU8, Ordering}};
use std::time::Instant;

#[derive(Clone)]
pub struct Source { kind: SourceKind, closed:Arc<AtomicBool> }
#[derive(Clone)]
enum SourceKind {
    Unavailable,
    Native(Arc<crate::native_ime_service::Lease>),
    #[cfg(test)]
    Synthetic(Arc<Synthetic>,u64),
}
impl Source {
    fn new(kind:SourceKind)->Self{Self{kind,closed:Arc::new(AtomicBool::new(false))}}
    pub fn unavailable()->Self{Self::new(SourceKind::Unavailable)}
    pub(crate) fn available(&self)->bool{self.version()!=0}
    fn cancel(&self){
        self.closed.store(true,Ordering::Release);
        if let SourceKind::Native(s)=&self.kind{s.revoke();}
    }
    fn scope(&self,_target:&Target,_subject:u128)->Option<Scope>{
        if !self.available(){return None;}
        match &self.kind{SourceKind::Unavailable=>None,SourceKind::Native(s)=>s.scope(_target,_subject),
            #[cfg(test)]SourceKind::Synthetic(s,binding)=>(* _target==s.target).then(||Scope::new(s.id,*binding,_subject)).flatten()}
    }
    fn version(&self)->u64{
        if self.closed.load(Ordering::Acquire){return 0;}
        match &self.kind{SourceKind::Unavailable=>0,SourceKind::Native(s)=>s.version(),#[cfg(test)]SourceKind::Synthetic(s,_)=>s.version.load(Ordering::Acquire)}
    }
    fn read(&self,_ticket:Ticket,_deadline:Instant)->Option<Reply>{
        if !self.available(){return None;}
        match &self.kind{SourceKind::Unavailable=>None,SourceKind::Native(s)=>s.read(_ticket,_deadline),
            #[cfg(test)]SourceKind::Synthetic(s,_)=>{
                let reply=Reply{ticket:_ticket,version:s.version.load(Ordering::Acquire),composition:match s.composition.load(Ordering::Acquire){1=>Composition::NoComposition,2=>Composition::Composing,_=>Composition::Unknown}};
                let hook={s.on_read.lock().unwrap_or_else(|e|e.into_inner()).take()};
                if let Some(hook)=hook{hook(_ticket.stage);}Some(reply)
            }
        }
    }
    #[cfg(test)]
    pub(crate) fn native_test(lease:Arc<crate::native_ime_service::Lease>)->Self{Self::new(SourceKind::Native(lease))}
    #[cfg(test)]
    pub(crate) fn test_ready(target:Target)->Self{
        Self::new(SourceKind::Synthetic(Arc::new(Synthetic{target,id:uuid::Uuid::new_v4().as_u128(),version:std::sync::atomic::AtomicU64::new(7),on_read:Mutex::new(None),composition:AtomicU8::new(1),next_binding:std::sync::atomic::AtomicU64::new(2)}),1))
    }
    #[cfg(test)]
    pub(crate) fn set_composition(&self,value:Composition){
        if let SourceKind::Synthetic(s,_) = &self.kind{
            let value=match value{Composition::NoComposition=>1,Composition::Composing=>2,Composition::Unknown=>0};
            if s.composition.swap(value,Ordering::AcqRel)!=value{self.dirty();}
        }
    }
    #[cfg(test)]
    pub(crate) fn dirty(&self){if let SourceKind::Synthetic(s,_)=&self.kind{let _=s.version.fetch_update(Ordering::AcqRel,Ordering::Acquire,|v|Some(crate::native_ime_contract::next_source_version(v)));}}
    #[cfg(test)]
    pub(crate) fn on_read(&self,hook:impl Fn(Stage)+Send+Sync+'static){if let SourceKind::Synthetic(s,_)=&self.kind{*s.on_read.lock().unwrap()=Some(Arc::new(hook));}}
    #[cfg(test)]
    fn owner_kind(&self)->OwnerKind{match &self.kind{SourceKind::Synthetic(s,_)=>OwnerKind::Synthetic(s.clone()),_=>OwnerKind::Unavailable}}
    #[cfg(test)]
    fn fresh_test(&self)->Self{
        let SourceKind::Synthetic(s,_) = &self.kind else{return Self::unavailable();};
        let binding=s.next_binding.fetch_add(1,Ordering::AcqRel);Self::new(SourceKind::Synthetic(s.clone(),binding))
    }
}
#[cfg(test)]
struct Synthetic {target:Target,id:u128,version:std::sync::atomic::AtomicU64,composition:AtomicU8,on_read:Mutex<Option<Arc<dyn Fn(Stage)+Send+Sync>>>,next_binding:std::sync::atomic::AtomicU64}

pub(crate) enum SourceFactory {
    Unavailable,
    #[allow(dead_code)] // A real target factory needs separately qualified capabilities.
    Native(Arc<crate::native_ime_service::Service>),
}
impl SourceFactory {
    pub(crate) fn available(&self)->bool{match self{Self::Unavailable=>false,Self::Native(root)=>root.available()}}
    pub(crate) fn capture(&self,facts:&Observation,watch:Arc<dyn TargetValidity>,deadline:Instant)->Option<Arc<Presentation>>{
        let Self::Native(root)=self else{return None;};
        if !facts.target_eligible()||Instant::now()>=deadline||!watch.valid(){return None;}
        let source=Source::new(SourceKind::Native(root.bind_target(&facts.target,deadline)?));
        Presentation::capture_owned(source,OwnerKind::Native(root.clone()),facts,watch,deadline)
    }
    #[cfg(test)]
    pub(crate) fn native_test(root:Arc<crate::native_ime_service::Service>)->Self{Self::Native(root)}
}

enum OwnerKind {Unavailable,Native(Arc<crate::native_ime_service::Service>),#[cfg(test)]Synthetic(Arc<Synthetic>)}
const CAPTURING:u8=0;
const PRESENTED:u8=1;
const ADMITTED:u8=2;
const CLOSED:u8=3;
struct Owner {kind:OwnerKind,target:Target,watch:Arc<dyn TargetValidity>,phase:AtomicU8,capture:Mutex<Option<Source>>,operation:Mutex<Option<Source>>}
impl Owner {
    fn valid(&self)->bool{
        if self.phase.load(Ordering::Acquire)==CLOSED{return false;}
        if !self.watch.valid(){self.cancel();return false;}true
    }
    fn retire_capture(&self){let source={self.capture.lock().unwrap_or_else(|e|e.into_inner()).take()};if let Some(s)=source{s.cancel();}}
    fn capture_source(&self)->Source{self.capture.lock().unwrap_or_else(|e|e.into_inner()).clone().unwrap_or_else(Source::unavailable)}
    fn cancel(&self){
        if self.phase.swap(CLOSED,Ordering::AcqRel)==CLOSED{return;}
        self.retire_capture();
        let operation={self.operation.lock().unwrap_or_else(|e|e.into_inner()).take()};if let Some(s)=operation{s.cancel();}
        if let OwnerKind::Native(root)=&self.kind{root.stop();}
    }
    fn bind(&self,deadline:Instant)->Option<Source>{
        if !self.valid()||self.phase.load(Ordering::Acquire)!=ADMITTED||Instant::now()>=deadline{return None;}
        let source=match &self.kind{
            OwnerKind::Unavailable=>return None,
            OwnerKind::Native(root)=>Source::new(SourceKind::Native(root.bind_target(&self.target,deadline)?)),
            #[cfg(test)]OwnerKind::Synthetic(s)=>{
                let binding=s.next_binding.fetch_update(Ordering::AcqRel,Ordering::Acquire,|v|v.checked_add(1)).ok()?;
                Source::new(SourceKind::Synthetic(s.clone(),binding))
            },
        };
        {let mut slot=self.operation.lock().unwrap_or_else(|e|e.into_inner());
            if self.phase.load(Ordering::Acquire)!=ADMITTED||slot.is_some(){drop(slot);source.cancel();return None;}
            *slot=Some(source.clone());
        }
        if !self.valid()||Instant::now()>=deadline{source.cancel();return None;}Some(source)
    }
}
impl Drop for Owner{fn drop(&mut self){self.cancel();}}

#[derive(Clone)]
pub(crate) struct SessionSource(Option<Arc<Owner>>);
impl SessionSource {
    pub(crate) fn unavailable()->Self{Self(None)}
    pub(crate) fn available(&self)->bool{self.0.as_ref().is_some_and(|o|!matches!(o.kind,OwnerKind::Unavailable)&&o.valid()&&o.phase.load(Ordering::Acquire)==PRESENTED)}
    pub(crate) fn admit(&self,target:&Target,subject:u128,deadline:Instant)->Option<Admission>{
        let owner=self.0.as_ref()?;
        if !self.available()||target!=&owner.target||subject==0||Instant::now()>=deadline{return None;}
        if owner.phase.compare_exchange(PRESENTED,ADMITTED,Ordering::AcqRel,Ordering::Acquire).is_err(){return None;}
        Some(Admission{owner:owner.clone(),subject,deadline,used:AtomicBool::new(false)})
    }
}

/// A one-shot route to a fresh post-return lease; it grants no clipboard authority.
pub struct Admission {owner:Arc<Owner>,subject:u128,deadline:Instant,used:AtomicBool}
impl Admission {
    pub(crate) fn returned(&self,facts:&Observation)->Option<OperationGate>{
        if self.used.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).is_err(){return None;}
        let result=(||{
            if facts.target!=self.owner.target||!facts.target_eligible(){return None;}
            OperationGate::new(self.owner.bind(self.deadline)?,self.owner.target.clone(),self.subject,self.deadline)
        })();
        if result.is_none(){self.owner.cancel();}result
    }
    #[cfg(test)]
    pub(crate) fn test(source:&Source,target:&Target,subject:u128,deadline:Instant)->Option<Self>{
        if !source.available(){return None;}
        let owner=Arc::new(Owner{kind:source.owner_kind(),target:target.clone(),watch:Arc::new(TestWatch),phase:AtomicU8::new(PRESENTED),capture:Mutex::new(None),operation:Mutex::new(None)});
        SessionSource(Some(owner)).admit(target,subject,deadline)
    }
}
impl Drop for Admission{fn drop(&mut self){self.owner.cancel();}}
#[cfg(test)]
struct TestWatch;
#[cfg(test)]
impl TargetValidity for TestWatch{fn valid(&self)->bool{true}}

pub(crate) struct Presentation {
    owner:Arc<Owner>,scope:Scope,deadline:Instant,invocation:Mutex<Invocation>,panel:OnceLock<String>,
}
pub(crate) enum Prepare {Permit(PresentPermit),Pending,Rejected}
pub(crate) struct PresentPermit {owner:Arc<Presentation>,ticket:Ticket}
impl Presentation {
    #[cfg(test)]
    pub(crate) fn capture(source:Source,facts:&Observation,watch:Arc<dyn TargetValidity>,deadline:Instant)->Option<Arc<Self>>{
        let kind=source.owner_kind();Self::capture_owned(source,kind,facts,watch,deadline)
    }
    fn capture_owned(source:Source,kind:OwnerKind,facts:&Observation,watch:Arc<dyn TargetValidity>,deadline:Instant)->Option<Arc<Self>>{
        if !facts.target_eligible(){return None;}
        let owner=Arc::new(Owner{kind,target:facts.target.clone(),watch,phase:AtomicU8::new(CAPTURING),capture:Mutex::new(Some(source.clone())),operation:Mutex::new(None)});
        let scope=source.scope(&facts.target,uuid::Uuid::new_v4().as_u128())?;
        let mut invocation=Invocation::new(scope,deadline);let ticket=invocation.pending()?;
        let reply=source.read(ticket,deadline)?;
        let check=Check{now:Instant::now(),version:source.version(),target_valid:owner.valid()};
        if invocation.receive(reply,check)!=Receive::Accepted{return None;}
        Some(Arc::new(Self{owner,scope,deadline,invocation:Mutex::new(invocation),panel:OnceLock::new()}))
    }
    fn check(&self)->Check{Check{now:Instant::now(),version:self.owner.capture_source().version(),target_valid:self.owner.valid()}}
    pub(crate) fn prepare(self:&Arc<Self>)->Prepare{
        if matches!(self.owner.phase.load(Ordering::Acquire),PRESENTED|ADMITTED){return Prepare::Pending;}
        if !self.effects_valid(){self.cancel();return Prepare::Rejected;}
        let check=self.check();
        let ticket={let mut i=self.invocation.lock().unwrap_or_else(|e|e.into_inner());
            match i.phase(){
                InvocationPhase::CheckingPresent|InvocationPhase::Presenting|InvocationPhase::Ready=>return Prepare::Pending,
                InvocationPhase::AwaitingReady=>i.ready(self.scope,check),
                _=>None,
            }};
        let Some(ticket)=ticket else{self.cancel();return Prepare::Rejected;};
        let Some(reply)=self.owner.capture_source().read(ticket,self.deadline)else{self.cancel();return Prepare::Rejected;};
        if !self.effects_valid(){self.cancel();return Prepare::Rejected;}
        let check=self.check();
        let accepted=self.invocation.lock().unwrap_or_else(|e|e.into_inner()).receive(reply,check)==Receive::Accepted;
        if !accepted{self.cancel();return Prepare::Rejected;}
        Prepare::Permit(PresentPermit{owner:self.clone(),ticket})
    }
    pub(crate) fn cancel(&self){self.owner.cancel();}
    pub(crate) fn bind_panel(&self,session:&str)->bool{self.panel.set(session.to_owned()).is_ok()}
    pub(crate) fn effects_valid(&self)->bool{Instant::now()<self.deadline&&self.owner.valid()}
    fn binding_valid_at(&self,now:Instant)->bool{self.owner.valid()&&(self.owner.phase.load(Ordering::Acquire)!=CAPTURING||now<self.deadline)}
    pub(crate) fn binding_valid(&self)->bool{self.binding_valid_at(Instant::now())}
    pub(crate) fn deadline(&self)->Instant{self.deadline}
    pub(crate) fn source(&self)->SessionSource{
        if self.invocation.lock().unwrap_or_else(|e|e.into_inner()).phase()!=InvocationPhase::Ready{SessionSource::unavailable()}else{SessionSource(Some(self.owner.clone()))}
    }
    pub(crate) fn target(&self)->&Target{&self.owner.target}
}
impl PresentPermit {
    pub(crate) fn belongs_to(&self,owner:&Arc<Presentation>)->bool{Arc::ptr_eq(&self.owner,owner)}
    pub(crate) fn consume(&self)->bool{
        if self.owner.owner.phase.load(Ordering::Acquire)!=CAPTURING{return false;}
        if !self.owner.effects_valid(){self.owner.cancel();return false;}
        let check=self.owner.check();
        let consumed=self.owner.invocation.lock().unwrap_or_else(|e|e.into_inner()).consume_present(self.ticket,check);
        if !consumed{return false;}
        if self.owner.owner.phase.compare_exchange(CAPTURING,PRESENTED,Ordering::AcqRel,Ordering::Acquire).is_err(){return false;}
        self.owner.owner.retire_capture();self.owner.owner.valid()
    }
    pub(crate) fn effects_valid(&self)->bool{self.owner.effects_valid()}
}

/// Immutable armed version plus monotonic stage/revocation; cached consumers never lock.
pub(crate) struct ImePermit {source:Source,version:u64,deadline:Instant,revoked:AtomicBool,stage:AtomicU8,consumed:AtomicBool}
impl ImePermit {
    pub(crate) fn valid(&self)->bool{
        if self.revoked.load(Ordering::Acquire){return false;}
        if Instant::now()>=self.deadline||self.version==0||self.source.version()!=self.version{self.revoked.store(true,Ordering::Release);return false;}
        true
    }
    pub(crate) fn write_valid(&self)->bool{self.stage.load(Ordering::Acquire)==1&&self.valid()}
    fn final_verified(&self){self.stage.store(2,Ordering::Release);}
    pub(crate) fn consume_send(&self)->bool{self.stage.load(Ordering::Acquire)==2&&self.valid()&&self.consumed.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).is_ok()&&self.valid()}
}
pub(crate) struct OperationGate {source:Source,target:Target,scope:Scope,deadline:Instant,lease:PasteLease,permit:OnceLock<Arc<ImePermit>>}
impl OperationGate {
    pub(crate) fn new(source:Source,target:Target,subject:u128,deadline:Instant)->Option<Self>{
        let scope=source.scope(&target,subject)?;
        Some(Self{source,target,scope,deadline,lease:PasteLease::new(scope,deadline),permit:OnceLock::new()})
    }
    pub(crate) fn qualify(&mut self,stage:Stage,facts:Observation)->Option<Observation>{
        if facts.target!=self.target||!facts.target_eligible(){return None;}
        let check=Check{now:Instant::now(),version:self.source.version(),target_valid:true};
        let ticket=match stage{Stage::PreWrite=>self.lease.pending()?,Stage::Final=>{
            if let Some(p)=self.permit.get(){p.stage.store(0,Ordering::Release);}
            self.lease.begin_final(self.scope,check)?
        },_=>return None};
        if ticket.stage!=stage{return None;}
        let reply=self.source.read(ticket,self.deadline)?;
        let check=Check{now:Instant::now(),version:self.source.version(),target_valid:true};
        if self.lease.receive(reply,check)!=Receive::Accepted{return None;}
        match stage{
            Stage::PreWrite=>{self.permit.set(Arc::new(ImePermit{source:self.source.clone(),version:reply.version,deadline:self.deadline,revoked:AtomicBool::new(false),stage:AtomicU8::new(1),consumed:AtomicBool::new(false)})).ok()?;},
            Stage::Final=>self.permit.get()?.final_verified(),_=>return None,
        }
        Some(Observation{ime:Ime::Idle,..facts})
    }
    pub(crate) fn permit(&self)->Option<Arc<ImePermit>>{self.permit.get().cloned()}
    pub(crate) fn consume_send(&mut self)->bool{self.lease.consume_send(Check{now:Instant::now(),version:self.source.version(),target_valid:true})}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    struct Watch(AtomicBool);
    impl TargetValidity for Watch{fn valid(&self)->bool{self.0.load(Ordering::Acquire)}}
    pub(super) fn facts()->Observation{Observation{target:Target{window:1,focus:2,pid:3,tid:4,created:5,control:vec![6]},normal:true,same_desktop:true,editable_edge:true,ime:Ime::Unknown,watch_valid:true}}
    #[test]fn native_ime_present_consumption_retires_the_capture_lease(){
        let f=facts();let source=Source::test_ready(f.target.clone());
        let p=Presentation::capture(source.clone(),&f,Arc::new(Watch(AtomicBool::new(true))),Instant::now()+Duration::from_secs(2)).unwrap();
        let Prepare::Permit(permit)=p.prepare()else{panic!("present permission")};
        assert!(permit.consume());
        assert!(!source.available(),"consumed presentation must retire its capture lease");
        assert!(p.source().available(),"the session still owns the route for a fresh operation lease");
    }
    #[test]fn native_ime_unavailable_factory_does_not_call_the_target_adapter(){
        struct Forbidden;impl TargetValidity for Forbidden{fn valid(&self)->bool{panic!("Unavailable must not inspect the target")}}
        let factory=SourceFactory::Unavailable;assert!(!factory.available());
        assert!(factory.capture(&facts(),Arc::new(Forbidden),Instant::now()+Duration::from_secs(2)).is_none());
    }
    #[test]fn native_ime_unavailable_cannot_qualify_legacy_idle(){
        let mut f=facts();f.ime=Ime::Idle;let source=Source::unavailable();
        assert!(!source.available());
        assert!(Presentation::capture(source.clone(),&f,Arc::new(Watch(AtomicBool::new(true))),Instant::now()+Duration::from_secs(2)).is_none());
        assert!(OperationGate::new(source,f.target,1,Instant::now()+Duration::from_secs(3)).is_none());
    }
    #[test]fn native_ime_capture_composing_unknown_and_dirty_before_present_are_rejected(){
        let f=facts();
        for state in [Composition::Composing,Composition::Unknown]{let source=Source::test_ready(f.target.clone());source.set_composition(state);assert!(Presentation::capture(source.clone(),&f,Arc::new(Watch(AtomicBool::new(true))),Instant::now()+Duration::from_secs(2)).is_none());}
        let source=Source::test_ready(f.target.clone());
        let p=Presentation::capture(source.clone(),&f,Arc::new(Watch(AtomicBool::new(true))),Instant::now()+Duration::from_secs(2)).unwrap();
        source.dirty();assert!(matches!(p.prepare(),Prepare::Rejected));assert!(matches!(p.prepare(),Prepare::Rejected));assert!(!p.source().available());
    }
    #[test]fn native_ime_read_reentrancy_revokes_before_publishing_a_present_permit(){
        let f=facts();let source=Source::test_ready(f.target.clone());
        let p=Presentation::capture(source.clone(),&f,Arc::new(Watch(AtomicBool::new(true))),Instant::now()+Duration::from_secs(2)).unwrap();
        let dirty=source.clone();source.on_read(move|stage|{assert_eq!(stage,Stage::Present);dirty.dirty();});
        assert!(matches!(p.prepare(),Prepare::Rejected));
    }
    #[test]fn native_ime_new_proof_uses_target_facts_without_borrowing_range_idle(){
        let f=facts();let source=Source::test_ready(f.target.clone());
        let mut gate=OperationGate::new(source.clone(),f.target.clone(),1,Instant::now()+Duration::from_secs(3)).unwrap();
        assert_eq!(gate.qualify(Stage::PreWrite,f.clone()).unwrap().ime,Ime::Idle);
        let permit=gate.permit().unwrap();assert!(permit.write_valid());assert!(!permit.consume_send());
        let mut legacy=f;legacy.ime=Ime::Composing;assert!(gate.qualify(Stage::Final,legacy).is_some());
        assert!(!permit.write_valid());assert!(gate.consume_send());assert!(permit.consume_send());assert!(!permit.consume_send());
    }
    #[test]fn native_ime_postwrite_dirty_never_rearms_the_same_operation(){
        let f=facts();let source=Source::test_ready(f.target.clone());let mut gate=OperationGate::new(source.clone(),f.target.clone(),1,Instant::now()+Duration::from_secs(3)).unwrap();
        gate.qualify(Stage::PreWrite,f.clone()).unwrap();let permit=gate.permit().unwrap();source.dirty();
        assert!(!permit.write_valid());assert!(gate.qualify(Stage::Final,f).is_none());assert!(!permit.consume_send());assert!(!gate.consume_send());
    }
    #[test]fn native_ime_composition_end_does_not_revive_old_presentation(){
        let f=facts();let source=Source::test_ready(f.target.clone());let deadline=Instant::now()+Duration::from_secs(2);
        let old=Presentation::capture(source.clone(),&f,Arc::new(Watch(AtomicBool::new(true))),deadline).unwrap();
        source.set_composition(Composition::Composing);source.set_composition(Composition::NoComposition);
        assert!(matches!(old.prepare(),Prepare::Rejected));assert!(!old.source().available());
        let fresh=Presentation::capture(source.fresh_test(),&f,Arc::new(Watch(AtomicBool::new(true))),deadline).unwrap();
        let Prepare::Permit(permit)=fresh.prepare() else{panic!("fresh presentation must obtain its own proof");};
        assert!(permit.consume());assert!(fresh.source().available());assert!(!permit.consume());
        assert!(matches!(old.prepare(),Prepare::Rejected));assert!(!old.source().available());
    }
    #[test]fn native_ime_composition_end_does_not_revive_old_send_permit(){
        let f=facts();let source=Source::test_ready(f.target.clone());let deadline=Instant::now()+Duration::from_secs(3);
        let mut old=OperationGate::new(source.clone(),f.target.clone(),1,deadline).unwrap();
        old.qualify(Stage::PreWrite,f.clone()).unwrap();let old_permit=old.permit().unwrap();
        source.set_composition(Composition::Composing);assert!(!old_permit.write_valid());
        source.set_composition(Composition::NoComposition);assert!(!old_permit.write_valid());
        assert!(old.qualify(Stage::Final,f.clone()).is_none());assert!(!old_permit.consume_send());assert!(!old.consume_send());
        let mut fresh=OperationGate::new(source,f.target.clone(),2,deadline).unwrap();
        fresh.qualify(Stage::PreWrite,f.clone()).unwrap();let permit=fresh.permit().unwrap();
        assert!(permit.write_valid());assert!(!permit.consume_send());
        fresh.qualify(Stage::Final,f).unwrap();assert!(!permit.write_valid());
        assert!(fresh.consume_send());assert!(!fresh.consume_send());
        assert!(permit.consume_send());assert!(!permit.consume_send());
        assert!(!old_permit.write_valid());assert!(!old_permit.consume_send());assert!(!old.consume_send());
    }
    fn presented()->(Source,Arc<Presentation>){
        let f=facts();let source=Source::test_ready(f.target.clone());
        let p=Presentation::capture(source.clone(),&f,Arc::new(Watch(AtomicBool::new(true))),Instant::now()+Duration::from_secs(2)).unwrap();
        let Prepare::Permit(permit)=p.prepare()else{panic!("present permission")};assert!(permit.consume());(source,p)
    }
    #[test]fn native_ime_session_waiting_is_independent_of_the_presentation_deadline(){
        let f=facts();let source=Source::test_ready(f.target.clone());let deadline=Instant::now()+Duration::from_secs(2);
        let p=Presentation::capture(source,&f,Arc::new(Watch(AtomicBool::new(true))),deadline).unwrap();
        assert!(!p.binding_valid_at(deadline));
        let Prepare::Permit(permit)=p.prepare()else{panic!("present permission")};assert!(permit.consume());
        assert!(p.binding_valid_at(deadline+Duration::from_secs(60)));
        p.cancel();assert!(!p.binding_valid_at(deadline));
    }
    #[test]fn native_ime_return_admission_is_single_use_and_has_a_distinct_binding(){
        let (old,p)=presented();let f=facts();let route=p.source();let deadline=Instant::now()+Duration::from_secs(3);
        assert!(route.admit(&f.target,0,deadline).is_none());assert!(route.admit(&f.target,1,Instant::now()).is_none());
        let mut wrong=f.target.clone();wrong.control.push(9);assert!(route.admit(&wrong,1,deadline).is_none());
        let admission=route.admit(&f.target,9,deadline).unwrap();assert!(route.admit(&f.target,10,deadline).is_none());
        let mut gate=admission.returned(&f).unwrap();assert!(admission.returned(&f).is_none());
        let SourceKind::Synthetic(root,_)=&old.kind else{panic!("synthetic")};
        assert_eq!(gate.scope,Scope::new(root.id,2,9).unwrap());
        assert!(!old.available());assert!(gate.qualify(Stage::PreWrite,f.clone()).is_some());
        let token=gate.permit().unwrap();assert!(token.write_valid());
        p.cancel();assert!(!token.write_valid());assert!(gate.qualify(Stage::Final,f).is_none());
    }
    #[test]fn native_ime_bad_return_and_cancelled_owner_cannot_be_retried(){
        for invalid in 0..3{
            let (_,p)=presented();let f=facts();let admission=p.source().admit(&f.target,9,Instant::now()+Duration::from_secs(3)).unwrap();
            let mut bad=f.clone();if invalid==0{bad.target.control.push(9);}else if invalid==1{bad.watch_valid=false;}else{p.cancel();}
            assert!(admission.returned(&bad).is_none());assert!(admission.returned(&f).is_none());assert!(!p.source().available());
        }
    }
    #[test]fn native_ime_old_session_cancellation_does_not_close_a_new_owner(){
        let (_,old)=presented();let (_,new)=presented();let f=facts();old.cancel();
        assert!(old.source().admit(&f.target,1,Instant::now()+Duration::from_secs(3)).is_none());
        let admission=new.source().admit(&f.target,2,Instant::now()+Duration::from_secs(3)).unwrap();
        assert!(admission.returned(&f).unwrap().qualify(Stage::PreWrite,f).is_some());
    }
}
