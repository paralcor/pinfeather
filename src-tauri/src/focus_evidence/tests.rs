use super::*;
pub(super) fn start()->Start{Start{schema:2,kind:"focus_evidence_start".into(),generation:"a".repeat(32),nonce:"b".repeat(32),job_confirmed:true,global_cache:true,pid:7,product_pid:8,parent_created:9,permission_sha256:"a".repeat(64),grant_file:Default::default(),profile_dir:Default::default(),runtime:vec![9],budget_ms:1000}}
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
    assert!(parse_args(["--focus-evidence-child-v1".into()]).is_err());
}
fn target()->crate::auto_paste::Target{crate::auto_paste::Target{window:1,focus:2,pid:7,tid:8,created:9,control:vec![9]}}
#[test]fn focus_registration_admission_and_duplicate_stop_use_production_guards(){
    let s=start();let b=encode(&s,1536).unwrap();assert!(admit_start(&b,false).is_err());assert!(admit_start_with(&b,true,|_|Ok(())).is_ok());
    let mut old=s.clone();old.schema=1;assert!(admit_start_with(&encode(&old,1536).unwrap(),true,|_|Ok(())).is_err());
    let mut no_auth=s.clone();no_auth.global_cache=false;assert!(admit_start(&encode(&no_auth,1536).unwrap(),true).is_err());
    let mut stop=Stop{schema:2,kind:"focus_evidence_stop".into(),generation:s.generation.clone(),nonce:s.nonce.clone(),return_timing:None};let b=encode(&stop,256).unwrap();assert!(admit_stop(&mut &b[..],&s).is_ok());let mut duplicate=b.clone();duplicate.extend(&b);assert!(admit_stop(&mut &duplicate[..],&s).is_err());assert!(admit_stop(&mut &b""[..],&s).is_err());stop.schema=1;assert!(admit_stop(&mut &encode(&stop,256).unwrap()[..],&s).is_err());
}
#[test]fn focus_real_job_pipes_normal_and_faulted_child_cleanup(){
    for mode in ["normal","zero","fragmented","coalesced","max_final","old_schema","old_final","old_nonce","stale_final","conflict","duplicate_ready","early_final","duplicate_final","trailing","no_close","hang","overflow","final_overflow","stdout_full","stderr","stderr_full","eof","final_eof"]{
        let mut command=fixture(mode);let r=Owner::prepare_command(&mut command,&target(),&"a".repeat(32),Instant::now()+Duration::from_millis(800));
        let mut o=match r{Ok(o)=>o,Err(o)=>o};o.close(Instant::now()+Duration::from_millis(800));
        assert!(o.cleanup.owned_resources_closed,"{mode}: {:?}",o.cleanup);assert_ne!(o.cleanup.terminal,"retained_blocked","{mode}");
        if ["normal","fragmented","coalesced","max_final"].contains(&mode){assert_eq!(o.cleanup.terminal,"closed_confirmed","{mode}");assert_eq!(o.evidence.result,"recorded","{mode}");assert!(o.callback_trace.is_some());}else if mode=="zero"{assert_eq!(o.cleanup.terminal,"closed_confirmed");assert_eq!(o.evidence.result,"unknown");assert!(o.callback_trace.is_some());}else{assert_ne!(o.evidence.result,"recorded","{mode}");assert!(o.callback_trace.is_none(),"{mode}");}
        let before=o.cleanup.clone();o.close(Instant::now()+Duration::from_millis(10));assert_eq!(o.cleanup,before);
    }
}

#[cfg(feature="test-fixtures")]
#[test]fn focus_seal_accounts_for_admitted_blocked_callback(){unsafe{assert_eq!(pf_focus_fake(16),1);assert_eq!(pf_focus_fake(17),1);}}
#[test]fn focus_fabricated_start_in_unrelated_job_is_not_authorization(){assert!(admit_start(&encode(&start(),1536).unwrap(),true).is_err());}

pub(crate) fn synthetic_target()->crate::auto_paste::Target{target()}
pub(crate) fn synthetic_owner()->Owner{match Owner::prepare_command(&mut fixture("normal"),&target(),&"a".repeat(32),Instant::now()+Duration::from_secs(1)){Ok(o)=>o,Err(_)=>panic!("synthetic preparation")}}

