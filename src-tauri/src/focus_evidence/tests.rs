use super::*;
pub(super) fn start()->Start{Start{schema:1,kind:"focus_evidence_start".into(),generation:"a".repeat(32),nonce:"b".repeat(32),job_confirmed:true,global_cache:true,pid:7,product_pid:8,parent_created:9,permission_sha256:"a".repeat(64),grant_file:Default::default(),profile_dir:Default::default(),runtime:vec![9],budget_ms:1000}}
#[test]fn focus_protocol_rejects_unknown_duplicate_boolean_numbers_and_trailing(){
    let s=start();let good=encode(&s,1536).unwrap();assert!(decode::<Start>(&good,1536).unwrap().valid());
    for b in [b"{}\n".as_slice(),b"{\"schema\":1,\"schema\":1}\n",b"{}\n{}\n"]{assert!(decode::<Start>(b,1536).is_err());}
    let v=serde_json::to_value(&s).unwrap();for (k,bad) in [("schema",serde_json::json!(true)),("extra",serde_json::json!(1)),("global_cache",serde_json::json!(false)),("job_confirmed",serde_json::json!(false)),("nonce",serde_json::json!("old")),("runtime",serde_json::json!([])),("pid",serde_json::json!(0)),("budget_ms",serde_json::json!(1001))]{let mut b=v.clone();b[k]=bad;let mut b=serde_json::to_vec(&b).unwrap();b.push(b'\n');assert!(!decode::<Start>(&b,1536).is_ok_and(|v|v.valid()),"{k}");}
}
#[test]fn focus_evidence_cannot_claim_empty_or_authorizing_success(){let mut e=Evidence::default();e.result="recorded".into();e.initial_match=true;e.quality="complete_local".into();assert!(!e.valid());e.equal=true;assert!(e.valid());e.authorizes_paste=true;assert!(!e.valid());}
#[cfg(feature="test-fixtures")]
unsafe extern "C" {fn pf_focus_fake(which:u32)->u32;}
#[cfg(feature="test-fixtures")]
#[test]fn focus_cached_reader_production_vartypes_filter_and_queue(){unsafe{
    assert_eq!(pf_focus_fake(0),23);assert_eq!(pf_focus_fake(1),11); // other PID: exactly one read
    assert_eq!(pf_focus_fake(2),1); // BOOL PID rejected
    assert_eq!(pf_focus_fake(3),32);assert_eq!(pf_focus_fake(4),32);assert_eq!(pf_focus_fake(5),33);
    assert_eq!(pf_focus_fake(6),0);assert_eq!(pf_focus_fake(7),0);assert_eq!(pf_focus_fake(8),0);assert_eq!(pf_focus_fake(9),0);assert_eq!(pf_focus_fake(10),1);
    assert_eq!(pf_focus_fake(11),1);assert_eq!(pf_focus_fake(12),0);assert_eq!(pf_focus_fake(13),0);assert_eq!(pf_focus_fake(14),0);assert_eq!(pf_focus_fake(15),0);
}}
fn fixture(mode:&str)->std::process::Command{
    let mut c=std::process::Command::new(std::env::var_os("PINFEATHER_TEST_NODE").expect("explicit synthetic Node fixture required"));
    c.arg("-e").arg(include_str!("fixture.js")).arg(mode);c
}
#[test]fn focus_retained_owner_can_only_reap_never_replace_or_revive(){
    assert_eq!(cleanup_result(true,true).terminal,"closed_confirmed");
    assert_eq!(cleanup_result(false,true).terminal,"aborted_reaped");
    let retained=cleanup_result(false,false);assert_eq!(retained.terminal,"retained_blocked");assert!(!retained.owned_resources_closed);assert_eq!(retained.subscription_cleanup,"unconfirmed");
    let mut command=fixture("hang");let mut p=process::Process::spawn(&mut command);assert!(p.assigned());
    let first=p.abort_reap(Instant::now());
    if !first{assert!(p.abort_reap(Instant::now()+Duration::from_secs(1)));}
}
#[test]fn focus_parent_mode_is_separate_strict_and_cannot_mix_legacy(){
    use crate::config::{parse_args,LaunchMode};
    let base=vec![PARENT_FLAG.into(),"--profile-dir".into(),r"D:\Synthetic\focus\profile".into(),"--grant-file".into(),r"D:\Synthetic\focus\FOCUS-EVIDENCE-GRANT.json".into()];
    assert!(matches!(parse_args(base.clone()),Ok(LaunchMode::FocusEvidence(_))));
    for extra in [CHILD_FLAG,"--auto-paste-session-check-v1","--enable-auto-paste-p1","--data-dir",PARENT_FLAG]{let mut b=base.clone();b.push(extra.into());assert!(parse_args(b).is_err());}
    let mut b=base;b[4]=r"D:\Synthetic\focus\SESSION-CHECK-GRANT.json".into();assert!(parse_args(b).is_err());
    assert!(matches!(parse_args([CHILD_FLAG.into()]),Ok(LaunchMode::FocusEvidenceChild)));
}
fn target()->crate::auto_paste::Target{crate::auto_paste::Target{window:1,focus:2,pid:7,tid:8,created:9,control:vec![9]}}
#[test]fn focus_registration_admission_and_duplicate_stop_use_production_guards(){
    let s=start();let b=encode(&s,1536).unwrap();assert!(admit_start(&b,false).is_err());assert!(admit_start_with(&b,true,|_|Ok(())).is_ok());
    let mut no_auth=s.clone();no_auth.global_cache=false;assert!(admit_start(&encode(&no_auth,1536).unwrap(),true).is_err());
    let stop=Stop{schema:1,kind:"focus_evidence_stop".into(),generation:s.generation.clone(),nonce:s.nonce.clone()};let b=encode(&stop,256).unwrap();assert!(admit_stop(&mut &b[..],&s).is_ok());let mut duplicate=b.clone();duplicate.extend(&b);assert!(admit_stop(&mut &duplicate[..],&s).is_err());assert!(admit_stop(&mut &b""[..],&s).is_err());
}
#[test]fn focus_real_job_pipes_normal_and_faulted_child_cleanup(){
    for mode in ["normal","zero","old_nonce","duplicate_ready","early_final","duplicate_final","trailing","no_close","hang","overflow","stderr","eof"]{
        let mut command=fixture(mode);let r=Owner::prepare_command(&mut command,&target(),&"a".repeat(32),Instant::now()+Duration::from_millis(800));
        let mut o=match r{Ok(o)=>o,Err(o)=>o};o.close(Instant::now()+Duration::from_millis(800));
        assert!(o.cleanup.owned_resources_closed,"{mode}: {:?}",o.cleanup);assert_ne!(o.cleanup.terminal,"retained_blocked","{mode}");
        if mode=="normal"{assert_eq!(o.cleanup.terminal,"closed_confirmed");assert_eq!(o.evidence.result,"recorded");}else if mode=="zero"{assert_eq!(o.cleanup.terminal,"closed_confirmed");assert_eq!(o.evidence.result,"unknown");}else{assert_ne!(o.evidence.result,"recorded","{mode}");}
        let before=o.cleanup.clone();o.close(Instant::now()+Duration::from_millis(10));assert_eq!(o.cleanup,before);
    }
}

#[cfg(feature="test-fixtures")]
#[test]fn focus_seal_accounts_for_admitted_blocked_callback(){unsafe{assert_eq!(pf_focus_fake(16),1);assert_eq!(pf_focus_fake(17),1);}}
#[test]fn focus_fabricated_start_in_unrelated_job_is_not_authorization(){assert!(admit_start(&encode(&start(),1536).unwrap(),true).is_err());}

pub(crate) fn synthetic_target()->crate::auto_paste::Target{target()}
pub(crate) fn synthetic_owner()->Owner{match Owner::prepare_command(&mut fixture("normal"),&target(),&"a".repeat(32),Instant::now()+Duration::from_secs(1)){Ok(o)=>o,Err(_)=>panic!("synthetic preparation")}}
