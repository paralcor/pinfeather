use crate::config::SessionCheckArgs;
use serde::Deserialize;
use std::{fs::{File,OpenOptions},io::{Read,Write},path::Path,time::{SystemTime,UNIX_EPOCH}};
use std::os::windows::fs::MetadataExt;

#[derive(Clone,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grant {
    pub schema:u32,pub mode:String,pub owner_session:String,pub round_id:String,
    pub scope_sha256:String,pub candidate_sha256:String,pub profile_dir:String,
    pub authorized:bool,pub prepare_ready:bool,pub authorization_source:String,
    pub issued_at:u64,pub expires_at:u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {schema:u32,owner_session:String,round_id:String,scope_sha256:String,generation:String,prepare_ready:bool,readiness_source:String}
fn hex(s:&str)->bool{s.len()==64&&s.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))}
fn id(s:&str)->bool{!s.is_empty()&&s.len()<=64&&s.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'-')}
fn scope_dir(args:&SessionCheckArgs,expected:&Path)->Result<(),&'static str>{
    if !expected.is_absolute()||args.grant_file.parent()!=Some(expected)||args.profile_dir.parent()!=Some(expected){return Err("scope_directory_mismatch");}Ok(())
}
pub(crate) fn now()->Result<u64,&'static str>{SystemTime::now().duration_since(UNIX_EPOCH).map(|v|v.as_secs()).map_err(|_|"clock_unavailable")}
fn read<T:serde::de::DeserializeOwned>(path:&Path)->Result<T,&'static str>{
    no_reparse(path)?;
    let mut bytes=Vec::new();File::open(path).map_err(|_|"grant_unavailable")?.take(8193).read_to_end(&mut bytes).map_err(|_|"grant_unavailable")?;
    if bytes.len()>8192{return Err("grant_oversized");}serde_json::from_slice(&bytes).map_err(|_|"grant_invalid")
}
pub(crate) fn no_reparse(path:&Path)->Result<(),&'static str>{
    for p in path.ancestors(){match std::fs::symlink_metadata(p){Ok(m) if m.file_attributes()&0x400!=0=>return Err("reparse_path_refused"),Ok(_)=>{},Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},Err(_)=>return Err("path_unavailable")}}
    Ok(())
}
impl Grant {
    pub(crate) fn validate(&self,args:&SessionCheckArgs,owner:&str,scope:&str,candidate:&str,time:u64)->Result<(),&'static str>{
        self.validate_with_max_lifetime(args,owner,scope,candidate,time,270)
    }
    pub(crate) fn validate_with_max_lifetime(&self,args:&SessionCheckArgs,owner:&str,scope:&str,candidate:&str,time:u64,max_lifetime:u64)->Result<(),&'static str>{
        if self.schema!=1||self.mode!="no_send"||!id(owner)||self.owner_session!=owner||!id(&self.round_id)||!hex(scope)||self.scope_sha256!=scope||!hex(candidate)||self.candidate_sha256!=candidate||self.profile_dir!=args.profile_dir.to_string_lossy()||!self.authorized||self.prepare_ready||self.authorization_source.trim().is_empty()||self.authorization_source.len()>512||self.issued_at>time||self.expires_at<=time||self.expires_at.saturating_sub(self.issued_at)>max_lifetime{return Err("fresh_session_check_authorization_required");}Ok(())
    }
    pub(crate) fn load(args:&SessionCheckArgs)->Result<Self,&'static str>{
        let owner=std::env::var("CODEX_THREAD_ID").map_err(|_|"owner_required")?;
        if std::env::var("CODEX_SESSION_ID").ok().as_deref()!=Some(owner.as_str()){return Err("owner_required");}
        let scope=std::env::var("PINFEATHER_SESSION_CHECK_SCOPE_SHA256").map_err(|_|"scope_required")?;
        let root=std::env::var_os("PINFEATHER_SESSION_CHECK_SCOPE_DIR").ok_or("scope_directory_required")?;
        scope_dir(args,Path::new(&root))?;
        let value:Self=read(&args.grant_file)?;
        let exe=std::env::current_exe().map_err(|_|"candidate_unavailable")?;
        let digest=sha256(File::open(exe).map_err(|_|"candidate_unavailable")?)?;
        value.validate(args,&owner,&scope,&digest,now()?)?;
        no_reparse(&args.profile_dir)?;
        if args.profile_dir.exists(){return Err("fresh_profile_required");}
        Ok(value)
    }
    pub(crate) fn ready(&self,args:&SessionCheckArgs,generation:&str)->Result<(),&'static str>{
        if now()?>=self.expires_at{return Err("readiness_expired");}
        let current:Grant=read(&args.grant_file)?;
        if current.schema!=self.schema||current.mode!=self.mode||!current.authorized||current.prepare_ready||current.owner_session!=self.owner_session||current.round_id!=self.round_id||current.scope_sha256!=self.scope_sha256||current.candidate_sha256!=self.candidate_sha256||current.profile_dir!=self.profile_dir||current.issued_at!=self.issued_at||current.expires_at!=self.expires_at||current.authorization_source!=self.authorization_source{return Err("authorization_changed");}
        let r:Ready=read(&args.grant_file.with_file_name("SESSION-CHECK-READY.json"))?;
        if r.schema!=1||r.owner_session!=self.owner_session||r.round_id!=self.round_id||r.scope_sha256!=self.scope_sha256||r.generation!=generation||!r.prepare_ready||r.readiness_source.trim().is_empty()||r.readiness_source.len()>512{return Err("fresh_session_check_readiness_required");}Ok(())
    }
    pub(crate) fn publish(&self,args:&SessionCheckArgs,generation:&str)->Result<(),&'static str>{
        let receipt=serde_json::json!({"schema":1,"owner_session":self.owner_session,"round_id":self.round_id,"scope_sha256":self.scope_sha256,"generation":generation,"authorizes_paste":false});
        create(&args.grant_file.with_file_name("SESSION-CHECK-CONSUMED.json"),&receipt)?;
        std::fs::create_dir(&args.profile_dir).map_err(|_|"profile_creation_failed")
    }
    pub(crate) fn publish_page(&self,args:&SessionCheckArgs,generation:&str)->Result<(),&'static str>{
        create(&args.grant_file.with_file_name("SESSION-CHECK-PAGE.json"),&serde_json::json!({"schema":1,"owner_session":self.owner_session,"round_id":self.round_id,"scope_sha256":self.scope_sha256,"generation":generation,"authorizes_paste":false}))
    }
    pub(crate) fn close(&self,args:&SessionCheckArgs,generation:&str,resources_closed:bool)->Result<(),&'static str>{
        create(&args.grant_file.with_file_name("SESSION-CHECK-CLOSED.json"),&serde_json::json!({"schema":1,"round_id":self.round_id,"generation":generation,"authorized":false,"prepare_ready":false,"resources_closed":resources_closed,"retry_allowed":false,"authorizes_paste":false}))
    }
}
fn create(path:&Path,value:&serde_json::Value)->Result<(),&'static str>{let bytes=serde_json::to_vec(value).map_err(|_|"receipt_encoding_failed")?;OpenOptions::new().write(true).create_new(true).open(path).map_err(|_|"round_already_consumed")?.write_all(&bytes).map_err(|_|"receipt_write_failed")}