fn trace_final()->serde_json::Value{serde_json::json!({"schema":2,"kind":"focus_evidence_final","generation":"a".repeat(32),"nonce":"b".repeat(32),"unsubscribed":true,
    "evidence":{"result":"recorded","initial_match":true,"equal":true,"different":true,"unavailable":false,"equal_after_different":true,"product":false,"other":false,"unknown_pid":false,"quality":"complete_local","coverage":"not_proven","pairing":"unpaired","authorizes_paste":false},
    "trace":{"schema":1,"basis":"uia_callback_admission","quality":"complete_local","callback_count":"3","events":[
        {"sequence":"1","source":"target","runtime_relation":"equal","control_type":"edit"},
        {"sequence":"2","source":"target","runtime_relation":"different","control_type":"other"},
        {"sequence":"3","source":"target","runtime_relation":"equal","control_type":"edit"}],"coverage":"not_proven","pairing":"unpaired","authorizes_paste":false}})}
fn valid_final(value:&serde_json::Value)->bool{let mut b=serde_json::to_vec(value).unwrap();b.push(b'\n');decode::<Final>(&b,16384).is_ok_and(|f|f.valid())}
#[test]
fn focus_return_phase_addition_preserves_base_frames_and_checks_phase_counts() {
    use trace::Marker;

    let s = start();
    let timing = RestoreTiming {
        activation: Marker::Tick(i64::MAX as u64 - 10),
        confirmed: Marker::Tick(i64::MAX as u64),
    };
    let mut stop = Stop {
        schema: 2,
        kind: "focus_evidence_stop".into(),
        generation: s.generation.clone(),
        nonce: s.nonce.clone(),
        return_timing: Some(serde_json::to_value(timing).unwrap()),
    };
    let admitted = admit_stop(&mut &encode(&stop, 256).unwrap()[..], &s).unwrap();
    assert!(serde_json::from_value::<RestoreTiming>(admitted.return_timing.unwrap()).is_ok());
    stop.return_timing = Some(serde_json::json!("invalid supplemental measurement"));
    let admitted = admit_stop(&mut &encode(&stop, 256).unwrap()[..], &s).unwrap();
    assert!(serde_json::from_value::<RestoreTiming>(admitted.return_timing.unwrap()).is_err());

    let base = trace_final();
    let mut frame: Final = serde_json::from_value(base.clone()).unwrap();
    assert!(frame.valid());
    assert!(frame.return_phase(timing).is_none());
    let mut ticks = [0; 64];
    ticks[..3].copy_from_slice(&[100, i64::MAX as u64 - 5, i64::MAX as u64]);
    let phase = trace::PhaseEvidence::classify(&frame.trace, timing, &ticks, true);
    frame.return_phase = Some(serde_json::to_value(phase).unwrap());
    assert_eq!(frame.return_phase(timing), Some(phase));
    frame.unsubscribed = false;
    assert!(frame.return_phase(timing).is_none());
    frame.unsubscribed = true;
    frame.return_phase.as_mut().unwrap()["original"]["before_activation"] = serde_json::json!(3);
    assert!(frame.return_phase(timing).is_none());
    frame.return_phase = Some(serde_json::json!(["malformed"]));
    let frame: Final = decode(&encode(&frame, FINAL_LIMIT).unwrap(), FINAL_LIMIT).unwrap();
    assert!(frame.valid());
    assert!(frame.return_phase(timing).is_none());
    assert_eq!(serde_json::to_value(frame.evidence).unwrap(), base["evidence"]);
}

