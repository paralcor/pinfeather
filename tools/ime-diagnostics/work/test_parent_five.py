from datetime import datetime,timezone,timedelta
import copy
import hashlib
import json
from pathlib import Path
import subprocess
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import uuid

import five_fixtures
import proof_reader
import supervise as p
from protocol_v4 import capability_assembly

NOW=datetime(2026,10,27,3,0,tzinfo=timezone.utc)
CREATED='134374000000000001'
CHILD_CREATED='134374000000000003'
FIVE_FILES={'begin.json','result.json','diagnostics.json','capability.json','registration-proof.json'}
def receipt():
    # Synthetic in-memory test fixture, not a user message, ready proof, or field authorization.
    return dict(schema_version=1,proof_id=str(uuid.uuid4()),case='idle',target_pid=101,
        target_created=CREATED,received_at_utc=NOW.isoformat(),operator_session_id=p.OWNER,
        user_ready_message='synthetic-ready',scope=p.READY_SCOPE,round_id=p.ROUND_ID)
class FakeParent:
    def __init__(self,case='normal'):
        self.case=case;self.clock=0;self.calls=[];self.waits=0;self.creations=0;self.mode='normal'
        self.child=SimpleNamespace(pid=404,held_handle=object());self.exit_code=2;self.duration=2800
        self.pre=dict(pid=101,created=CREATED,hwnd=201,thread=301,alive=True);self.post=dict(self.pre)
        self.anchors=0;self.hook=None;self.change=None
    def now_utc(self):return NOW+timedelta(milliseconds=self.clock)
    def monotonic_ms(self):return self.clock
    def get_target(self,pid):self.calls.append(('target',pid));return dict(pid=101,created=CREATED,alive=True)
    def release_target(self,target):self.calls.append(('release_target',target['pid']))
    def announce(self,case):self.calls.append(('announce',case))
    def delay_ms(self,value):
        self.calls.append(('delay',value));self.clock+=value
        if self.hook:self.hook()
    def anchor(self,target):self.anchors+=1;return self.pre if self.anchors==1 else self.post
    def spawn(self,attempt,proof):
        self.calls.append(('spawn',self.clock));self.attempt=attempt
        if self.mode=='spawn_unreturned':raise OSError('fake spawn failed before returning ownership')
        for name,value in five_fixtures.rewritten(self.case,proof['proof_id']).items():
            p.write_json(Path(attempt)/name,value)
        if self.change:self.change(attempt,proof)
        return self.child
    def created(self,child):
        assert child is self.child
        self.creations+=1
        if self.mode=='identity_unknown':raise OSError('fake identity failure')
        if self.mode in ('identity_changed','timeout_identity_changed') and self.creations>1:return str(int(CHILD_CREATED)+1)
        return CHILD_CREATED
    def wait(self,child,timeout):
        assert child is self.child
        self.calls.append(('wait',timeout));self.waits+=1
        if self.mode in ('timeout','slow_settle','timeout_identity_changed') and self.waits==1:
            self.clock+=5000;raise subprocess.TimeoutExpired('fake',timeout)
        if self.mode=='never_exits':raise subprocess.TimeoutExpired('fake',timeout)
        if self.mode=='cancel' and self.waits==1:raise KeyboardInterrupt()
        self.clock+=self.duration if self.waits==1 else 2001 if self.mode=='slow_settle' else 1
        return self.exit_code
    def terminate_owned(self,child):assert child is self.child;self.calls.append(('terminate',child.pid))
    def release_child(self,child):assert child is self.child;self.calls.append(('release_child',child.pid))

