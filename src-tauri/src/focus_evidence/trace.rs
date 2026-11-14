use super::{Evidence,Raw};
use serde::{Deserialize,Serialize};

#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Event {sequence:String,source:String,runtime_relation:String,control_type:String}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Trace {
    schema:u8,basis:String,quality:String,callback_count:String,events:Vec<Event>,
    coverage:String,pairing:String,authorizes_paste:bool,
}
fn number(s:&str)->Option<u64>{if s.is_empty()||(s.len()>1&&s.starts_with('0'))||!s.bytes().all(|c|c.is_ascii_digit()){return None;}s.parse().ok()}
impl Trace {
    pub(super) fn valid(&self,e:&Evidence)->bool{
        if self.schema!=1||self.basis!="uia_callback_admission"||self.coverage!="not_proven"||self.pairing!="unpaired"||self.authorizes_paste||self.events.len()>64||!e.valid()||e.quality!=self.quality{return false;}
        let complete=match self.quality.as_str(){"complete_local"=>true,"unknown"=>false,_=>return false};
        let Some(count)=number(&self.callback_count)else{return false;};let mut previous=0;
        let(mut equal,mut different,mut returned,mut product,mut other,mut unknown,mut unavailable,mut target)=(false,false,false,false,false,false,false,false);
        for (i,row) in self.events.iter().enumerate(){
            let Some(seq)=number(&row.sequence)else{return false;};if seq==0||seq<=previous||seq>count||complete&&seq!=i as u64+1{return false;}previous=seq;
            match row.source.as_str(){
                "product"|"other"=>{if row.runtime_relation!="not_read"||row.control_type!="not_read"{return false;}if row.source=="product"{product=true;}else{other=true;}},
                "unknown"=>{if row.runtime_relation!="unavailable"||row.control_type!="unavailable"{return false;}unknown=true;unavailable=true;},
                "target"=>{target=true;if row.runtime_relation=="unavailable"&&row.control_type=="unavailable"{unavailable=true;}else{
                    if !["edit","document","pane","group","window","other"].contains(&row.control_type.as_str()){return false;}
                    match row.runtime_relation.as_str(){"equal"=>{equal=true;if different{returned=true;}},"different"=>different=true,_=>return false}
                }},_=>return false,
            }
        }
        if complete&&(count==0||count!=self.events.len() as u64||!target||unavailable){return false;}
        e.equal==equal&&e.different==different&&e.equal_after_different==returned&&e.product==product&&e.other==other&&e.unknown_pid==unknown&&e.unavailable==unavailable&&
            if complete{e.result=="recorded"&&e.initial_match}else{e.result=="unknown"}
    }
    pub(super) fn from_raw(raw:&Raw)->Result<Self,&'static str>{
        if raw.schema!=1||raw.row_count>64||[raw.facts.initial,raw.facts.equal,raw.facts.different,raw.facts.unavailable,raw.facts.returned,raw.facts.product,raw.facts.other,raw.facts.unknown,raw.facts.quality,raw.facts.unsubscribed].iter().any(|v|*v>1){return Err("invalid_native_trace");}
        let events=raw.rows[..raw.row_count as usize].iter().map(|r|{
            if r.reserved!=0{return Err("invalid_native_trace");}
            Ok(Event{sequence:r.sequence.to_string(),source:match r.source{0=>"unknown",1=>"other",2=>"target",4=>"product",_=>return Err("invalid_native_trace")}.into(),
                runtime_relation:match r.relation{0=>"unavailable",1=>"not_read",2=>"equal",3=>"different",_=>return Err("invalid_native_trace")}.into(),
                control_type:match r.control_type{0=>"unavailable",1=>"not_read",2=>"edit",3=>"document",4=>"pane",5=>"group",6=>"window",7=>"other",_=>return Err("invalid_native_trace")}.into()})
        }).collect::<Result<Vec<_>,_>>()?;
        Ok(Self{schema:1,basis:"uia_callback_admission".into(),quality:if raw.facts.quality==1{"complete_local"}else{"unknown"}.into(),callback_count:raw.callback_count.to_string(),events,coverage:"not_proven".into(),pairing:"unpaired".into(),authorizes_paste:false})
    }
}