#[cfg(feature = "test-fixtures")]
#[test]
fn focus_timed_native_snapshot_pairs_ticks_with_sealed_rows() {
    use trace::Marker;

    unsafe extern "C" {
        fn pf_focus_fake_timed_snapshot(out: *mut Raw, ticks: *mut u64);
    }
    let mut raw = Raw::default();
    let mut ticks = [0; 64];
    unsafe { pf_focus_fake_timed_snapshot(&mut raw, ticks.as_mut_ptr()) };
    assert_eq!(raw.row_count, 3);
    assert_eq!(raw.callback_count, 3);
    assert_eq!(&ticks[..4], &[90, 150, 210, 0]);

    let trace = trace::Trace::from_raw(&raw).unwrap();
    assert!(trace.valid(&raw_evidence(&raw.facts)));
    let timing = RestoreTiming { activation: Marker::Tick(100), confirmed: Marker::Tick(200) };
    let phase = trace::PhaseEvidence::classify(&trace, timing, &ticks, raw.facts.unsubscribed == 1);
    assert_eq!(serde_json::to_value(phase).unwrap(), serde_json::json!({
        "status": "classified",
        "original": {"before_activation": 1, "during_restore": 0, "after_restore": 1, "ambiguous": 0},
        "other_target": {"before_activation": 0, "during_restore": 1, "after_restore": 0, "ambiguous": 0},
    }));
}
#[test]fn focus_trace_codec_accepts_order_and_unknown_partial_without_authority(){
    let good=trace_final();assert!(valid_final(&good));
    let mut partial=good.clone();partial["trace"]["quality"]=serde_json::json!("unknown");partial["trace"]["callback_count"]=serde_json::json!("18446744073709551615");partial["evidence"]["quality"]=serde_json::json!("unknown");partial["evidence"]["result"]=serde_json::json!("unknown");assert!(valid_final(&partial));
    partial["trace"]["events"][2]["sequence"]=serde_json::json!("18446744073709551615");assert!(valid_final(&partial));
    let mut non_edit=good.clone();non_edit["trace"]["events"][0]["control_type"]=serde_json::json!("other");assert!(valid_final(&non_edit));
    let mut missing=good.clone();missing["trace"]["quality"]=serde_json::json!("unknown");missing["evidence"]["quality"]=serde_json::json!("unknown");missing["evidence"]["result"]=serde_json::json!("unknown");missing["evidence"]["unavailable"]=serde_json::json!(true);missing["evidence"]["unknown_pid"]=serde_json::json!(true);missing["trace"]["callback_count"]=serde_json::json!("4");missing["trace"]["events"].as_array_mut().unwrap().push(serde_json::json!({"sequence":"4","source":"unknown","runtime_relation":"unavailable","control_type":"unavailable"}));assert!(valid_final(&missing));
}
#[test]fn focus_trace_codec_rejects_bad_sequences_sources_authority_and_fact_conflicts(){
    let good=trace_final();
    for (pointer,bad) in [
        ("/schema",serde_json::json!(1)),("/trace/schema",serde_json::json!(2)),("/trace/basis",serde_json::json!("winevent")),
        ("/trace/callback_count",serde_json::json!("03")),("/trace/callback_count",serde_json::json!(3)),("/trace/callback_count",serde_json::json!("18446744073709551616")),("/trace/callback_count",serde_json::json!("+3")),("/trace/callback_count",serde_json::json!("3.0")),("/trace/callback_count",serde_json::json!(" 3")),
        ("/trace/events/1/sequence",serde_json::json!("1")),("/trace/events/1/sequence",serde_json::json!("0")),("/trace/events/1/sequence",serde_json::json!("4")),("/trace/events/1/sequence",serde_json::json!("02")),
        ("/trace/events/0/source",serde_json::json!("product")),("/trace/events/0/source",serde_json::json!("alien")),("/trace/events/0/runtime_relation",serde_json::json!("same")),
        ("/trace/events/0/control_type",serde_json::json!("button")),("/trace/events/0/control_type",serde_json::json!("unavailable")),
        ("/trace/quality",serde_json::json!("unknown")),("/trace/coverage",serde_json::json!("proven")),("/trace/pairing",serde_json::json!("paired")),("/trace/authorizes_paste",serde_json::json!(true)),
        ("/evidence/equal",serde_json::json!(false)),("/evidence/different",serde_json::json!(false)),("/evidence/equal_after_different",serde_json::json!(false)),("/evidence/product",serde_json::json!(true)),
        ("/evidence/unavailable",serde_json::json!(true)),("/evidence/unknown_pid",serde_json::json!(true)),("/evidence/other",serde_json::json!(true))
    ]{let mut v=good.clone();*v.pointer_mut(pointer).unwrap()=bad;assert!(!valid_final(&v),"{pointer}");}
    let mut extra=good.clone();extra["trace"]["events"][0]["runtime_id"]=serde_json::json!([1]);assert!(!valid_final(&extra));
    let mut gap=good.clone();gap["trace"]["events"][2]["sequence"]=serde_json::json!("4");gap["trace"]["callback_count"]=serde_json::json!("4");assert!(!valid_final(&gap));gap["trace"]["quality"]=serde_json::json!("unknown");gap["evidence"]["quality"]=serde_json::json!("unknown");gap["evidence"]["result"]=serde_json::json!("unknown");assert!(valid_final(&gap));
    let mut b=serde_json::to_string(&good).unwrap().replace("\"basis\":","\"schema\":1,\"basis\":").into_bytes();b.push(b'\n');assert!(decode::<Final>(&b,16384).is_err());
}
#[test]fn focus_trace_codec_rows_and_frame_limits(){
    let mut v=trace_final();v["evidence"]["different"]=serde_json::json!(false);v["evidence"]["equal_after_different"]=serde_json::json!(false);
    let row=v["trace"]["events"][0].clone();let events:Vec<_>=(1..=64).map(|i|{let mut r=row.clone();r["sequence"]=serde_json::json!(i.to_string());r}).collect();v["trace"]["events"]=serde_json::json!(events);v["trace"]["callback_count"]=serde_json::json!("64");assert!(valid_final(&v));
    let encoded=encode(&v,16384).unwrap();assert!(decode::<Final>(&encoded,encoded.len()-1).is_err());assert!(decode::<Final>(&encoded,encoded.len()).unwrap().valid());
    let mut padded=encoded[..encoded.len()-1].to_vec();padded.resize(16383,b' ');padded.push(b'\n');assert!(decode::<Final>(&padded,16384).unwrap().valid());padded.insert(padded.len()-1,b' ');assert!(decode::<Final>(&padded,16384).is_err());
    let mut next=row;next["sequence"]=serde_json::json!("65");v["trace"]["events"].as_array_mut().unwrap().push(next);v["trace"]["callback_count"]=serde_json::json!("65");assert!(!valid_final(&v));
}
#[cfg(feature="test-fixtures")]
#[test]fn focus_trace_real_ffi_layout_arm_and_classified_rows(){unsafe{
    use std::mem::{size_of,align_of,offset_of};
    assert_eq!((size_of::<RawFacts>(),size_of::<RawRow>(),align_of::<RawRow>(),size_of::<Raw>(),align_of::<Raw>()),(40,24,8,1592,8));
    assert_eq!((offset_of!(Raw,schema),offset_of!(Raw,row_count),offset_of!(Raw,callback_count),offset_of!(Raw,rows),offset_of!(RawRow,source),offset_of!(RawRow,reserved)),(40,44,48,56,8,20));
    unsafe extern "C" {fn pf_focus_fake_trace(which:u32,out:*mut Raw);}
    let mut values=Vec::new();for which in 0..=6{let mut raw=Raw::default();pf_focus_fake_trace(which,&mut raw);let t=trace::Trace::from_raw(&raw).unwrap();assert!(t.valid(&raw_evidence(&raw.facts)),"{which}");values.push(serde_json::to_value(t).unwrap());}
    assert_eq!(values[0]["events"].as_array().unwrap().len(),3);assert_eq!(values[1]["events"].as_array().unwrap().len(),4);
    assert_eq!(values[0]["events"][1]["runtime_relation"],"different");assert_eq!(values[1]["events"][2]["runtime_relation"],"different");
    assert_eq!(values[2]["callback_count"],"65");assert_eq!(values[2]["events"].as_array().unwrap().len(),64);assert_eq!(values[2]["quality"],"unknown");
    assert_eq!(values[3]["events"][0]["control_type"],"unavailable");assert_eq!(values[4]["events"],serde_json::json!([]));
    assert_eq!(values[5]["events"][1]["source"],"product");assert_eq!(values[5]["events"][2]["control_type"],"not_read");assert_eq!(values[5]["events"][3]["source"],"unknown");
    assert_eq!(values[6]["quality"],"unknown");assert_eq!(pf_focus_fake(18),1);assert_eq!(pf_focus_fake(19),1);
}}
#[test]fn focus_trace_invalidation_preserves_local_trace_but_cannot_revive_observation(){
    let mut owner=synthetic_owner();owner.invalidate();owner.close(Instant::now()+Duration::from_secs(1));assert_eq!(owner.evidence.result,"unknown");assert!(owner.callback_trace.is_some());assert!(owner.cleanup.owned_resources_closed);
    owner.invalidate();owner.close(Instant::now()+Duration::from_secs(1));assert_eq!(owner.evidence.result,"unknown");
}
#[test]fn focus_startup_failure_preserves_real_pre_ready_child_exit_and_cleanup(){
    for code in ChildFailure::ALL.into_iter().map(|v|v.exit_code()).chain([0,2,255]){
        let mode=format!("startup_exit{code}");let child=serde_json::to_value(ChildFailure::from_exit(code)).unwrap();
        let mut command=fixture(&mode);let mut owner=match Owner::prepare_command(&mut command,&target(),&"a".repeat(32),Instant::now()+Duration::from_millis(800)){Ok(_)=>panic!("failed child became ready"),Err(o)=>o};
        let report=serde_json::to_value(&owner.startup_failure).unwrap();assert_eq!(report["stage"],"ready_read","{mode}");assert_eq!(report["reason"],"stdout_eof");assert_eq!(report["child_exit"],child);assert_eq!(report["cleanup"],"aborted_reaped");assert_eq!(report["closed"],true);
        assert_eq!(owner.evidence.result,"unknown");assert!(owner.callback_trace.is_none());let before=owner.cleanup.clone();owner.close(Instant::now()+Duration::from_secs(1));assert_eq!(owner.cleanup,before);assert_eq!(serde_json::to_value(&owner.startup_failure).unwrap(),report);
    }
}
#[test]fn focus_startup_failure_parent_boundaries_and_stderr_never_gain_readiness(){
    for (mode,stage,reason) in [("old_schema","ready_validation","invalid_ready"),("old_nonce","ready_validation","invalid_ready"),("malformed_ready","ready_validation","invalid_frame"),("overflow","ready_read","frame_overflow"),("stderr","ready_read","stderr_overflow"),("hang","ready_read","pipe_deadline")]{
        let mut command=fixture(mode);let owner=match Owner::prepare_command(&mut command,&target(),&"a".repeat(32),Instant::now()+Duration::from_millis(800)){Ok(_)=>panic!("bad startup became ready"),Err(o)=>o};
        let v=serde_json::to_value(&owner.startup_failure).unwrap();assert_eq!(v["stage"],stage,"{mode}");assert_eq!(v["reason"],reason,"{mode}");assert!(v["child_exit"].is_null(),"{mode}");assert!(owner.cleanup.owned_resources_closed);assert_eq!(owner.evidence.result,"unknown");assert!(!owner.ready);assert!(owner.callback_trace.is_none());assert!(!serde_json::to_string(&v).unwrap().contains(&"x".repeat(100)));
    }
    let mut invalid=start();invalid.generation="invalid".into();let owner=Owner::prepare_start(&mut fixture("hang"),invalid,Instant::now()+Duration::from_secs(1),false).err().unwrap();let v=serde_json::to_value(&owner.startup_failure).unwrap();assert_eq!(v["stage"],"start_validation");assert_eq!(v["reason"],"invalid_start");assert!(owner.cleanup.owned_resources_closed);
    let mut oversized=start();oversized.grant_file="x".repeat(1600).into();let owner=Owner::prepare_start(&mut fixture("hang"),oversized,Instant::now()+Duration::from_secs(1),false).err().unwrap();let v=serde_json::to_value(&owner.startup_failure).unwrap();assert_eq!(v["stage"],"start_write");assert_eq!(v["reason"],"oversized_frame");assert!(owner.cleanup.owned_resources_closed);
    let missing=std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap()).join(uuid::Uuid::new_v4().simple().to_string()).join("missing.exe");let owner=Owner::prepare_command(&mut std::process::Command::new(missing),&target(),&"a".repeat(32),Instant::now()+Duration::from_secs(1)).err().unwrap();let v=serde_json::to_value(&owner.startup_failure).unwrap();assert_eq!(v["stage"],"job");assert_eq!(v["reason"],"job_unavailable");assert!(owner.cleanup.owned_resources_closed);
}
#[cfg(feature="test-fixtures")]
#[test]fn focus_startup_failure_eof_live_child_is_reaped_without_claiming_its_later_exit(){
    let mut command=std::process::Command::new(env!("PINFEATHER_EOF_FIXTURE"));
    let owner=Owner::prepare_command(&mut command,&target(),&"a".repeat(32),Instant::now()+Duration::from_millis(800)).err().unwrap();
    let v=serde_json::to_value(&owner.startup_failure).unwrap();assert_eq!(v["stage"],"ready_read");assert_eq!(v["reason"],"stdout_eof");assert!(v["child_exit"].is_null());assert_eq!(v["cleanup"],"aborted_reaped");assert_eq!(v["closed"],true);assert_eq!(owner.evidence.result,"unknown");assert!(!owner.ready);
}
#[test]fn focus_startup_failure_success_and_forced_reap_cannot_fabricate_child_report(){
    let mut owner=synthetic_owner();assert!(owner.startup_failure.is_none());owner.invalidate();owner.close(Instant::now()+Duration::from_secs(1));assert!(owner.startup_failure.is_none());assert_eq!(owner.evidence.result,"unknown");
    let mut p=process::Process::spawn(&mut fixture("hang"));assert!(p.assigned());assert!(p.natural_exit(Instant::now()).is_none());assert!(p.abort_reap(Instant::now()+Duration::from_secs(1)));
}
#[cfg(feature="test-fixtures")]
#[test]fn focus_startup_failure_native_initial_and_arm_use_real_cached_path(){unsafe{
    unsafe extern "C" {fn pf_focus_fake_start(which:u32)->u32;}
    for (which,expected) in [(0,3),(1,73),(2,73),(3,83),(4,71)]{assert_eq!(pf_focus_fake_start(which),expected);}
    let mut failure=0;assert!(pf_focus_start_v2(0,0,std::ptr::null(),0,&mut failure).is_null());assert_eq!(failure,1);
    assert!(pf_focus_start_v2(0,0,std::ptr::null(),0,std::ptr::null_mut()).is_null());
}}
#[test]fn focus_startup_failure_admission_is_typed_and_discards_permission_text(){
    let bytes=encode(&start(),1536).unwrap();
    assert_eq!(format!("{:?}",admit_start_with(&bytes,false,|_|Ok(())).err().unwrap()),"JobRequired");
    assert_eq!(format!("{:?}",admit_start_with(&bytes,true,|_|Err("PRIVATE_SYNTHETIC_PERMISSION_TEXT")).err().unwrap()),"PermissionRejected");
    assert_eq!(format!("{:?}",admit_start_with(b"{}\n",true,|_|Ok(())).err().unwrap()),"StartFrame");
}
#[cfg(feature="test-fixtures")]
#[test]fn focus_trace_raw_rejects_unsupported_abi_and_non_boolean_facts(){unsafe{
    unsafe extern "C" {fn pf_focus_fake_trace(which:u32,out:*mut Raw);}
    for which in 0..8{let mut raw=Raw::default();pf_focus_fake_trace(0,&mut raw);match which{0=>raw.schema=2,1=>raw.row_count=65,2=>raw.facts.quality=2,3=>raw.rows[0].reserved=1,4=>raw.rows[0].source=3,5=>raw.rows[0].relation=4,6=>raw.rows[0].control_type=8,_=>raw.facts.unsubscribed=2};assert!(trace::Trace::from_raw(&raw).is_err(),"{which}");}
}}

