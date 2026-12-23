"""Strict five-file offline consumer. The additional receipt can only refuse evidence."""
import hashlib
import json
from pathlib import Path
import uuid

from protocol_v4 import capability_assembly as assembly
from protocol_v4 import capability_reader as capability
from protocol_v4 import frozen_registration_reader as diagnostics_reader

SCOPE='rawinput-registration-proof-v1'
PROOF='registration-proof.json'
PHASES=('startup','subscribing','post_registration','observing','cleanup','draining','unknown')
KEYS={'schema_version','scope','run_id','child_pid','child_created','window','request',
      'snapshots','notifications','state','cleanup'}
CLEANUP=('removal_confirmed','drain_completed','window_destroyed','class_released')
STATE=('registration_verified','veto_latched','coverage_validated','automatic_paste_allowed','ime_judgement')


def require(ok, code):
    if not ok:raise ValueError(code)


def integer(value, maximum=2**32-1):
    return type(value) is int and 0<=value<=maximum


def decimal(value, zero=False):
    return (type(value) is str and value.isascii() and value.isdecimal()
            and str(int(value))==value and (0 if zero else 1)<=int(value)<2**64)


def tuple_valid(value):
    return (type(value) is list and len(value)==4 and integer(value[0],65535)
            and integer(value[1],65535) and integer(value[2]) and decimal(value[3],zero=True))


def read_files(directory):
    directory=Path(directory)
    require(directory.is_dir() and not directory.is_symlink(),'proof_directory')
    values={};hashes={}
    for name in (*assembly.REQUIRED,PROOF):
        path=directory/name
        require(not path.is_symlink() and path.resolve().parent==directory.resolve(),'proof_link')
        require(path.is_file(),'proof_missing' if name==PROOF else 'artifact_missing_'+name.replace('.','_'))
        with path.open('rb') as stream:raw=stream.read(4097)
        require(len(raw)<=4096,'sidecar_too_large')
        values[name]=json.loads(raw.decode('utf-8-sig'),object_pairs_hook=capability.unique_pairs)
        hashes[name]=hashlib.sha256(raw).hexdigest().upper()
    return values,hashes


def expected_identity(run_id,pid,created):
    require(type(run_id) is str and type(pid) is int and 0<pid<2**32 and decimal(created),'proof_expected_identity')
    try:valid=str(uuid.UUID(run_id))==run_id and uuid.UUID(run_id).version==4
    except (ValueError,AttributeError):valid=False
    require(valid,'proof_expected_identity')


