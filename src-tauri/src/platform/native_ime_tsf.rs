//! Fake COM exercises the native reader; no test resolves or calls system TSF.
#[cfg(test)]
mod tests {
    use crate::native_ime_contract::{classify, Composition, ContextRead, ContextStack, NextResult, Snapshot};

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Stack { document:u64, contexts:[u64;2], base:u64, top:u64, count:u32, valid:u32 }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Item { identity:u64, hresult:i32, fetched:u32, object_present:u32, reserved:u32 }
    #[repr(C)]
    #[derive(Default)]
    struct Sample { version_before:u64, version_after:u64, before:Stack, after:Stack, reads:[Item;2], read_count:u32, subscriptions_ready:u32, candidate:u32, reserved:u32 }
    #[repr(C)]
    #[derive(Default)]
    struct Report { sample:Sample, checks_failed:u32, started:u32, stopped:u32, forbidden:u32, active_subscriptions:u32, extra_refs:u32, getter_calls:u32, callbacks:u32 }
    unsafe extern "C" { fn pf_tsf_test_case(scenario:u32,report:*mut Report)->bool; }

    fn run(scenario:u32,candidate:u32,started:bool) {
        assert_eq!(std::mem::size_of::<Report>(),208);
        let mut report=Report::default();
        assert!(unsafe{pf_tsf_test_case(scenario,&mut report)},"scenario {scenario}");
        assert_eq!(report.sample.candidate,candidate,"classification, scenario {scenario}");
        assert_eq!(report.started,u32::from(started),"start, scenario {scenario}");
        assert_eq!(report.stopped,u32::from(scenario!=26),"stop, scenario {scenario}");
        assert_eq!(report.checks_failed,0,"lifecycle/reentrancy, scenario {scenario}");
        assert_eq!(report.forbidden,0,"forbidden API, scenario {scenario}");
        assert_eq!(report.active_subscriptions,0,"subscription leak, scenario {scenario}");
        assert_eq!(report.extra_refs,if scenario==26{2}else{0},"owned/retained references, scenario {scenario}");
        assert_eq!(report.getter_calls,u32::from(scenario!=6),"getter, scenario {scenario}");
        let s=report.sample;
        assert!(s.before.count<=2&&s.after.count<=2&&s.read_count<=2);
        let before=ContextStack{document:s.before.document,contexts:&s.before.contexts[..s.before.count as usize],base:s.before.base,top:s.before.top};
        let after=ContextStack{document:s.after.document,contexts:&s.after.contexts[..s.after.count as usize],base:s.after.base,top:s.after.top};
        let reads=s.reads[..s.read_count as usize].iter().map(|r|ContextRead{identity:r.identity,next:Some(NextResult{hresult:r.hresult,fetched:r.fetched,object_present:r.object_present!=0})}).collect::<Vec<_>>();
        let reference=classify(Snapshot{before,after,reads:&reads,version_before:s.version_before,version_after:s.version_after,subscriptions_ready:s.subscriptions_ready!=0&&s.before.valid!=0&&s.after.valid!=0});
        let expected=match candidate{0=>Composition::Unknown,1=>Composition::Composing,2=>Composition::NoComposition,_=>panic!("unknown candidate")};
        assert_eq!(reference,expected,"I1a differential, scenario {scenario}");
    }
    #[test]fn native_ime_tsf_complete_empty_stacks_and_active_composition(){for (s,c) in [(0,2),(1,2),(2,1),(3,1)]{run(s,c,true);}}
    #[test]fn native_ime_tsf_getter_failure_null_and_absent_never_mean_empty(){for s in 4..=6{run(s,0,false);}}
    #[test]fn native_ime_tsf_composition_interface_enumerator_and_next_failures(){for s in 7..=15{run(s,0,true);}run(44,0,true);}
    #[test]fn native_ime_tsf_stack_missing_overflow_duplicates_and_inconsistent_endpoints(){for s in 16..=20{run(s,0,false);}for s in 45..=47{run(s,0,false);}}
    #[test]fn native_ime_tsf_partial_registration_failure_and_invalid_cookie_retire(){for s in 21..=27{run(s,0,false);}}
    #[test]fn native_ime_tsf_callbacks_during_read_and_release_revoke_the_result(){for s in 28..=30{run(s,0,true);}}
    #[test]fn native_ime_tsf_canonical_identity_accepts_distinct_interface_addresses(){run(31,2,true);}
    #[test]fn native_ime_tsf_document_or_context_set_change_rejects_a_sample(){for s in 32..=33{run(s,0,true);}}
    #[test]fn native_ime_tsf_callback_revokes_without_waiting_for_another_read(){for s in 34..=35{run(s,2,true);}}
    #[test]fn native_ime_tsf_zero_and_overflow_cannot_be_revived(){for s in 36..=37{run(s,0,true);}}
    #[test]fn native_ime_tsf_nested_read_and_stop_cannot_publish(){for s in 38..=39{run(s,0,true);}}
    #[test]fn native_ime_tsf_failed_unadvise_keeps_resources_until_confirmed_stop(){run(40,2,true);}
    #[test]fn native_ime_tsf_duplicate_start_stop_and_post_stop_read(){for s in 41..=42{run(s,2,true);}}
    #[test]fn native_ime_tsf_unadvise_reentrancy_and_late_owned_callback_stay_revoked(){run(43,2,true);run(48,2,true);}
    #[test]fn native_ime_tsf_same_reader_observes_composition_end_and_restart(){run(49,1,true);}
    #[test]fn native_ime_tsf_each_context_must_end_before_stack_is_empty(){run(50,2,true);}
    #[test]fn native_ime_tsf_test_abi_rejects_unknown_case_and_null_report(){let mut report=Report::default();assert!(!unsafe{pf_tsf_test_case(51,&mut report)});assert!(!unsafe{pf_tsf_test_case(0,std::ptr::null_mut())});}
}