// CNG owns hash state; this mode adds no cryptography package or shell helper.
#[link(name="bcrypt")]
unsafe extern "system" {
    fn BCryptOpenAlgorithmProvider(handle:*mut *mut std::ffi::c_void,name:*const u16,implementation:*const u16,flags:u32)->i32;
    fn BCryptCreateHash(algorithm:*mut std::ffi::c_void,hash:*mut *mut std::ffi::c_void,object:*mut u8,object_size:u32,secret:*mut u8,secret_size:u32,flags:u32)->i32;
    fn BCryptHashData(hash:*mut std::ffi::c_void,data:*const u8,size:u32,flags:u32)->i32;
    fn BCryptFinishHash(hash:*mut std::ffi::c_void,out:*mut u8,size:u32,flags:u32)->i32;
    fn BCryptDestroyHash(hash:*mut std::ffi::c_void)->i32;
    fn BCryptCloseAlgorithmProvider(handle:*mut std::ffi::c_void,flags:u32)->i32;
}
pub(crate) fn sha256(mut reader:impl Read)->Result<String,&'static str>{
    let mut algorithm=std::ptr::null_mut();let mut hash=std::ptr::null_mut();let name:Vec<u16>="SHA256\0".encode_utf16().collect();
    if unsafe{BCryptOpenAlgorithmProvider(&mut algorithm,name.as_ptr(),std::ptr::null(),0)}<0{return Err("hash_unavailable");}
    let result=(||{
        if unsafe{BCryptCreateHash(algorithm,&mut hash,std::ptr::null_mut(),0,std::ptr::null_mut(),0,0)}<0{return Err("hash_unavailable");}
        let mut total=0usize;let mut buffer=[0u8;32768];
        loop{let n=reader.read(&mut buffer).map_err(|_|"hash_read_failed")?;if n==0{break;}total+=n;if total>512*1024*1024{return Err("candidate_oversized");}if unsafe{BCryptHashData(hash,buffer.as_ptr(),n as u32,0)}<0{return Err("hash_failed");}}
        let mut digest=[0u8;32];if unsafe{BCryptFinishHash(hash,digest.as_mut_ptr(),32,0)}<0{return Err("hash_failed");}Ok(digest.iter().map(|b|format!("{b:02x}")).collect())
    })();
    let hash_closed=hash.is_null()||unsafe{BCryptDestroyHash(hash)}>=0;let algorithm_closed=unsafe{BCryptCloseAlgorithmProvider(algorithm,0)}>=0;
    if !hash_closed||!algorithm_closed{return Err("hash_cleanup_failed");}result
}