#[cfg(feature="test-fixtures")]
#[test]fn focus_initialization_records_from_subscription_without_reopening_invalidity(){unsafe{
    unsafe extern "C" {fn pf_focus_fake_initialization(which:u32,out:*mut Raw)->u32;}
    for (which,status,count,rows,complete) in [(0,0,0,0,false),(1,0,1,1,true),(2,0,3,3,true),(3,8,0,0,false),(4,8,0,0,false),(5,8,1,0,false),(6,8,65,64,false),(7,7,0,0,false),(8,8,1,0,false),(9,0,1,0,false),(10,5,0,0,false),(11,6,0,0,false),(12,7,0,0,false),(13,8,0,0,false),(14,8,0,0,false),(15,0,0,0,false),(16,8,1,0,false)]{
        let mut raw=Raw::default();assert_eq!(pf_focus_fake_initialization(which,&mut raw),status,"startup {which}");
        assert_eq!(raw.callback_count,count,"count {which}");assert_eq!(raw.row_count,rows,"rows {which}");assert_eq!(raw.facts.quality,u32::from(complete),"quality {which}");
        let evidence=raw_evidence(&raw.facts);assert!(trace::Trace::from_raw(&raw).unwrap().valid(&evidence),"trace {which}");
        assert!(!evidence.authorizes_paste);assert_eq!(evidence.coverage,"not_proven");assert_eq!(evidence.pairing,"unpaired");
        if which==2{assert_eq!((raw.facts.equal,raw.facts.different,raw.facts.returned),(1,1,1));assert_eq!((raw.rows[0].sequence,raw.rows[1].sequence,raw.rows[2].sequence),(1,2,3));}
    }
}}
