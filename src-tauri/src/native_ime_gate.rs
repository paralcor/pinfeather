//! Native IME qualification shared by production consumers and synthetic tests.
use crate::auto_paste::{Ime, Observation, Target, TargetValidity};
use crate::native_ime_contract::{Check, Composition, Invocation, InvocationPhase, PasteLease, Receive, Reply, Scope, Stage, Ticket};
use std::sync::{Arc, Mutex, OnceLock, atomic::{AtomicBool, AtomicU8, Ordering}};
use std::time::Instant;

#[derive(Clone)]
pub struct Source { kind: SourceKind }
#[derive(Clone)]
enum SourceKind {
    Unavailable,
    #[allow(dead_code)] // Construction awaits real target-capability authorization.
    Native(Arc<crate::native_ime_service::Lease>),
    #[cfg(test)]
    Synthetic(Arc<Synthetic>),
}
impl Source {
    pub fn unavailable()->Self{Self{kind:SourceKind::Unavailable}}
    pub(crate) fn available(&self)->bool{
        match &self.kind{SourceKind::Unavailable=>false,SourceKind::Native(s)=>s.available(),#[cfg(test)]SourceKind::Synthetic(_)=>true}
    }
    fn scope(&self,_target:&Target,_subject:u128)->Option<Scope>{
        match &self.kind{SourceKind::Unavailable=>None,SourceKind::Native(s)=>s.scope(_target,_subject),
            #[cfg(test)]SourceKind::Synthetic(s)=>(* _target==s.target).then(||Scope::new(s.id,1,_subject)).flatten()}
    }
    fn version(&self)->u64{
        match &self.kind{SourceKind::Unavailable=>0,SourceKind::Native(s)=>s.version(),#[cfg(test)]SourceKind::Synthetic(s)=>s.version.load(Ordering::Acquire)}
    }
    fn read(&self,_ticket:Ticket,_deadline:Instant)->Option<Reply>{
        match &self.kind{SourceKind::Unavailable=>None,SourceKind::Native(s)=>s.read(_ticket,_deadline),
            #[cfg(test)]SourceKind::Synthetic(s)=>{
                let reply=Reply{ticket:_ticket,version:s.version.load(Ordering::Acquire),composition:match s.composition.load(Ordering::Acquire){1=>Composition::NoComposition,2=>Composition::Composing,_=>Composition::Unknown}};
                let hook={s.on_read.lock().unwrap_or_else(|e|e.into_inner()).take()};
                if let Some(hook)=hook{hook(_ticket.stage);}Some(reply)
            }
        }
    }
    #[cfg(test)]
    pub(crate) fn native_test(lease:Arc<crate::native_ime_service::Lease>)->Self{Self{kind:SourceKind::Native(lease)}}
    #[cfg(test)]
    pub(crate) fn test_ready(target:Target)->Self{
        Self{kind:SourceKind::Synthetic(Arc::new(Synthetic{target,id:uuid::Uuid::new_v4().as_u128(),version:std::sync::atomic::AtomicU64::new(7),composition:AtomicU8::new(1),on_read:Mutex::new(None)}))}
    }
    #[cfg(test)]
    pub(crate) fn set_composition(&self,value:Composition){
        if let SourceKind::Synthetic(s)=&self.kind{
            let value=match value{Composition::NoComposition=>1,Composition::Composing=>2,Composition::Unknown=>0};
            if s.composition.swap(value,Ordering::AcqRel)!=value{self.dirty();}
        }
    }
    #[cfg(test)]
    pub(crate) fn dirty(&self){if let SourceKind::Synthetic(s)=&self.kind{let _=s.version.fetch_update(Ordering::AcqRel,Ordering::Acquire,|v|Some(crate::native_ime_contract::next_source_version(v)));}}
    #[cfg(test)]
    pub(crate) fn on_read(&self,hook:impl Fn(Stage)+Send+Sync+'static){if let SourceKind::Synthetic(s)=&self.kind{*s.on_read.lock().unwrap()=Some(Arc::new(hook));}}
}
#[cfg(test)]
struct Synthetic {target:Target,id:u128,version:std::sync::atomic::AtomicU64,composition:AtomicU8,on_read:Mutex<Option<Arc<dyn Fn(Stage)+Send+Sync>>>}

pub(crate) struct Presentation {
    source:Source,target:Target,scope:Scope,watch:Arc<dyn TargetValidity>,deadline:Instant,
    invocation:Mutex<Invocation>,cancelled:AtomicBool,panel:OnceLock<String>,
}
pub(crate) enum Prepare {Permit(PresentPermit),Pending,Rejected}
pub(crate) struct PresentPermit {owner:Arc<Presentation>,ticket:Ticket}
impl Presentation {
    pub(crate) fn capture(source:Source,facts:&Observation,watch:Arc<dyn TargetValidity>,deadline:Instant)->Option<Arc<Self>>{
        if !facts.target_eligible(){return None;}
        let scope=source.scope(&facts.target,uuid::Uuid::new_v4().as_u128())?;
        let mut invocation=Invocation::new(scope,deadline);let ticket=invocation.pending()?;
        let reply=source.read(ticket,deadline)?;
        let check=Check{now:Instant::now(),version:source.version(),target_valid:watch.valid()};
        if invocation.receive(reply,check)!=Receive::Accepted{return None;}
        Some(Arc::new(Self{source,target:facts.target.clone(),scope,watch,deadline,invocation:Mutex::new(invocation),cancelled:AtomicBool::new(false),panel:OnceLock::new()}))
    }
    fn check(&self)->Check{Check{now:Instant::now(),version:self.source.version(),target_valid:!self.cancelled.load(Ordering::Acquire)&&self.watch.valid()}}
    pub(crate) fn prepare(self:&Arc<Self>)->Prepare{
        if !self.effects_valid(){self.cancel();return Prepare::Rejected;}
        let check=self.check();
        let ticket={let mut i=self.invocation.lock().unwrap_or_else(|e|e.into_inner());
            match i.phase(){
                InvocationPhase::CheckingPresent|InvocationPhase::Presenting|InvocationPhase::Ready=>return Prepare::Pending,
                InvocationPhase::AwaitingReady=>match i.ready(self.scope,check){Some(t)=>t,None=>return Prepare::Rejected},
                _=>return Prepare::Rejected,
            }};
        let Some(reply)=self.source.read(ticket,self.deadline) else{self.cancel();return Prepare::Rejected;};
        if !self.effects_valid(){return Prepare::Rejected;}
        let check=self.check();
        if self.invocation.lock().unwrap_or_else(|e|e.into_inner()).receive(reply,check)!=Receive::Accepted{return Prepare::Rejected;}
        Prepare::Permit(PresentPermit{owner:self.clone(),ticket})
    }
    pub(crate) fn cancel(&self){self.cancelled.store(true,Ordering::Release);}
    pub(crate) fn bind_panel(&self,session:&str)->bool{self.panel.set(session.to_owned()).is_ok()}
    pub(crate) fn effects_valid(&self)->bool{!self.cancelled.load(Ordering::Acquire)&&Instant::now()<self.deadline&&self.watch.valid()}
    pub(crate) fn deadline(&self)->Instant{self.deadline}
    pub(crate) fn source(&self)->Source{
        if self.cancelled.load(Ordering::Acquire)||self.invocation.lock().unwrap_or_else(|e|e.into_inner()).phase()!=InvocationPhase::Ready{Source::unavailable()}else{self.source.clone()}
    }
    pub(crate) fn target(&self)->&Target{&self.target}
}
impl PresentPermit {
    pub(crate) fn belongs_to(&self,owner:&Arc<Presentation>)->bool{Arc::ptr_eq(&self.owner,owner)}
    pub(crate) fn consume(&self)->bool{
        if !self.owner.effects_valid(){self.owner.cancel();return false;}
        let check=self.owner.check();self.owner.invocation.lock().unwrap_or_else(|e|e.into_inner()).consume_present(self.ticket,check)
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
    #[test]fn native_ime_unavailable_cannot_qualify_legacy_idle(){
        let mut f=facts();f.ime=Ime::Idle;let source=Source::unavailable();
        assert!(!source.available());
        assert!(Presentation::capture(source.clone(),&f,Arc::new(Watch(AtomicBool::new(true))),Instant::now()+Duration::from_secs(2)).is_none());
        assert!(OperationGate::new(source,f.target,1,Instant::now()+Duration::from_secs(3)).is_none());
    }
    #[test]fn native_ime_capture_composing_unknown_and_dirty_before_present_are_rejected(){
        let f=facts();let source=Source::test_ready(f.target.clone());
        for state in [Composition::Composing,Composition::Unknown]{source.set_composition(state);assert!(Presentation::capture(source.clone(),&f,Arc::new(Watch(AtomicBool::new(true))),Instant::now()+Duration::from_secs(2)).is_none());}
        source.set_composition(Composition::NoComposition);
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
        let fresh=Presentation::capture(source,&f,Arc::new(Watch(AtomicBool::new(true))),deadline).unwrap();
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
}
