"""Synthetic five-file fixture builder for offline fake-dependency tests.

All cases come from the fake-API test executables (no live entry, no probe run): the eleven
producer cases from test_registration_proof.green.exe --fixture, plus two refusal cases whose
four files come from test_runtime.green.exe --emit-fixture and whose registration-proof.json is
synthesized here from those four values. Every case is synthetic test input, never field evidence,
a ready proof, or a reusable authorization.
"""
import json
from pathlib import Path
import subprocess

from protocol_v4 import frozen_registration_reader as diagnostics_reader

ROOT=Path(__file__).resolve().parent.parent
PRODUCER_CASES=('normal','startup','subscribing','unknown','late','cleanup','draining',
                'unknown-first','replacement','remove-failed','truncated')
SYNTHETIC_PROOF_CASES=('not-entered','unknown-flags')
RUN='00000000-0000-4000-8000-000000000001'
WINDOW='2001'
PHASES=('startup','subscribing','post_registration','observing','cleanup','draining','unknown')
CLEANUP=('removal_confirmed','drain_completed','window_destroyed','class_released')
STATE=('registration_verified','veto_latched','coverage_validated','automatic_paste_allowed','ime_judgement')
_cache=None


def synthetic_proof(four):
    """Shape-valid registration proof derived from one four-file refusal fixture."""
    begin,result,diagnostics,capability=four['begin'],four['result'],four['diagnostics'],four['capability']
    assert capability['mode']=='not_entered'
    request=None if not diagnostics['registration']['attempted'] else [1,6,diagnostics['expected_keyboard_flags'],WINDOW]
    snapshots=[]
    for stage in diagnostics['stages']:
        detail=stage['detail']
        if detail=='no_registrations':total=0
        elif detail in diagnostics_reader.ENTRY_DETAILS:total=stage['fetch_return']
        else:total=None
        retained=0 if total is None else min(total,4)
        target='9999' if 'target_mismatch' in detail else WINDOW
        flags=stage['observed_keyboard_flags']
        entries=[[1,6,0 if flags is None else flags,target] for _ in range(retained)]
        snapshots.append({'stage':stage['stage'],'attempted':stage['attempted'],
                          'complete':total is not None and total<=4,'total':total,'entries':entries})
    notifications={'origin_phase':'unknown','dispatch_counts':{phase:[0,0,0] for phase in PHASES},
                   'capability_counts':[capability['counters'][name] for name in
                                        ('device_arrival','device_removal','unknown_notifications')]}
    assert notifications['capability_counts']==[0,0,0]
    return {'schema_version':1,'scope':'rawinput-registration-proof-v1','run_id':begin['run_id'],
            'child_pid':begin['child_pid'],'child_created':begin['child_created'],'window':WINDOW,
            'request':request,'snapshots':snapshots,'notifications':notifications,
            'state':{name:result[name] for name in STATE},'cleanup':{name:result[name] for name in CLEANUP}}


def cases():
    global _cache
    if _cache is not None:return _cache
    built={}
    producer=str(ROOT/'build/test_registration_proof.green.exe')
    for name in PRODUCER_CASES:
        data=json.loads(subprocess.check_output([producer,'--fixture',name],encoding='utf-8'))
        assert data['synthetic_fixture'] is True and set(data)=={'synthetic_fixture','begin','result','diagnostics','capability','proof'}
        built[name]=data
    runtime=str(ROOT/'build/test_runtime.green.exe')
    for name in SYNTHETIC_PROOF_CASES:
        data=json.loads(subprocess.check_output([runtime,'--emit-fixture',name,RUN],encoding='utf-8'))
        assert data['synthetic_fixture'] is True and set(data)=={'synthetic_fixture','begin','result','diagnostics','capability'}
        data['proof']=synthetic_proof(data)
        built[name]=data
    _cache=built
    return built


FILE_NAMES={'begin':'begin.json','result':'result.json','diagnostics':'diagnostics.json',
            'capability':'capability.json','proof':'registration-proof.json'}


def rewritten(case,run_id):
    """Return the five fixture objects keyed by file name with run_id rebound across every artifact."""
    data=cases()[case]
    out={}
    for key,name in FILE_NAMES.items():
        value=json.loads(json.dumps(data[key]))
        value['run_id']=run_id
        out[name]=value
    return out