class Integration(unittest.TestCase):
    def setUp(self):
        self.root=p.ROOT/'test-journals'/uuid.uuid4().hex
        self.parent=FakeParent();self.proof=receipt()
        self.guard=patch.object(p,'check_prior_round',return_value=None)
        self.guard.start();self.addCleanup(self.guard.stop)
    def run_one(self):return p.run_attempt(self.parent,self.proof,self.root,bundle_check=lambda:None)
    def reset(self,case='normal'):
        self.root=p.ROOT/'test-journals'/uuid.uuid4().hex;self.parent=FakeParent(case);self.proof=receipt()
    def assert_closed(self,result):
        self.assertFalse(result['automatic_paste_allowed'])
        self.assertFalse(result['observation_accepted']);self.assertEqual(result['valid_idle_samples'],0)
        self.assertFalse(result['registration_verified']);self.assertFalse(result['coverage_validated'])
        self.assertTrue(result['veto_latched']);self.assertEqual(result['ime_judgement'],'none')
    def test_v4_exit2_is_diagnostic_not_an_idle_sample(self):
        result=self.run_one()
        self.assertEqual(result['status'],'diagnostic_evidence_complete')
        self.assertEqual(result['diagnostics_status'],'validated')
        self.assertTrue(result['diagnostics_summary']['identity_bound'])
        self.assertEqual(result['valid_idle_samples'],0)
        self.assertFalse(result['automatic_paste_allowed']);self.assertTrue(result['veto_latched'])
    def test_valid_attempt_records_facts_from_five_file_consumer(self):
        result=self.run_one()
        self.assertEqual(result['status'],'diagnostic_evidence_complete')
        facts=result['diagnostics_summary']
        self.assertEqual(facts['origin_phase'],'unknown')
        self.assertEqual(facts['notification_dispatch_totals'],[1,0,0])
        self.assertTrue(facts['entry_shape_recomputed'])
        self.assertTrue(facts['veto_latched']);self.assertFalse(facts['normal_cleanup_confirmed'])
        self.assertFalse(facts['diagnostic_fatal'])
    def test_five_file_dispositions_are_recorded_never_granted(self):
        cases={'normal':'diagnostic_evidence_complete','late':'diagnostic_evidence_complete',
            'cleanup':'diagnostic_evidence_complete','draining':'diagnostic_evidence_complete',
            'unknown':'diagnostic_failure_recorded','unknown-first':'diagnostic_failure_recorded',
            'startup':'stopped_error','subscribing':'stopped_error','replacement':'stopped_error',
            'remove-failed':'stopped_error','truncated':'stopped_error',
            'not-entered':'diagnostic_refusal_recorded','unknown-flags':'diagnostic_refusal_recorded'}
        for case,status in cases.items():
            with self.subTest(case=case):
                self.reset(case);result=self.run_one();self.assertEqual(result['status'],status);self.assert_closed(result)
    def test_fifth_file_missing_refused_without_four_file_fallback(self):
        self.parent.change=lambda attempt,proof:(attempt/'registration-proof.json').unlink()
        result=self.run_one()
        self.assertEqual(result['status'],'stopped_error')
        self.assertIn(result['diagnostics_status'],('missing','invalid'))
        self.assertNotIn('diagnostics_summary',result)
        self.assert_closed(result)
    def test_fifth_file_corrupt_duplicate_oversize_and_version_boundaries(self):
        def pad(size):
            def mutate(attempt,proof):
                path=attempt/'registration-proof.json';raw=path.read_bytes()
                path.write_bytes(raw+b' '*(size-len(raw)))
            return mutate
        self.parent.change=pad(4096);self.assertEqual(self.run_one()['status'],'diagnostic_evidence_complete')
        for corruption in ('json','duplicate','oversize'):
            with self.subTest(corruption=corruption):
                self.reset()
                def mutate(attempt,proof,corruption=corruption):
                    path=attempt/'registration-proof.json'
                    if corruption=='json':path.write_bytes(b'{')
                    elif corruption=='oversize':path.write_bytes(path.read_bytes()+b' '*4097)
                    else:
                        raw=path.read_bytes().rstrip();path.write_bytes(raw[:-1]+b',"schema_version":0}')
                self.parent.change=mutate;result=self.run_one()
                self.assertEqual(result['status'],'stopped_error');self.assert_closed(result)
        for bad in (True,0,2,99):
            with self.subTest(version=bad):
                self.reset()
                def mutate(attempt,proof,bad=bad):
                    path=attempt/'registration-proof.json';body=p.read_json(path);body['schema_version']=bad
                    path.write_text(json.dumps(body),encoding='utf-8')
                self.parent.change=mutate;result=self.run_one()
                self.assertEqual(result['status'],'stopped_error');self.assert_closed(result)
    def test_five_files_missing_corrupt_duplicate_oversize_and_version_reject(self):
        for filename in p.REQUIRED:
            for corruption in ('missing','json','duplicate','oversize','version'):
                with self.subTest(file=filename,corruption=corruption):
                    self.reset()
                    def change(attempt,proof):
                        path=attempt/filename
                        if corruption=='missing':path.rename(attempt/(filename+'.preserved'))
                        elif corruption=='json':path.write_bytes(b'{')
                        elif corruption=='oversize':path.write_bytes(path.read_bytes()+b' '*4097)
                        elif corruption=='duplicate':
                            raw=path.read_bytes().rstrip();path.write_bytes(raw[:-1]+b',"schema_version":0}')
                        else:
                            body=p.read_json(path);body['schema_version']=99;path.write_text(json.dumps(body),encoding='utf-8')
                    self.parent.change=change;result=self.run_one();self.assert_closed(result)
                    self.assertIn(result['diagnostics_status'],('missing','invalid'));self.assertEqual(result['status'],'stopped_error')
    def test_cross_run_pid_birth_and_proof_identity_mixing_refuses(self):
        for key,value in (('child_pid',405),('child_created',str(int(CHILD_CREATED)+1)),('run_id',str(uuid.uuid4()))):
            with self.subTest(key=key):
                self.reset()
                def change(attempt,proof,key=key,value=value):
                    path=attempt/'begin.json';body=p.read_json(path);body[key]=value
                    path.write_text(json.dumps(body),encoding='utf-8')
                self.parent.change=change;result=self.run_one()
                self.assertEqual(result['diagnostics_status'],'invalid');self.assertEqual(result['status'],'stopped_error')
                self.assert_closed(result)
        self.reset()
        def mix(attempt,proof):
            path=attempt/'registration-proof.json';body=p.read_json(path)
            body['child_created']=str(int(CHILD_CREATED)+1)
            path.write_text(json.dumps(body),encoding='utf-8')
        self.parent.change=mix;result=self.run_one()
        self.assertEqual(result['status'],'stopped_error');self.assert_closed(result)
    def test_window_entry_and_target_changes_refuse(self):
        self.reset()
        def change(attempt,proof):
            path=attempt/'registration-proof.json';body=p.read_json(path)
            body['snapshots'][1]['entries'][0][3]='9999'
            path.write_text(json.dumps(body),encoding='utf-8')
        self.parent.change=change;result=self.run_one()
        self.assertEqual(result['status'],'stopped_error');self.assert_closed(result)
        self.reset();self.parent.post['hwnd']=999;result=self.run_one()
        self.assertEqual(result['status'],'stopped_post_context');self.assert_closed(result)
    def test_r1_count_phase_contradiction_refused_in_parent_path(self):
        for fault in ('extra-unknown','extra-arrival','relabeled-startup'):
            with self.subTest(fault=fault):
                self.reset()
                def change(attempt,proof,fault=fault):
                    path=attempt/'registration-proof.json';body=p.read_json(path)
                    counts=body['notifications']['dispatch_counts']
                    if fault=='extra-unknown':counts['observing'][2]=1
                    elif fault=='extra-arrival':counts['observing'][0]=2
                    else:counts['observing']=[0,0,0];counts['startup']=[1,0,0]
                    path.write_text(json.dumps(body),encoding='utf-8')
                self.parent.change=change;result=self.run_one()
                self.assertEqual(result['status'],'stopped_error');self.assert_closed(result)
    def test_r2_same_source_read_cannot_mix_parent_facts(self):
        holder={};events=[]
        original_read=proof_reader.read_files
        original_cross=capability_assembly.check_cross_facts
        def locate(attempt,proof):holder['path']=attempt/'capability.json'
        def interleave(directory):
            values,hashes=original_read(directory)
            if not events:
                path=holder['path'];holder['frame_a']=path.read_bytes()
                frame_b=json.loads(holder['frame_a']);frame_b['counters'].update(device_arrival=2,device_change_messages=2)
                path.write_text(json.dumps(frame_b),encoding='utf-8');holder['dirty']=True
                events.append('B-written-after-first-read')
            return values,hashes
        def restore(result,diagnostics,cap):
            try:return original_cross(result,diagnostics,cap)
            finally:
                if holder.get('dirty'):
                    holder['path'].write_bytes(holder['frame_a']);holder['dirty']=False
                    events.append('A-restored-during-semantic-check')
        self.parent.change=locate
        with patch.object(proof_reader,'read_files',side_effect=interleave),patch.object(capability_assembly,'check_cross_facts',side_effect=restore):
            result=self.run_one()
        self.assertEqual(events,['B-written-after-first-read','A-restored-during-semantic-check'])
        facts=result['diagnostics_summary']
        self.assertEqual(facts['device_arrival'],facts['notification_dispatch_totals'][0])
        self.assertEqual(facts['device_arrival'],1)
        self.assertEqual(result['status'],'diagnostic_evidence_complete');self.assert_closed(result)
    def test_drift_after_validation_and_during_semantic_read_refused(self):
        original=proof_reader.validate;holder={}
        def locate(attempt,proof):holder['path']=attempt/'registration-proof.json'
        def drift(*values):
            detail=original(*values)
            path=holder['path'];path.write_bytes(path.read_bytes()+b' ')
            return detail
        self.parent.change=locate
        with patch.object(proof_reader,'validate',side_effect=drift):
            result=self.run_one()
        self.assertEqual(result['status'],'stopped_error');self.assertEqual(result['failure_stage'],'native_result')
        self.assert_closed(result)
        self.reset();original_native=p.validate_native
        def tamper(attempt,proof,pid,created,expected_hashes=None):
            facts=original_native(attempt,proof,pid,created,expected_hashes)
            (attempt/'result.json').write_bytes((attempt/'result.json').read_bytes()+b' ')
            return facts
        with patch.object(p,'validate_native',side_effect=tamper):
            result=self.run_one()
        self.assertEqual(result['status'],'stopped_diagnostics');self.assertEqual(result['diagnostics_status'],'invalid')
        self.assert_closed(result)
    def test_review_report_binds_all_five_artifacts(self):
        result=self.run_one();attempt=Path(result['attempt_dir'])
        for name in (*p.REQUIRED,'diagnostics-review.json','post-context.json','settled.json','FAILED.json','summary.json'):
            self.assertTrue((attempt/name).is_file(),name)
        reviewed=p.read_json(attempt/'diagnostics-review.json')
        self.assertEqual(set(reviewed['artifact_sha256']),FIVE_FILES)
        self.assertEqual(set(reviewed),{'schema_version','scope','run_id','child_pid','child_created',
                                        'artifact_sha256','capability_summary'})
        self.assertIn('notification_dispatch_totals',reviewed['capability_summary'])
        self.assertFalse(p.read_json(attempt/'FAILED.json')['observation_accepted'])
    def test_owned_handle_is_released_after_settlement(self):
        self.run_one()
        self.assertEqual(sum(c[0]=='release_child' for c in self.parent.calls),1)
    def test_spawn_exception_does_not_prove_child_absence(self):
        self.parent.mode='spawn_unreturned';result=self.run_one()
        self.assertTrue(result.get('owned_exit_unconfirmed'))
        self.assertNotIn('terminate',[c[0] for c in self.parent.calls])
    def test_live_adapter_is_hard_disabled_in_this_batch(self):
        with self.assertRaisesRegex(RuntimeError,'live_execution_not_authorized'):p.NativeParent()
    def test_changed_identity_remains_explicitly_unconfirmed(self):
        self.parent.mode='identity_changed';result=self.run_one()
        self.assertEqual(result['diagnostics_status'],'untrusted_child')
        self.assertTrue(result.get('owned_exit_unconfirmed'))
    def test_settlement_over_2000ms_cannot_be_confirmed(self):
        self.parent.mode='slow_settle';result=self.run_one()
        self.assertTrue(result.get('owned_exit_unconfirmed'))
        self.assertEqual(result['diagnostics_status'],'untrusted_child')
    def test_journal_failure_returns_a_terminal_summary(self):
        original=p.write_json
        def fail(path,value):
            if Path(path).name=='FAILED.json':raise OSError('fake journal failure')
            return original(path,value)
        with patch.object(p,'write_json',side_effect=fail):result=self.run_one()
        self.assertEqual(result['status'],'stopped_journal')
        self.assertTrue(result.get('journal_write_failed'))
    def test_artifact_links_checked_before_resolution(self):
        attempt=self.root/'evidence';attempt.mkdir(parents=True)
        self.parent.spawn(attempt,self.proof)
        link=attempt/'capability.json';alias=attempt/'alias.json';alias.write_bytes(link.read_bytes())
        original_resolve=Path.resolve;original_link=Path.is_symlink
        def resolve(path,*args,**kwargs):
            return original_resolve(alias,*args,**kwargs) if path==link else original_resolve(path,*args,**kwargs)
        def is_link(path):return True if path==link else original_link(path)
        with patch.object(Path,'resolve',resolve),patch.object(Path,'is_symlink',is_link):
            with self.assertRaisesRegex(ValueError,'evidence_link'):p.artifact_hashes(attempt)
    def test_eight_seconds_and_one_five_second_child(self):
        result=self.run_one();self.assert_closed(result)
        self.assertEqual([c for c in self.parent.calls if c[0]=='spawn'],[('spawn',8000)])
        self.assertIn(('wait',5.0),self.parent.calls)
        self.assertEqual(result['parent_delay_ms'],8000)
    def test_changed_scope_round_owner_and_stale_receipts_never_touch_target(self):
        for change in ({'scope':'rawinput-flags-diagnostic-round-v8'},{'round_id':str(uuid.uuid4())},
                {'operator_session_id':'old-owner'},{'case':'typing'},{'schema_version':True},
                {'target_pid':True},{'target_created':'01'},{'user_ready_message':'已准备'},
                {'received_at_utc':(NOW-timedelta(seconds=61)).isoformat()},
                {'received_at_utc':(NOW+timedelta(seconds=1)).isoformat()},
                {'proof_id':'11111111-2222-1333-8444-555555555555'}):
            with self.subTest(change=change):
                self.reset();self.proof.update(change);result=self.run_one()
                self.assertEqual(self.parent.calls,[]);self.assertEqual(result['status'],'stopped_error');self.assert_closed(result)
    def test_round_consumed_even_by_a_new_proof_after_failure_or_success(self):
        for mode in ('normal','spawn_unreturned'):
            self.reset();self.parent.mode=mode;self.run_one()
            self.parent=FakeParent();self.proof=receipt();result=self.run_one()
            self.assertEqual(result['status'],'blocked_diagnostic_round_consumed');self.assertEqual(self.parent.calls,[])
    def test_claim_only_crash_blocks_restart(self):
        p.write_json(self.root/'claims'/'synthetic.json',{'consumed':True})
        result=self.run_one();self.assertEqual(result['status'],'blocked_diagnostic_round_consumed')
        self.assertEqual(self.parent.calls,[])
    def test_file_lock_blocks_reentry(self):
        nested=[]
        self.parent.hook=lambda:nested.append(p.run_attempt(FakeParent(),receipt(),self.root,bundle_check=lambda:None))
        self.run_one();self.assertEqual(nested[0]['status'],'other_attempt_active')
        self.assert_closed(nested[0])
    def test_cancel_timeout_and_unknown_exit_stay_terminal(self):
        for mode,status in (('cancel','stopped_interrupted'),('timeout','stopped_error'),('never_exits','stopped_error')):
            with self.subTest(mode=mode):
                self.reset();self.parent.mode=mode;result=self.run_one()
                self.assertEqual(result['status'],status);self.assert_closed(result)
                self.assertEqual(sum(c[0]=='terminate' for c in self.parent.calls),1)
                self.assertIn(('wait',2.0),self.parent.calls)
                self.assertEqual(result['post_context_status'],'same')
                if mode=='never_exits':self.assertTrue(result['owned_exit_unconfirmed'])
    def test_unknown_identity_never_terminates_or_attributes(self):
        self.parent.mode='identity_unknown';result=self.run_one()
        self.assertEqual(result['diagnostics_status'],'untrusted_child');self.assertTrue(result['owned_exit_unconfirmed'])
        self.assertNotIn('terminate',[c[0] for c in self.parent.calls]);self.assert_closed(result)
    def test_untrusted_exit_lists_raw_files_without_attributing_them(self):
        self.parent.mode='identity_unknown';result=self.run_one()
        inventory=result.get('raw_artifact_inventory_unattributed')
        self.assertIsInstance(inventory,dict);self.assertEqual(set(inventory),FIVE_FILES)
        self.assertTrue(all(row['status']=='present' and len(row['sha256'])==64 for row in inventory.values()))
        self.assertNotIn('diagnostics_summary',result)
    def test_unexpected_exit_cannot_be_rescued_by_valid_artifacts(self):
        for code in (0,1,True):
            self.reset();self.parent.exit_code=code;result=self.run_one()
            self.assertEqual(result['status'],'stopped_error');self.assertEqual(result['diagnostics_status'],'validated');self.assert_closed(result)
    def test_payload_promotion_rejected(self):
        for filename,path in (('result.json',('automatic_paste_allowed',)),('capability.json',('permissions','automatic_paste_allowed'))):
            self.reset()
            def change(attempt,proof):
                file=attempt/filename;body=p.read_json(file);obj=body
                for key in path[:-1]:obj=obj[key]
                obj[path[-1]]=True;file.write_text(json.dumps(body),encoding='utf-8')
            self.parent.change=change;result=self.run_one()
            self.assertEqual(result['diagnostics_status'],'invalid');self.assert_closed(result)
    def test_changed_context_and_release_failures_block_completion(self):
        self.parent.post['hwnd']=999;result=self.run_one()
        self.assertEqual(result['status'],'stopped_post_context')
        for method,status in (('release_target','stopped_target_cleanup'),('release_child','stopped_child_cleanup')):
            self.reset()
            with patch.object(self.parent,method,side_effect=OSError('fake release')):result=self.run_one()
            self.assertEqual(result['status'],status);self.assert_closed(result)
    def test_cancel_during_preparation_never_launches(self):
        def cancel():raise KeyboardInterrupt()
        self.parent.hook=cancel;result=self.run_one()
        self.assertEqual(result['status'],'stopped_interrupted');self.assertNotIn('spawn',[c[0] for c in self.parent.calls])
    def test_deadline_includes_spawn_and_clock_reversal_rejects(self):
        original=self.parent.spawn
        def slow(attempt,proof):
            child=original(attempt,proof);self.parent.clock+=5000;return child
        self.parent.spawn=slow;result=self.run_one()
        self.assertEqual(result['failure_stage'],'child_identity');self.assert_closed(result)
        self.reset();original=self.parent.spawn
        def reversed_clock(attempt,proof):
            child=original(attempt,proof);self.parent.clock-=1;return child
        self.parent.spawn=reversed_clock;self.assertEqual(self.run_one()['status'],'stopped_error')
    def test_hashes_checked_before_consumer_execution(self):
        real=Path.read_bytes
        for filename in p.BUNDLE_FILES:
            with self.subTest(filename=filename):
                def changed(path):return b'changed' if path==p.ROOT/filename else real(path)
                with patch.object(Path,'read_bytes',changed):
                    with self.assertRaisesRegex(ValueError,'bundle_drift'):p.validate_bundle()
    def test_scope_manifest_rejects_unscoped_live_or_hidden_dependency(self):
        body=p.read_json(p.ROOT/'BUNDLE.json')
        for alteration in ('mode_live','authorization_true','authorization_numeric','missing','version','old_field_batch'):
            changed=copy.deepcopy(body)
            if alteration=='mode_live':changed['mode']='live'
            elif alteration=='authorization_true':changed['native_execution_authorized']=True
            elif alteration=='authorization_numeric':changed['native_execution_authorized']=0
            elif alteration=='missing':changed['files'].pop(next(iter(changed['files'])))
            elif alteration=='old_field_batch':
                changed.update(scope='rawinput-capability-field-v4',round_id='c7a0df74-1549-4301-82c0-3a8c7f3ecfeb',
                               mode='user_approved_single_diagnostic',native_execution_authorized=True)
            else:changed['schema_version']=True
            with self.subTest(alteration=alteration):
                with patch.object(p,'read_json',return_value=changed),self.assertRaises(ValueError):p.validate_bundle()
    def test_old_field_bundle_cannot_enable_this_offline_copy(self):
        for fields in ({'scope':'rawinput-capability-field-v4','round_id':'c7a0df74-1549-4301-82c0-3a8c7f3ecfeb',
                        'mode':'user_approved_single_diagnostic','native_execution_authorized':True},
                       {'native_execution_authorized':True},{'mode':'offline_only','native_execution_authorized':True}):
            with self.subTest(fields=fields):
                changed=p.read_json(p.ROOT/'BUNDLE.json');changed.update(fields)
                with patch.object(p,'read_json',return_value=changed),self.assertRaises(ValueError):p.validate_bundle()
    def test_default_and_live_cli_never_construct_a_native_adapter(self):
        with patch.object(p,'NativeParent',side_effect=AssertionError('native construction')):
            with patch.object(p.argparse.ArgumentParser,'parse_args',return_value=SimpleNamespace(live=False)):p.main()
            with patch.object(p.argparse.ArgumentParser,'parse_args',return_value=SimpleNamespace(live=True)),self.assertRaises(SystemExit):p.main()
    def test_parser_boundary_is_raw_bytes(self):
        file=self.root/'file.json';file.parent.mkdir(parents=True)
        file.write_bytes(b'{}'+b' '*4094);self.assertEqual(p.read_json(file),{})
        file.write_bytes(b'{}'+b' '*4095)
        with self.assertRaises(ValueError):p.read_json(file)
        file.write_bytes(b'{"a":1,"a":1}')
        with self.assertRaises(ValueError):p.read_json(file)
    def test_parent_output_is_bounded_and_exclusive(self):
        file=self.root/'bounded.json'
        with self.assertRaisesRegex(ValueError,'output_too_large'):p.write_json(file,{'x':' '*4096})
        self.assertFalse(file.exists());p.write_json(file,{'safe':True});before=file.read_bytes()
        with self.assertRaises(FileExistsError):p.write_json(file,{'safe':False})
        self.assertEqual(file.read_bytes(),before)
    def test_cached_consumer_with_wrong_origin_rejected(self):
        attempt=self.root/'evidence';attempt.mkdir(parents=True);self.parent.spawn(attempt,self.proof)
        with patch.object(capability_assembly,'__file__',str(p.ROOT/'impostor.py')):
            with self.assertRaisesRegex(ValueError,'consumer_module_origin'):
                p.validate_native(attempt,self.proof,404,CHILD_CREATED)
        with patch.object(proof_reader,'__file__',str(p.ROOT/'impostor.py')):
            with self.assertRaisesRegex(ValueError,'consumer_module_origin'):
                p.validate_native(attempt,self.proof,404,CHILD_CREATED)
    def test_identity_rechecked_before_failure_termination(self):
        self.parent.mode='timeout_identity_changed';result=self.run_one()
        self.assertTrue(result['owned_exit_unconfirmed'])
        self.assertNotIn('terminate',[c[0] for c in self.parent.calls])
        self.assertEqual(result['diagnostics_status'],'untrusted_child')
    def test_report_hashes_bind_consumer_consumed_and_final_disk(self):
        seen={};real=proof_reader.check_directory
        def spy(directory,**identity):
            facts=real(directory,**identity);seen['consumed']=facts.get('consumed_sha256');return facts
        with patch.object(proof_reader,'check_directory',side_effect=spy):
            result=self.run_one()
        self.assertEqual(result['status'],'diagnostic_evidence_complete')
        attempt=Path(result['attempt_dir'])
        report=p.read_json(attempt/'diagnostics-review.json')
        disk={name:hashlib.sha256((attempt/name).read_bytes()).hexdigest().upper() for name in p.REQUIRED}
        self.assertIsNotNone(seen.get('consumed'),
            'parent report must bind to the digests of the bytes the consumer validated')
        self.assertEqual(report['artifact_sha256'],seen['consumed'])
        self.assertEqual(report['artifact_sha256'],disk)
        self.assertNotIn('consumed_sha256',report['capability_summary'])
    def test_outer_interleaved_bytes_cannot_rebind_report_hashes(self):
        real=proof_reader.check_directory;events=[]
        def interleaved(directory,**identity):
            directory=Path(directory)
            saved={name:(directory/name).read_bytes() for name in p.REQUIRED}
            cap=json.loads(saved['capability.json'])
            cap['counters']['device_arrival']=2;cap['counters']['device_change_messages']=2
            proof=json.loads(saved['registration-proof.json'])
            proof['notifications']['capability_counts'][0]=2
            proof['notifications']['dispatch_counts']['observing'][0]=2
            try:
                for name,body in (('capability.json',cap),('registration-proof.json',proof)):
                    (directory/name).write_text(json.dumps(body),encoding='utf-8')
                facts=real(directory,**identity)
                events.append(facts['device_arrival'])
                return facts
            finally:
                for name,raw in saved.items():(directory/name).write_bytes(raw)
        with patch.object(proof_reader,'check_directory',side_effect=interleaved):
            result=self.run_one()
        self.assertTrue(events,'the outer hook must fire and run the real five-file consumer')
        self.assertEqual(events,[2,2])
        self.assertEqual(result['status'],'stopped_error',
            'A->B->A must refuse instead of completing with report digests detached from consumed facts')
        self.assert_closed(result)

if __name__=='__main__':unittest.main(verbosity=2)
