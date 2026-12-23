import copy
import hashlib
import json
from pathlib import Path
import subprocess
import unittest
import uuid
from unittest.mock import patch

import proof_reader
from protocol_v4 import capability_assembly, capability_reader, frozen_registration_reader

ROOT=Path(__file__).resolve().parent.parent
RUN='00000000-0000-4000-8000-000000000001'
IDENTITY=dict(expected_run_id=RUN,expected_child_pid=404,expected_child_created='134374000000000003')
NAMES=('begin','result','diagnostics','capability','proof')

class ProofTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.fixtures={}
        for name in ('normal','startup','subscribing','unknown','late','cleanup','draining','unknown-first','replacement','remove-failed','truncated'):
            data=json.loads(subprocess.check_output([str(ROOT/'build/test_registration_proof.green.exe'),'--fixture',name],encoding='utf-8'))
            assert data['synthetic_fixture'] is True
            cls.fixtures[name]=data
        (ROOT/'test-output').mkdir(exist_ok=True)

    def check(self, data=None, mutate=None, identity=None, omit_proof=False):
        directory=ROOT/'test-output'/uuid.uuid4().hex
        directory.mkdir()
        for key in NAMES:
            if omit_proof and key=='proof':continue
            name='registration-proof.json' if key=='proof' else key+'.json'
            (directory/name).write_bytes(json.dumps((data or self.fixtures['normal'])[key],separators=(',',':')).encode())
        if mutate:mutate(directory)
        return proof_reader.check_directory(directory,**(identity or IDENTITY))

    def test_valid_diagnostic_is_bound_and_grants_nothing(self):
        value=self.check()
        self.assertTrue(value['identity_bound'])
        self.assertFalse(value['automatic_paste_allowed'])
        self.assertFalse(value['registration_verified'])
        self.assertTrue(value['veto_latched'])
        self.assertTrue(value['entry_shape_recomputed'])

    def test_dispatch_phases_keep_origin_unknown_and_veto(self):
        for scenario,phase in (('normal','observing'),('startup','startup'),('subscribing','subscribing'),('cleanup','cleanup'),('draining','draining'),('late','observing')):
            with self.subTest(scenario=scenario):
                fixture=self.fixtures[scenario]
                self.assertEqual(fixture['proof']['notifications']['dispatch_counts'][phase],[1,0,0])
                self.assertEqual(fixture['proof']['notifications']['origin_phase'],'unknown')
                self.assertTrue(fixture['proof']['state']['veto_latched'])
                self.assertFalse(fixture['proof']['state']['automatic_paste_allowed'])
                if scenario in ('startup','subscribing'):
                    code='result_cleanup_claim' if scenario=='startup' else 'result_reason_contradiction'
                    with self.assertRaisesRegex(ValueError,code):self.check(fixture)
                else:
                    value=self.check(fixture)
                    self.assertTrue(value['veto_latched'])
                    self.assertFalse(value['automatic_paste_allowed'])

    def test_unknown_is_fatal_and_first_reason_survives(self):
        for scenario in ('unknown','unknown-first'):
            data=self.fixtures[scenario]
            self.assertEqual(data['capability']['termination'],dict(code='unknown_notification',fatal=True))
            self.assertEqual(data['proof']['notifications']['dispatch_counts']['observing'],[0,0,1])
            self.assertFalse(self.check(data)['automatic_paste_allowed'])

    def test_replaced_registration_and_failed_remove_remain_unaccepted(self):
        replacement=self.fixtures['replacement']
        self.assertFalse(replacement['diagnostics']['removal']['attempted'])
        self.assertEqual(replacement['proof']['snapshots'][2]['entries'][0][3],'9999')
        failed=self.fixtures['remove-failed']
        self.assertTrue(failed['diagnostics']['removal']['attempted'])
        self.assertFalse(failed['diagnostics']['removal']['succeeded'])
        self.assertFalse(failed['proof']['cleanup']['removal_confirmed'])
        for data in (replacement,failed):
            with self.assertRaisesRegex(ValueError,'diagnostic_not_applicable'):
                self.check(data)

    def test_truncated_snapshot_cannot_reconstruct_entry_shape(self):
        data=self.fixtures['truncated']
        self.assertFalse(data['proof']['snapshots'][1]['complete'])
        self.assertEqual(data['proof']['snapshots'][1]['total'],6)
        self.assertEqual(len(data['proof']['snapshots'][1]['entries']),4)
        with self.assertRaisesRegex(ValueError,'proof_entry_shape_unproven'):
            self.check(data)

    def test_proof_4kib_and_duplicate_key_boundaries(self):
        def pad(size):
            def mutate(directory):
                path=directory/'registration-proof.json';raw=path.read_bytes();self.assertLess(len(raw),size)
                path.write_bytes(raw+b' '*(size-len(raw)))
            return mutate
        self.check(mutate=pad(4096))
        with self.assertRaisesRegex(ValueError,'sidecar_too_large'):self.check(mutate=pad(4097))
        def duplicate(directory):
            path=directory/'registration-proof.json';path.write_bytes(b'{"schema_version":0,'+path.read_bytes()[1:])
        with self.assertRaisesRegex(ValueError,'duplicate_json_key'):self.check(mutate=duplicate)

    def test_missing_proof_rejected_and_old_consumer_still_diagnostic_only(self):
        def old_consumer(directory):
            old=capability_assembly.check_directory(directory,**IDENTITY)
            self.assertFalse(old['automatic_paste_allowed'])
        with self.assertRaisesRegex(ValueError,'proof_missing'):self.check(mutate=old_consumer,omit_proof=True)

    def test_version_and_protocol_cross_rejection(self):
        for bad in (True,0,2):
            data=copy.deepcopy(self.fixtures['normal']);data['proof']['schema_version']=bad
            with self.subTest(bad=bad),self.assertRaisesRegex(ValueError,'proof_version'):self.check(data)
        for reader in (capability_reader,frozen_registration_reader):
            with self.assertRaisesRegex(ValueError,'top_shape'):reader.validate(self.fixtures['normal']['proof'],RUN)
        data=copy.deepcopy(self.fixtures['normal']);data['proof']=data['capability']
        with self.assertRaisesRegex(ValueError,'proof_shape'):self.check(data)

    def test_identity_binding_and_noncanonical_creation(self):
        for key,bad in (('run_id','00000000-0000-4000-8000-000000000002'),('child_pid',405),('child_created','134374000000000004'),('child_created','0134374000000000003')):
            data=copy.deepcopy(self.fixtures['normal']);data['proof'][key]=bad
            with self.subTest(key=key,bad=bad),self.assertRaisesRegex(ValueError,'proof_identity'):self.check(data)
        for key in IDENTITY:
            identity=dict(IDENTITY);identity[key]=None
            with self.subTest(missing=key),self.assertRaisesRegex(ValueError,'proof_expected_identity'):self.check(identity=identity)

    def test_mutated_request_snapshot_permissions_cleanup_and_counts_refused(self):
        mutations=[('request',lambda p:p['request'].__setitem__(2,256),'proof_request'),
                   ('target',lambda p:p['snapshots'][1]['entries'][0].__setitem__(3,'9999'),'proof_entry_shape_unproven'),
                   ('total',lambda p:p['snapshots'][1].__setitem__('total',2),'proof_snapshot_count'),
                   ('registration',lambda p:p['state'].__setitem__('registration_verified',True),'proof_state'),
                   ('paste',lambda p:p['state'].__setitem__('automatic_paste_allowed',True),'proof_state'),
                   ('veto',lambda p:p['state'].__setitem__('veto_latched',False),'proof_state'),
                   ('cleanup',lambda p:p['cleanup'].__setitem__('window_destroyed',True),'proof_cleanup'),
                   ('counts',lambda p:p['notifications']['capability_counts'].__setitem__(0,0),'proof_notification_counts'),
                   ('origin',lambda p:p['notifications'].__setitem__('origin_phase','startup'),'proof_origin')]
        for name,mutate,code in mutations:
            data=copy.deepcopy(self.fixtures['normal']);mutate(data['proof'])
            with self.subTest(name=name),self.assertRaisesRegex(ValueError,code):self.check(data)

    def test_four_frozen_files_keep_size_duplicate_version_and_identity_boundaries(self):
        for name in capability_assembly.REQUIRED:
            for size in (4096,4097):
                def pad(directory):
                    path=directory/name;raw=path.read_bytes();path.write_bytes(raw+b' '*(size-len(raw)))
                with self.subTest(name=name,size=size):
                    if size==4096:self.check(mutate=pad)
                    else:
                        with self.assertRaisesRegex(ValueError,'sidecar_too_large'):self.check(mutate=pad)
            def duplicate(directory):
                path=directory/name;path.write_bytes(b'{"schema_version":0,'+path.read_bytes()[1:])
            with self.subTest(name=name,mutation='duplicate'),self.assertRaisesRegex(ValueError,'duplicate_json_key'):
                self.check(mutate=duplicate)
            def version(directory):
                path=directory/name;data=json.loads(path.read_bytes());data['schema_version']=99;path.write_text(json.dumps(data),encoding='utf-8')
            code='begin_scope' if name=='begin.json' else 'result_scope' if name=='result.json' else 'schema_version'
            with self.subTest(name=name,mutation='version'),self.assertRaisesRegex(ValueError,code):self.check(mutate=version)
            def identity(directory):
                path=directory/name;data=json.loads(path.read_bytes());data['run_id']='00000000-0000-4000-8000-000000000002';path.write_text(json.dumps(data),encoding='utf-8')
            with self.subTest(name=name,mutation='identity'),self.assertRaisesRegex(ValueError,'run_id_mismatch'):
                self.check(mutate=identity)

    def test_notification_accounting_cannot_drop_dispatch_or_invent_capability(self):
        data=copy.deepcopy(self.fixtures['normal']);data['proof']['notifications']['dispatch_counts']['observing']=[0,0,0]
        with self.assertRaisesRegex(ValueError,'proof_notification_bound'):self.check(data)
        data=copy.deepcopy(self.fixtures['normal']);data['proof']['notifications']['dispatch_counts']['observing']=[True,0,0]
        with self.assertRaisesRegex(ValueError,'proof_notification_type'):self.check(data)

    def test_artifact_drift_after_base_validation_is_rejected(self):
        original=proof_reader.validate;holder={}
        def locate(directory):holder['path']=directory/'registration-proof.json'
        def drift(*values):
            detail=original(*values)
            path=holder['path'];path.write_bytes(path.read_bytes()+b' ')
            return detail
        with patch.object(proof_reader,'validate',side_effect=drift):
            with self.assertRaisesRegex(ValueError,'proof_artifact_drift'):self.check(mutate=locate)

    def test_snapshot_bool_flags_and_noncanonical_handles_rejected(self):
        for index,bad in ((0,True),(1,65536),(2,True),(3,'02001'),(3,'18446744073709551616')):
            data=copy.deepcopy(self.fixtures['normal']);data['proof']['snapshots'][1]['entries'][0][index]=bad
            with self.subTest(index=index,bad=bad),self.assertRaisesRegex(ValueError,'proof_snapshot_entries'):self.check(data)

    def test_r1_phase_ledger_must_be_conserved(self):
        for fault in ('extra-unknown','extra-arrival','relabeled-startup'):
            data=copy.deepcopy(self.fixtures['normal']);counts=data['proof']['notifications']['dispatch_counts']
            if fault=='extra-unknown':counts['observing'][2]=1
            elif fault=='extra-arrival':counts['observing'][0]=2
            else:counts['observing']=[0,0,0];counts['startup']=[1,0,0]
            with self.subTest(fault=fault),self.assertRaisesRegex(ValueError,'proof_notification_accounting'):
                self.check(data)

    def test_r2_interleaved_read_restore_cannot_mix_facts(self):
        holder={};events=[]
        original_read=proof_reader.read_files
        original_cross=capability_assembly.check_cross_facts
        def locate(directory):holder['path']=directory/'capability.json'
        def interleave(directory):
            values,hashes=original_read(directory)
            if not events:
                path=holder['path'];holder['frame_a']=path.read_bytes()
                frame_b=json.loads(holder['frame_a']);frame_b['counters'].update(device_arrival=2,device_change_messages=2)
                path.write_text(json.dumps(frame_b),encoding='utf-8');events.append('B-written-after-first-read')
            return values,hashes
        def restore(result,diagnostics,cap):
            try:return original_cross(result,diagnostics,cap)
            finally:holder['path'].write_bytes(holder['frame_a']);events.append('A-restored-during-semantic-check')
        with patch.object(proof_reader,'read_files',side_effect=interleave),patch.object(capability_assembly,'check_cross_facts',side_effect=restore):
            facts=self.check(mutate=locate)
        self.assertEqual(events,['B-written-after-first-read','A-restored-during-semantic-check'])
        self.assertEqual(facts['device_arrival'],facts['notification_dispatch_totals'][0])
        self.assertEqual(facts['device_arrival'],1)
        self.assertFalse(facts['automatic_paste_allowed']);self.assertTrue(facts['veto_latched'])

    def test_consumed_digests_bind_first_read_bytes(self):
        directory=ROOT/'test-output'/uuid.uuid4().hex
        directory.mkdir()
        written={}
        for key in NAMES:
            name='registration-proof.json' if key=='proof' else key+'.json'
            raw=json.dumps(self.fixtures['normal'][key],separators=(',',':')).encode()
            (directory/name).write_bytes(raw);written[name]=raw
        value=proof_reader.check_directory(directory,**IDENTITY)
        digests=value.get('consumed_sha256')
        self.assertIsNotNone(digests,'consumer must expose digests of the bytes that produced the facts')
        self.assertEqual(set(digests),set(written))
        for name,raw in written.items():
            self.assertEqual(digests[name],hashlib.sha256(raw).hexdigest().upper(),name)

if __name__=='__main__':unittest.main()