#[cfg(test)] mod tests {
    use super::*;
    #[test]fn session_check_cng_digest_matches_known_vectors(){assert_eq!(sha256(&b""[..]).unwrap(),"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");assert_eq!(sha256(&b"abc"[..]).unwrap(),"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");}
    #[test]fn session_check_grant_is_bound_and_expires(){
        let args=SessionCheckArgs{profile_dir:r"D:\Synthetic\round\profile".into(),grant_file:r"D:\Synthetic\round\SESSION-CHECK-GRANT.json".into()};
        let value=serde_json::json!({"schema":1,"mode":"no_send","owner_session":"owner","round_id":"round-1","scope_sha256":"a".repeat(64),"candidate_sha256":"b".repeat(64),"profile_dir":args.profile_dir,"authorized":true,"prepare_ready":false,"authorization_source":"explicit synthetic grant","issued_at":100,"expires_at":200});
        let g:Grant=serde_json::from_value(value.clone()).unwrap();assert!(g.validate(&args,"owner",&"a".repeat(64),&"b".repeat(64),101).is_ok());
        for (field,bad) in [("authorized",serde_json::json!(false)),("prepare_ready",serde_json::json!(true)),("owner_session",serde_json::json!("old")),("scope_sha256",serde_json::json!("c".repeat(64))),("candidate_sha256",serde_json::json!("c".repeat(64))),("profile_dir",serde_json::json!(r"D:\Other")),("expires_at",serde_json::json!(101))]{let mut v=value.clone();v[field]=bad;let g:Grant=serde_json::from_value(v).unwrap();assert!(g.validate(&args,"owner",&"a".repeat(64),&"b".repeat(64),101).is_err(),"{field}");}
        let mut unknown=value.clone();unknown["extra"]=serde_json::json!(true);assert!(serde_json::from_value::<Grant>(unknown).is_err());
        assert!(g.validate(&args,"owner",&"a".repeat(64),&"b".repeat(64),200).is_err());
    }
    #[test]fn session_check_scope_is_checked_before_any_grant_or_profile_access(){
        let args=SessionCheckArgs{profile_dir:r"D:\Synthetic\round\profile".into(),grant_file:r"D:\Synthetic\round\SESSION-CHECK-GRANT.json".into()};
        assert!(scope_dir(&args,Path::new(r"D:\Synthetic\round")).is_ok());
        for wrong in [r"D:\Synthetic",r"D:\Synthetic\other","relative"]{assert!(scope_dir(&args,Path::new(wrong)).is_err());}
    }
    #[test]fn session_check_file_readiness_requires_current_generation_and_consumption_is_once(){
        let root=std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").expect("isolated test root required")).join(uuid::Uuid::new_v4().simple().to_string());std::fs::create_dir_all(&root).unwrap();
        let args=SessionCheckArgs{profile_dir:root.join("profile"),grant_file:root.join("SESSION-CHECK-GRANT.json")};let now=now().unwrap();
        let value=serde_json::json!({"schema":1,"mode":"no_send","owner_session":"synthetic-owner","round_id":"synthetic-round","scope_sha256":"a".repeat(64),"candidate_sha256":"b".repeat(64),"profile_dir":args.profile_dir,"authorized":true,"prepare_ready":false,"authorization_source":"synthetic offline grant","issued_at":now,"expires_at":now+270});
        std::fs::write(&args.grant_file,serde_json::to_vec(&value).unwrap()).unwrap();let g:Grant=serde_json::from_value(value.clone()).unwrap();
        assert!(g.ready(&args,"current").is_err());
        g.publish(&args,"current").unwrap();assert!(!root.join("SESSION-CHECK-PAGE.json").exists());g.publish_page(&args,"current").unwrap();assert!(g.publish(&args,"current").is_err());
        let ready=serde_json::json!({"schema":1,"owner_session":"synthetic-owner","round_id":"synthetic-round","scope_sha256":"a".repeat(64),"generation":"current","prepare_ready":true,"readiness_source":"synthetic fresh page ready"});
        for (field,bad) in [("generation",serde_json::json!("old")),("prepare_ready",serde_json::json!(false)),("scope_sha256",serde_json::json!("c".repeat(64))),("readiness_source",serde_json::json!(""))]{let mut v=ready.clone();v[field]=bad;std::fs::write(root.join("SESSION-CHECK-READY.json"),serde_json::to_vec(&v).unwrap()).unwrap();assert!(g.ready(&args,"current").is_err(),"{field}");}
        std::fs::write(root.join("SESSION-CHECK-READY.json"),serde_json::to_vec(&ready).unwrap()).unwrap();assert!(g.ready(&args,"current").is_ok());
        let mut revoked=value;revoked["authorized"]=serde_json::json!(false);std::fs::write(&args.grant_file,serde_json::to_vec(&revoked).unwrap()).unwrap();assert!(g.ready(&args,"current").is_err());
        g.close(&args,"current",true).unwrap();assert!(g.close(&args,"current",true).is_err());let closed:serde_json::Value=read(&root.join("SESSION-CHECK-CLOSED.json")).unwrap();assert_eq!(closed["authorized"],false);assert_eq!(closed["authorizes_paste"],false);
    }
}
