//! Internal writes are identified by registration, owner and completed sequence,
//! never by payload equality or an elapsed suppression window.
use std::collections::VecDeque;
use crate::contracts::{ContractError,ContractResult,ErrorCode};

pub const MAX_OPERATIONS:usize=128;
#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Classification {External,Pending,Internal}
struct Operation {counter:u64,sequence:Option<u32>,finished:bool,associated:bool}
// Only finish can advance current: snapshots may predate the latest write.
// Keep that write pinned even after external observations or pre-write failure.
pub struct OriginRegistry {instance:[u8;16],owner:usize,next:u64,operations:VecDeque<Operation>,current:Option<u64>}
impl OriginRegistry {
    pub fn new(instance:[u8;16],owner:usize)->Self{Self{instance,owner,next:0,operations:VecDeque::new(),current:None}}
    pub fn set_owner(&mut self,owner:usize){self.owner=owner;}
    pub(crate) fn owner(&self)->usize{self.owner}
    pub fn begin(&mut self)->ContractResult<(u64,[u8;28])>{
        if self.owner==0{return Err(ContractError::new(ErrorCode::InjectionFailed,"clipboard owner unavailable"));}
        if self.operations.len()>=MAX_OPERATIONS {
            let removable=self.operations.iter().position(|op|op.associated&&Some(op.counter)!=self.current).ok_or_else(||ContractError::new(ErrorCode::Busy,"internal operation registry is full"))?;
            self.operations.remove(removable);
        }
        self.next=self.next.checked_add(1).ok_or_else(||ContractError::new(ErrorCode::Busy,"internal operation identity exhausted"))?;
        self.operations.push_back(Operation{counter:self.next,sequence:None,finished:false,associated:false});
        let mut marker=[0u8;28];marker[..4].copy_from_slice(&1u32.to_le_bytes());marker[4..20].copy_from_slice(&self.instance);marker[20..].copy_from_slice(&self.next.to_le_bytes());
        Ok((self.next,marker))
    }
    pub fn finish(&mut self,counter:u64,sequence:Option<u32>){if let Some(op)=self.operations.iter_mut().find(|o|o.counter==counter){op.finished=true;op.sequence=sequence.filter(|s|*s!=0);op.associated=op.sequence.is_none();if op.sequence.is_some(){self.current=Some(counter);}}}
    /// Only after pausing has invalidated queued and in-flight captures.
    /// Retain the last confirmed write, not the last snapshot classified.
    pub(crate) fn retire_finished_noncurrent(&mut self){
        let current=self.current;
        self.operations.retain(|op|!op.finished||Some(op.counter)==current);
    }
    pub fn classify(&mut self,raw:Option<&[u8]>,owner:Option<usize>,sequence:u32)->Classification{
        if sequence==0{return Classification::External;}
        let Some(raw)=raw else{return Classification::External;};
        if !(28..=256).contains(&raw.len())||raw[..4]!=1u32.to_le_bytes()||raw[4..20]!=self.instance||self.owner==0||owner!=Some(self.owner){return Classification::External;}
        let counter=u64::from_le_bytes(raw[20..28].try_into().unwrap());
        let Some(op)=self.operations.iter_mut().find(|o|o.counter==counter) else{return Classification::External;};
        if !op.finished{return Classification::Pending;}
        if op.sequence!=Some(sequence){return Classification::External;}
        op.associated=true;Classification::Internal
    }
    pub fn len(&self)->usize{self.operations.len()}
}

/// Identity fixed before writing; it carries no completed clipboard sequence.
pub struct PendingWrite {pub operation:u64,pub owner:usize,pub marker:[u8;28]}
pub trait WriteApi {
    fn open(&mut self,owner:usize)->ContractResult<()>;
    fn empty(&mut self)->ContractResult<()>;
    fn allocate(&mut self,bytes:&[u8])->ContractResult<usize>;
    /// On success the system owns the handle. On failure the caller still owns it.
    fn set(&mut self,name:&str,handle:usize)->ContractResult<()>;
    fn free(&mut self,handle:usize);
    fn close(&mut self)->ContractResult<()>;
    fn sequence(&mut self)->u32;
    fn current_owner(&mut self)->usize{0}
    /// Only marker/owner/sequence metadata, inside the currently held clipboard lock.
    fn stamp(&mut self)->ContractResult<crate::auto_paste::Receipt>{Err(ContractError::new(ErrorCode::ClipboardChanged,"clipboard identity unavailable"))}
    fn check_receipt(&mut self,_:&crate::auto_paste::Receipt)->crate::auto_paste::ReceiptCheck{crate::auto_paste::ReceiptCheck::Unknown}
    /// With the confirmation lock held, attest the full stored bytes and origin.
    fn attest_write(&mut self,_:&PendingWrite,_:u32,_:&[u8])->ContractResult<crate::auto_paste::Receipt>{Err(ContractError::new(ErrorCode::InjectionFailed,"clipboard completion unavailable"))}
}

#[derive(Debug)]
pub struct WriteFailure { pub error:ContractError, pub may_have_written:bool }
impl From<ContractError> for WriteFailure {
    fn from(error:ContractError)->Self{Self{error,may_have_written:false}}
}

