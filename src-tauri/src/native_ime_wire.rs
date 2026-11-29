//! Private schema 1: explicit bytes, bounded metadata and no text or process pointers.
pub(crate) const HEADER:usize=128;
pub(crate) const MAX_FRAME:usize=4096;
pub(crate) const MAGIC:u32=0x314d4950;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
#[repr(u16)]
pub(crate) enum Kind {Hello=1,HelloAck,Bind,Bound,Snapshot,Result,Invalidate,StopLease,LeaseStopped,StopService,ServiceRetired}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) enum Error {Truncated,Bounds,Format,Scope,State}
#[derive(Clone)]
pub(crate) struct Frame {
    pub kind:Kind,pub helper:[u8;16],pub build:[u8;16],pub binding:u64,pub publication:u64,
    pub request:u64,pub subject:[u8;16],pub version:u64,pub context:u64,
    pub stage:u32,pub state:u32,pub reason:u32,pub remaining_ms:u32,pub payload:Vec<u8>,
}
impl Frame {
    fn check(&self)->Result<(),Error>{
        use Kind::*;
        if self.payload.len()>MAX_FRAME-HEADER{return Err(Error::Bounds);}
        if self.helper==[0;16]||self.build==[0;16]{return Err(Error::Scope);}
        if self.stage>4||self.state>2||self.reason>15||self.remaining_ms>3000{return Err(Error::State);}
        let request=matches!(self.kind,Snapshot|Result);
        if request!=(self.request!=0)||request!=(self.subject!=[0;16])||request!=(self.stage!=0){return Err(Error::Scope);}
        let sequenced=matches!(self.kind,Result|Invalidate);
        if sequenced!=(self.publication!=0){return Err(Error::Scope);}
        let service=matches!(self.kind,Hello|HelloAck|StopService|ServiceRetired);
        if service!=(self.binding==0){return Err(Error::Scope);}
        let size=match self.kind{Hello|HelloAck=>104,LeaseStopped|ServiceRetired=>8,_=>0};
        if self.payload.len()!=size{return Err(Error::Format);}
        if matches!(self.kind,Hello|HelloAck|Bind)&&self.reason!=0{return Err(Error::State);}
        if size==8&&(self.payload[4..]!=[0;4]||read32(&self.payload,0)&!7!=0){return Err(Error::Format);}
        match self.kind{
            Result=>match self.state{
                2 if self.reason==0&&self.version!=0&&self.context!=0&&self.remaining_ms!=0=>{},
                1 if self.reason==1&&self.version!=0&&self.context!=0=>{},
                0 if self.reason>=2=>{},_=>return Err(Error::State),
            },
            Invalidate if self.state==0&&self.reason!=0=>{},
            Bound if self.state==0&&self.reason==0&&self.version!=0&&self.context!=0=>{},
            Snapshot if self.state==0&&self.reason==0&&self.version==0&&self.context==0&&self.remaining_ms!=0=>{},
            Hello|HelloAck|Bind|StopLease|StopService|LeaseStopped|ServiceRetired
                if self.state==0&&self.version==0&&self.context==0&&self.remaining_ms==0=>{},
            _=>return Err(Error::State),
        }
        Ok(())
    }
    pub(crate) fn encode(&self)->Result<Vec<u8>,Error>{
        self.check()?;let mut bytes=vec![0;HEADER+self.payload.len()];
        bytes[0..4].copy_from_slice(&MAGIC.to_le_bytes());bytes[4..6].copy_from_slice(&1u16.to_le_bytes());bytes[6..8].copy_from_slice(&(self.kind as u16).to_le_bytes());
        let length=bytes.len() as u32;bytes[8..12].copy_from_slice(&length.to_le_bytes());
        bytes[16..32].copy_from_slice(&self.helper);bytes[56..72].copy_from_slice(&self.subject);bytes[112..128].copy_from_slice(&self.build);
        for (o,v) in [(32,self.binding),(40,self.publication),(48,self.request),(72,self.version),(80,self.context)]{bytes[o..o+8].copy_from_slice(&v.to_le_bytes());}
        for (o,v) in [(88,self.stage),(92,self.state),(96,self.reason),(100,self.payload.len() as u32),(104,self.remaining_ms)]{bytes[o..o+4].copy_from_slice(&v.to_le_bytes());}
        bytes[HEADER..].copy_from_slice(&self.payload);Ok(bytes)
    }
    pub(crate) fn decode(bytes:&[u8])->Result<Self,Error>{
        if bytes.len()<HEADER{return Err(Error::Truncated);}
        if bytes.len()>MAX_FRAME||read32(bytes,8) as usize!=bytes.len(){return Err(Error::Bounds);}
        if read32(bytes,0)!=MAGIC||u16::from_le_bytes(bytes[4..6].try_into().unwrap())!=1||read32(bytes,12)!=0||read32(bytes,108)!=0||read32(bytes,100) as usize!=bytes.len()-HEADER{return Err(Error::Format);}
        let kind=match u16::from_le_bytes(bytes[6..8].try_into().unwrap()){
            1=>Kind::Hello,2=>Kind::HelloAck,3=>Kind::Bind,4=>Kind::Bound,5=>Kind::Snapshot,6=>Kind::Result,7=>Kind::Invalidate,
            8=>Kind::StopLease,9=>Kind::LeaseStopped,10=>Kind::StopService,11=>Kind::ServiceRetired,_=>return Err(Error::Format),
        };
        let frame=Self{kind,helper:bytes[16..32].try_into().unwrap(),build:bytes[112..128].try_into().unwrap(),binding:read64(bytes,32),publication:read64(bytes,40),request:read64(bytes,48),subject:bytes[56..72].try_into().unwrap(),version:read64(bytes,72),context:read64(bytes,80),stage:read32(bytes,88),state:read32(bytes,92),reason:read32(bytes,96),remaining_ms:read32(bytes,104),payload:bytes[HEADER..].to_vec()};
        frame.check()?;Ok(frame)
    }
}
fn read32(bytes:&[u8],offset:usize)->u32{u32::from_le_bytes(bytes[offset..offset+4].try_into().unwrap())}
fn read64(bytes:&[u8],offset:usize)->u64{u64::from_le_bytes(bytes[offset..offset+8].try_into().unwrap())}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub(crate) const GOLDEN:[u8;128]=[
        0x50,0x49,0x4d,0x31,1,0,6,0,128,0,0,0,0,0,0,0,
        17,17,17,17,17,17,17,17,17,17,17,17,17,17,17,17,
        2,0,0,0,0,0,0,0,3,0,0,0,0,0,0,0,
        4,0,0,0,0,0,0,0,34,34,34,34,34,34,34,34,
        34,34,34,34,34,34,34,34,5,0,0,0,0,0,0,0,
        6,0,0,0,0,0,0,0,3,0,0,0,2,0,0,0,
        0,0,0,0,0,0,0,0,232,3,0,0,0,0,0,0,
        160,160,160,160,160,160,160,160,160,160,160,160,160,160,160,160,
    ];
    pub(crate) fn result()->Frame{Frame{kind:Kind::Result,helper:[17;16],build:[160;16],binding:2,publication:3,request:4,subject:[34;16],version:5,context:6,stage:3,state:2,reason:0,remaining_ms:1000,payload:vec![]}}
    #[test]fn native_ime_wire_manual_golden_offsets_and_roundtrip(){
        let f=Frame::decode(&GOLDEN).unwrap();assert_eq!(f.kind,Kind::Result);assert_eq!((f.binding,f.publication,f.request,f.version,f.context),(2,3,4,5,6));
        assert_eq!((f.stage,f.state,f.reason,f.remaining_ms),(3,2,0,1000));assert_eq!(f.subject,[34;16]);assert_eq!(f.build,[160;16]);
        assert_eq!(result().encode().unwrap(),GOLDEN);
    }
    #[test]fn native_ime_wire_rejects_truncation_lengths_flags_schema_and_enums(){
        for n in 0..128{assert!(Frame::decode(&GOLDEN[..n]).is_err());}
        for (offset,value) in [(0,0),(4,2),(6,0),(6,12),(8,127),(9,17),(12,1),(100,1),(108,1),(88,0),(92,3),(96,16)]{
            let mut bytes=GOLDEN;bytes[offset]=value;assert!(Frame::decode(&bytes).is_err(),"offset {offset}");
        }
        let mut longer=GOLDEN.to_vec();longer.push(0);assert!(Frame::decode(&longer).is_err());
    }
    #[test]fn native_ime_wire_invalidate_has_binding_scope_without_a_pending_request(){
        let mut f=result();f.kind=Kind::Invalidate;f.request=0;f.subject=[0;16];f.stage=0;f.state=0;f.reason=3;f.remaining_ms=0;
        let bytes=f.encode().unwrap();assert_eq!(Frame::decode(&bytes).unwrap().request,0);
        f.request=1;assert!(f.encode().is_err());f.request=0;f.stage=1;assert!(f.encode().is_err());
    }
    #[test]fn native_ime_wire_kind_payload_and_qualification_are_strict(){
        let mut f=result();f.version=0;assert!(f.encode().is_err());f.version=5;f.helper=[0;16];assert!(f.encode().is_err());
        f=result();f.payload=vec![0;MAX_FRAME];assert!(f.encode().is_err());
        f=result();f.kind=Kind::Hello;f.binding=0;f.publication=0;f.request=0;f.subject=[0;16];f.version=0;f.context=0;f.stage=0;f.state=0;f.remaining_ms=0;f.payload=vec![1;104];
        assert!(Frame::decode(&f.encode().unwrap()).is_ok());f.payload.pop();assert!(f.encode().is_err());
    }
}