def validate(proof,begin,result,diagnostics,cap):
    require(type(proof) is dict and set(proof)==KEYS,'proof_shape')
    require(type(proof['schema_version']) is int and proof['schema_version']==1,'proof_version')
    require(proof['scope']==SCOPE,'proof_scope')
    require(type(proof['child_pid']) is int and decimal(proof['child_created'])
            and all(proof[key]==begin[key] for key in ('run_id','child_pid','child_created')),'proof_identity')
    require(decimal(proof['window']),'proof_window')
    request=proof['request']
    if diagnostics['registration']['attempted']:
        require(tuple_valid(request) and request==[1,6,diagnostics['expected_keyboard_flags'],proof['window']],'proof_request')
    else:require(request is None,'proof_request')

    snapshots=proof['snapshots']
    require(type(snapshots) is list and len(snapshots)==4,'proof_snapshots')
    for snapshot,stage in zip(snapshots,diagnostics['stages']):
        require(type(snapshot) is dict and set(snapshot)=={'stage','attempted','complete','total','entries'},'proof_snapshot_shape')
        require(snapshot['stage']==stage['stage'] and type(snapshot['attempted']) is bool
                and snapshot['attempted']==stage['attempted'],'proof_snapshot_stage')
        require(type(snapshot['complete']) is bool and type(snapshot['entries']) is list
                and all(tuple_valid(entry) for entry in snapshot['entries']),'proof_snapshot_entries')
        total=None
        if stage['detail']=='no_registrations':total=0
        elif stage['detail'] in diagnostics_reader.ENTRY_DETAILS:total=stage['fetch_return']
        require(snapshot['total'] is None if total is None else integer(snapshot['total'],64) and snapshot['total']==total,'proof_snapshot_count')
        retained=0 if total is None else min(total,4)
        require(len(snapshot['entries'])==retained and snapshot['complete']==(total is not None and total<=4),'proof_snapshot_complete')

    entry_shape=False
    if cap['mode']=='capability_only':
        post=snapshots[1];entries=post['entries'];window=proof['window']
        keyboards=[entry for entry in entries if entry[:2]==[1,6]]
        entry_shape=(post['complete'] and len(keyboards)==1 and keyboards[0][2:]==[0x100,window]
                     and all(not (entry[0]==1 and entry[1]==0 and entry[2]&0x20)
                             and not (entry[:2]!=[1,6] and entry[3]==window) for entry in entries))
        require(entry_shape and cap['entry_shape_verified'] is True,'proof_entry_shape_unproven')
        require(keyboards[0][2]==diagnostics['stages'][1]['observed_keyboard_flags'],'proof_snapshot_flags')

    notifications=proof['notifications']
    require(type(notifications) is dict and set(notifications)=={'origin_phase','dispatch_counts','capability_counts'},'proof_notifications')
    require(notifications['origin_phase']=='unknown','proof_origin')
    counts=notifications['dispatch_counts'];cap_counts=notifications['capability_counts']
    require(type(counts) is dict and set(counts)==set(PHASES),'proof_phases')
    for value in (*counts.values(),cap_counts):
        require(type(value) is list and len(value)==3 and all(integer(n) for n in value),'proof_notification_type')
    totals=[sum(value[i] for value in counts.values()) for i in range(3)]
    require(sum(totals)<=8192 and all(cap_counts[i]<=totals[i] for i in range(3)),'proof_notification_bound')
    require(cap_counts==[cap['counters'][name] for name in ('device_arrival','device_removal','unknown_notifications')],'proof_notification_counts')
    if cap['mode']=='capability_only':
        active=('post_registration','observing','cleanup','draining')
        accounted=[sum(counts[phase][i] for phase in active) for i in range(3)]
        require(all(not any(counts[phase]) for phase in PHASES if phase not in active)
                and accounted==cap_counts,'proof_notification_accounting')

    state=proof['state']
    require(type(state) is dict and set(state)==set(STATE)
            and all(type(state[key]) is bool and state[key] is result[key] for key in STATE if key!='ime_judgement')
            and state['ime_judgement']==result['ime_judgement']=='none','proof_state')
    cleanup=proof['cleanup']
    require(type(cleanup) is dict and set(cleanup)==set(CLEANUP)
            and all(type(cleanup[key]) is bool and cleanup[key] is result[key] for key in CLEANUP),'proof_cleanup')
    return dict(entry_shape_recomputed=entry_shape,origin_phase='unknown',notification_dispatch_totals=totals,
                veto_latched=state['veto_latched'],normal_cleanup_confirmed=all(cleanup.values()))


def check_directory(directory, *, expected_run_id, expected_child_pid, expected_child_created):
    expected_identity(expected_run_id,expected_child_pid,expected_child_created)
    root=Path(__file__).resolve().parent
    for module,name in ((assembly,'capability_assembly.py'),(capability,'capability_reader.py'),(diagnostics_reader,'frozen_registration_reader.py')):
        require(Path(module.__file__).resolve()==root/'protocol_v4'/name,'proof_consumer_origin')
    values,before=read_files(directory)
    facts=assembly.check_artifacts(*(values[name] for name in assembly.REQUIRED),expected_run_id=expected_run_id,
        expected_child_pid=expected_child_pid,expected_child_created=expected_child_created)
    detail=validate(values[PROOF],values['begin.json'],values['result.json'],values['diagnostics.json'],values['capability.json'])
    _,after=read_files(directory)
    require(before==after,'proof_artifact_drift')
    result=dict(facts,**detail)
    result['consumed_sha256']=before
    return result