/// Registration remains pending while OS calls run without the capture-state lock.
pub(crate) struct WriteAttempt {
    pub result: Result<u64, WriteFailure>,
    pub sequence: Option<u32>,
    pub receipt: Option<crate::auto_paste::Receipt>,
}
#[derive(Clone, Copy)]
pub(crate) enum WriteFormat { Text, Png }
pub(crate) enum PreparedFormat {
    Text,
    Png { dib: Vec<u8> },
    Html { fallback: Vec<u8> },
}
pub(crate) fn write_registered_text(api:&mut dyn WriteApi,owner:usize,counter:u64,marker:&[u8;28],text:&[u8],before_empty:impl FnOnce()->ContractResult<()>)->WriteAttempt {
    write_registered_payload(api,owner,counter,marker,PreparedFormat::Text,text,before_empty)
}
pub(crate) fn write_registered_text_checked(api:&mut dyn WriteApi,owner:usize,counter:u64,marker:&[u8;28],text:&[u8],before_empty:impl FnOnce(&mut dyn WriteApi)->ContractResult<()>,verify:bool)->WriteAttempt {
    write_payload(api,owner,counter,marker,(PreparedFormat::Text,text),before_empty,verify)
}
pub(crate) fn write_registered_payload(api:&mut dyn WriteApi,owner:usize,counter:u64,marker:&[u8;28],format:PreparedFormat,data:&[u8],before_empty:impl FnOnce()->ContractResult<()>)->WriteAttempt {
    write_payload(api,owner,counter,marker,(format,data),|_|before_empty(),false)
}
fn write_payload(
    api: &mut dyn WriteApi,
    owner: usize,
    counter: u64,
    marker: &[u8; 28],
    (format, data): (PreparedFormat, &[u8]),
    before_empty: impl FnOnce(&mut dyn WriteApi) -> ContractResult<()>,
    verify: bool,
) -> WriteAttempt {
    let mut marker_set=false;
    let mut may_have_written=false;
    let mut receipt=None;
    let result=(||{
        api.open(owner)?;
        let result=(||{
            before_empty(api)?;
            may_have_written=true;
            api.empty()?;
            let (primary, extra) = match &format {
                PreparedFormat::Text => ("CF_UNICODETEXT", None),
                PreparedFormat::Html { fallback } => ("HTML Format", Some(("CF_UNICODETEXT", fallback.as_slice()))),
                PreparedFormat::Png { dib } => ("PNG", Some(("CF_DIB", dib.as_slice()))),
            };
            let required = [(super::capture::INTERNAL,marker.as_slice()),(super::capture::HISTORY,&[0u8;4]),(super::capture::CLOUD,&[0u8;4]),(primary,data)];
            for (name,bytes) in required.into_iter().chain(extra) {
                let handle=api.allocate(bytes)?;
                if let Err(error)=api.set(name,handle){api.free(handle);return Err(error);}
                if name==super::capture::INTERNAL{marker_set=true;}
            }
            if verify {
                let stamp=api.stamp()?;
                if stamp.owner!=owner||stamp.operation!=counter||stamp.marker!=*marker||stamp.sequence==0{return Err(ContractError::new(ErrorCode::ClipboardChanged,"clipboard identity changed"));}
            }
            Ok(())
        })();
        let closed=api.close();
        result?;closed?;
        if verify{
            // Finish attribution even for a late admitted writer. A receipt proves
            // clipboard state, never restores the coordinator's cancelled authority.
            receipt=Some(confirm_completed_write(api,&PendingWrite{operation:counter,owner,marker:*marker},data)?);
        }
        Ok(counter)
    })();
    // Failed confirmation cannot attribute a replacement clipboard to this writer.
    let sequence=if verify{receipt.as_ref().map(|r|r.sequence)}else if marker_set{Some(api.sequence())}else{None};
    WriteAttempt{result:result.map_err(|error|WriteFailure{error,may_have_written}),sequence,receipt}
}
fn confirm_completed_write(api:&mut dyn WriteApi,pending:&PendingWrite,text:&[u8])->ContractResult<crate::auto_paste::Receipt>{
    let unavailable=||ContractError::new(ErrorCode::InjectionFailed,"clipboard completion unavailable");
    let changed=||ContractError::new(ErrorCode::ClipboardChanged,"clipboard identity changed");
    let sequence=api.sequence();let owner=api.current_owner();
    if sequence==0||owner==0{return Err(unavailable());}
    if owner!=pending.owner{return Err(changed());}
    api.open(pending.owner)?;
    let checked=api.attest_write(pending,sequence,text);let closed=api.close();
    let receipt=checked?;closed?;
    if receipt.operation!=pending.operation||receipt.owner!=pending.owner||receipt.marker!=pending.marker||receipt.sequence!=sequence{return Err(changed());}
    let after_sequence=api.sequence();let after_owner=api.current_owner();
    if after_sequence==0||after_owner==0{return Err(unavailable());}
    if after_sequence!=sequence||after_owner!=pending.owner{return Err(changed());}
    Ok(receipt)
}

pub fn write_text(api:&mut impl WriteApi,registry:&mut OriginRegistry,text:&[u8])->ContractResult<u64>{
    super::capture::validate_payloads(&[crate::store::Payload{format_name:"CF_UNICODETEXT".into(),data:text.to_vec()}]).map_err(|_|ContractError::invalid_input("invalid clipboard text"))?;
    let(counter,marker)=registry.begin()?;
    let attempt=write_registered_text(api,registry.owner,counter,&marker,text,||Ok(()));
    registry.finish(counter,attempt.sequence);
    attempt.result.map_err(|failure|failure.error)
}
