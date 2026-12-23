"""V4 capability supervisor (synthetic offline bundle); fake adapters exercise the shared path.

All parent facts come from the repaired five-file consumer (proof_reader.check_directory), which
validates begin/result/diagnostics/capability/registration-proof.json against one read set.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import time
import uuid

ROOT=Path(__file__).resolve().parent
OWNER='synthetic-offline-parent-fake-only'
SCOPE='rawinput-header-v1'
PARENT_SCOPE='synthetic-parent-integration-offline-v1'
READY_SCOPE=PARENT_SCOPE
ROUND_ID='b6d2f4a8-3c51-4e2a-9f7d-1a8c0e5b3d42'
CASES=('idle',)
REQUIRED=('begin.json','result.json','diagnostics.json','capability.json','registration-proof.json')
BUNDLE_FILES=('supervise.py','process_adapter.py','win32_queries.py','native_wiring.py','proof_reader.py',
              'protocol_v4/__init__.py','protocol_v4/capability_reader.py','protocol_v4/capability_assembly.py',
              'protocol_v4/frozen_registration_reader.py')

def validate_bundle():
    bundle=read_json(ROOT/'BUNDLE.json')
    if type(bundle) is not dict or set(bundle)!={'schema_version','scope','round_id','mode','native_execution_authorized','files'}:
        raise ValueError('bundle_shape')
    if (type(bundle['schema_version']) is not int or bundle['schema_version']!=1 or bundle['scope']!=PARENT_SCOPE
        or bundle['round_id']!=ROUND_ID or bundle['mode']!='synthetic_offline_fake_dependencies'
        or bundle['native_execution_authorized'] is not False):
        raise ValueError('bundle_scope')
    rows=bundle['files']
    if type(rows) is not dict or set(rows)!=set(BUNDLE_FILES):raise ValueError('bundle_inventory')
    for name,digest in rows.items():
        if (ROOT/name).is_symlink():raise ValueError('bundle_file')
        path=contained(ROOT,ROOT/name)
        if path.is_symlink() or type(digest) is not str or len(digest)!=64:raise ValueError('bundle_file')
        if hashlib.sha256(path.read_bytes()).hexdigest().upper()!=digest:raise ValueError('bundle_drift')
    return {'scope':PARENT_SCOPE,'round_id':ROUND_ID,'mode':'synthetic_offline_fake_dependencies',
            'files_verified':len(rows),'native_execution_authorized':False,'native_input_queries':0,'children_started':0}

def check_prior_round(next_case):
    if next_case!='idle':return 'diagnostic_idle_only'
    try:validate_bundle()
    except Exception:return 'offline_bundle_unverified'
    return None

PROOF_KEYS={'schema_version','proof_id','case','target_pid','target_created','received_at_utc',
            'operator_session_id','user_ready_message','scope','round_id'}
RESULT_KEYS={'schema_version','scope','run_id','generation','observation_status','registration_verified',
             'raw_messages','keyboard_packets','epoch','foreground_cleanups','observation_ms','veto_latched',
             'reason','removal_confirmed','drain_completed','window_destroyed','class_released',
             'coverage_validated','automatic_paste_allowed','ime_judgement'}

def contained(root,path):
    root,path=Path(root).resolve(),Path(path).resolve()
    if root==path or root not in path.parents:raise ValueError('path_outside_owned_root')
    return path

def unique_pairs(pairs):
    value={}
    for key,item in pairs:
        if key in value:raise ValueError('duplicate_json_key')
        value[key]=item
    return value

def read_json(path,limit=4096):
    path=Path(path)
    if path.is_symlink():raise ValueError('evidence_link')
    with path.open('rb') as stream:data=stream.read(limit+1)
    if len(data)>limit:raise ValueError('evidence_too_large')
    return json.loads(data.decode('utf-8-sig'),object_pairs_hook=unique_pairs)

def write_json(path,value):
    path=Path(path);body=json.dumps(value,ensure_ascii=False,indent=2)
    if len(body.encode('utf-8'))>4096:raise ValueError('output_too_large')
    path.parent.mkdir(parents=True,exist_ok=True)
    with path.open('x',encoding='utf-8') as stream:stream.write(body)

def canonical_creation(value):
    return (type(value) is str and value.isascii() and value.isdecimal()
            and str(int(value))==value and 0<int(value)<2**64)

def check_proof(proof,now):
    if type(proof) is not dict or set(proof)!=PROOF_KEYS:raise ValueError('proof_shape')
    if type(proof['schema_version']) is not int or proof['schema_version']!=1:raise ValueError('proof_version')
    if proof['round_id']!=ROUND_ID or proof['case']!='idle':raise ValueError('diagnostic_round_or_case')
    identifier=str(uuid.UUID(proof['proof_id']))
    if uuid.UUID(identifier).version!=4:raise ValueError('proof_identity')
    if identifier!=proof['proof_id'] or proof['case'] not in CASES:raise ValueError('proof_identity')
    if type(proof['target_pid']) is not int or not 0<proof['target_pid']<2**32:raise ValueError('proof_pid')
    if not canonical_creation(proof['target_created']):raise ValueError('proof_creation')
    if (proof['operator_session_id']!=OWNER or proof['scope']!=READY_SCOPE
            or proof['user_ready_message']!='synthetic-ready'):raise ValueError('proof_attestation')
    received=datetime.fromisoformat(proof['received_at_utc'].replace('Z','+00:00'))
    if received.utcoffset() is None or received.utcoffset().total_seconds()!=0:raise ValueError('proof_timezone')
    if not 0<=(now-received).total_seconds()<=60:raise ValueError('proof_stale_or_future')
    return identifier

def anchor_ok(anchor,proof):
    return (anchor.get('alive') is True and type(anchor.get('pid')) is int
            and anchor['pid']==proof['target_pid'] and str(anchor.get('created'))==proof['target_created']
            and type(anchor.get('hwnd')) is int and anchor['hwnd']>0
            and type(anchor.get('thread')) is int and anchor['thread']>0)

def validate_begin(attempt,proof,pid,created):
    begin=read_json(attempt/'begin.json')
    if type(begin) is not dict or set(begin)!={'schema_version','scope','run_id','child_pid','child_created'}:raise ValueError('begin_shape')
    if (type(begin['schema_version']) is not int or begin['schema_version']!=1 or begin['scope']!=SCOPE
            or begin['run_id']!=proof['proof_id'] or type(begin['child_pid']) is not int
            or begin['child_pid']!=pid or begin['child_created']!=created):raise ValueError('begin_identity')

def artifact_hashes(attempt):
    hashes={}
    for name in REQUIRED:
        if (attempt/name).is_symlink():raise ValueError('evidence_link')
        path=contained(attempt,attempt/name)
        if path.is_symlink():raise ValueError('evidence_link')
        with path.open('rb') as stream:data=stream.read(4097)
        if len(data)>4096:raise ValueError('evidence_too_large')
        hashes[name]=hashlib.sha256(data).hexdigest().upper()
    return hashes

def validate_native(attempt,proof,pid,created,expected_hashes=None):
    validate_bundle()  # Before importing any consumer code.
    before=artifact_hashes(attempt)
    import proof_reader
    from protocol_v4 import capability_assembly as assembly
    if Path(proof_reader.__file__).resolve()!=(ROOT/'proof_reader.py').resolve():raise ValueError('consumer_module_origin')
    for module,name in ((assembly,'capability_assembly.py'),(assembly.capability_reader,'capability_reader.py'),
                        (assembly.frozen_registration_reader,'frozen_registration_reader.py')):
        if Path(module.__file__).resolve()!=(ROOT/'protocol_v4'/name).resolve():raise ValueError('consumer_module_origin')
    value=proof_reader.check_directory(attempt,expected_run_id=proof['proof_id'],
                                       expected_child_pid=pid,expected_child_created=created)
    consumed=value.pop('consumed_sha256')
    after=artifact_hashes(attempt)
    if before!=after or consumed!=before or (expected_hashes is not None and after!=expected_hashes):raise ValueError('artifact_drift')
    if value['identity_bound'] is not True:raise ValueError('unbound_artifacts')
    value['_artifact_sha256']=consumed
    return value

def context_metadata(raw):
    if type(raw) is not dict:raise ValueError('context_shape')
    keys=('pid','created','hwnd','thread','alive')
    value={key:raw[key] for key in keys}
    for key,limit in (('pid',2**32),('thread',2**32),('hwnd',2**64)):
        if type(value[key]) is not int or not 0<=value[key]<limit:raise ValueError('context_metadata_type')
    if type(value['alive']) is not bool or type(value['created']) not in (int,str):raise ValueError('context_identity_type')
    value['created']=str(value['created'])
    if not canonical_creation(value['created']):raise ValueError('context_creation')
    return value

def review_diagnostics(attempt,proof,pid,created,expected_hashes=None):
    facts=validate_native(attempt,proof,pid,created,expected_hashes)
    hashes=facts.pop('_artifact_sha256')
    if artifact_hashes(attempt)!=hashes:raise ValueError('artifact_drift')
    from protocol_v4 import capability_reader
    facts['diagnostic_fatal']=capability_reader.TERMINATION_CODES[facts['termination']]
    reviewed={'schema_version':3,'scope':PARENT_SCOPE,'run_id':proof['proof_id'],'child_pid':pid,
              'child_created':created,'artifact_sha256':hashes,'capability_summary':facts}
    write_json(attempt/'diagnostics-review.json',reviewed)
    return facts

def unattributed_inventory(attempt):
    inventory={}
    for name in REQUIRED:
        try:
            raw=attempt/name
            if raw.is_symlink():inventory[name]={'status':'linked'};continue
            path=contained(attempt,raw)
            with path.open('rb') as stream:data=stream.read(4097)
            inventory[name]=({'status':'oversized'} if len(data)>4096 else
                             {'status':'present','sha256':hashlib.sha256(data).hexdigest().upper()})
        except FileNotFoundError:inventory[name]={'status':'missing'}
        except Exception:inventory[name]={'status':'unreadable'}
    return inventory

def round_gate(root,next_case):
    if next_case!='idle':return 'diagnostic_idle_only'
    for name in ('claims','attempts'):
        path=contained(root,root/name)
        if path.exists():
            if not path.is_dir() or path.is_symlink():return 'diagnostic_journal_unknown'
            if any(path.iterdir()):return 'diagnostic_round_consumed'
    return None


def closed_summary(status):
    return {'status':status,'automatic_paste_allowed':False,'ime_judgement':'none',
            'human_phase':'pending','automatic_retry':False,'post_context_status':'not_observed',
            'diagnostics_status':'not_started','valid_idle_samples':0,'observation_accepted':False,
            'registration_verified':False,'coverage_validated':False,'veto_latched':True}

def run_attempt(adapter,proof,root,bundle_check=validate_bundle):
    import msvcrt
    root=contained(ROOT,root);root.mkdir(parents=True,exist_ok=True)
    with contained(root,root/'active.lock').open('a+b') as lock:
        if lock.seek(0,2)==0:lock.write(b'0');lock.flush()
        lock.seek(0)
        try:msvcrt.locking(lock.fileno(),msvcrt.LK_NBLCK,1)
        except OSError:return closed_summary('other_attempt_active')
        return _run_owned(adapter,proof,root,bundle_check)

def _run_owned(adapter,proof,root,bundle_check):
    summary=closed_summary('not_started')
    attempt=None;target=None;target_verified=False;parent=None;child=None;creation=None
    exit_confirmed=False;child_identity_confirmed=False;launch_entered=False;artifacts_valid=False;validated_hashes=None;stage='proof'
    try:
        identifier=check_proof(proof,adapter.now_utc())
        stage='prior_round'
        blocked=check_prior_round(proof['case'])
        if blocked:summary['status']='blocked_prior_round_'+blocked;return summary
        blocked=round_gate(root,proof['case'])
        if blocked:summary['status']='blocked_'+blocked;return summary
        stage='bundle';bundle_check()
        try:write_json(contained(root,root/'claims'/(identifier+'.json')),{'proof_id':identifier,'consumed':True})
        except FileExistsError:summary['status']='readiness_already_consumed';return summary
        attempt=contained(root,root/'attempts'/identifier);attempt.mkdir(parents=True)
        summary.update({'attempt_dir':str(attempt),'proof_id':identifier,'case':proof['case']})
        stage='target_identity';target=adapter.get_target(proof['target_pid'])
        if target['alive'] is not True or target['pid']!=proof['target_pid'] or str(target['created'])!=proof['target_created']:
            raise ValueError('target_identity')
        target_verified=True;stage='preparation'
        write_json(attempt/'intent.json',{'parent_delay_ms':8000,'child_deadline_ms':5000,'child_delay_ms':0,'case':proof['case']})
        adapter.announce(proof['case']);before=adapter.monotonic_ms();adapter.delay_ms(8000)
        elapsed=adapter.monotonic_ms()-before;summary['parent_delay_ms']=elapsed
        if elapsed<8000:raise ValueError('preparation_short_or_reversed')
        check_proof(proof,adapter.now_utc());stage='pre_context'
        parent=context_metadata(adapter.anchor(target))
        if not anchor_ok(parent,proof):raise ValueError('parent_context')
        write_json(attempt/'parent-anchor.json',parent);bundle_check()
        if check_prior_round(proof['case']):raise ValueError('prior_round_changed')
        write_json(attempt/'launch.json',{'scope':SCOPE,'run_id':identifier,'case':proof['case']})
        launch_entered=True;stage='spawn';launch_ms=adapter.monotonic_ms()
        child=adapter.spawn(attempt,proof)
        if type(child.pid) is not int or not 0<child.pid<2**32:raise ValueError('child_pid')
        write_json(attempt/'child-pid.json',{'pid':child.pid})
        stage='child_identity';observed_creation=str(adapter.created(child))
        if not canonical_creation(observed_creation):raise ValueError('child_creation')
        creation=observed_creation
        write_json(attempt/'child.json',{'pid':child.pid,'created':creation})
        elapsed=adapter.monotonic_ms()-launch_ms
        if not 0<=elapsed<5000:raise TimeoutError('child_deadline_or_clock')
        remaining=5000-elapsed
        if remaining<=0:raise TimeoutError('child_deadline')
        stage='child_wait';code=adapter.wait(child,remaining/1000);exit_confirmed=True
        if str(adapter.created(child))!=creation:raise ValueError('child_identity_changed')
        child_identity_confirmed=True
        write_json(attempt/'settled.json',{'owned_exit_confirmed':True,'pid':child.pid,'created':creation})
        stage='child_exit'
        if type(code) is not int:raise ValueError('child_exit_type')
        summary['child_exit_code']=code
        if not 0<=adapter.monotonic_ms()-launch_ms<=5000 or code!=2:raise ValueError('child_deadline_or_exit')
        bundle_check();stage='native_result'
        result=validate_native(attempt,proof,child.pid,creation)
        if result['observation_ms']>adapter.monotonic_ms()-launch_ms+1:raise ValueError('child_window_exceeds_parent_interval')
        artifacts_valid=True;validated_hashes=result['_artifact_sha256']
        summary.update({'status':'diagnostic_pending_final_checks','keyboard_packets':result['keyboard_packets'],
                        'observation_ms':result['observation_ms']})
    except BaseException as error:
        summary['status']='stopped_interrupted' if not isinstance(error,Exception) else 'stopped_error'
        summary['error_type']=type(error).__name__;summary['failure_stage']=stage
    finally:
        if launch_entered and child is not None and not exit_confirmed and creation is not None:
            try:
                if str(adapter.created(child))!=creation:raise ValueError('owned_identity_unknown')
                settlement_started=adapter.monotonic_ms()
                adapter.terminate_owned(child)
                adapter.wait(child,2.0)  # Failure-only exit confirmation; never extra valid observation.
                if not 0<=adapter.monotonic_ms()-settlement_started<=2000:raise TimeoutError('settlement_deadline')
                if str(adapter.created(child))!=creation:raise ValueError('owned_identity_unknown')
                exit_confirmed=True;child_identity_confirmed=True
                write_json(attempt/'settled.json',{'owned_exit_confirmed':True,'pid':child.pid,'created':creation})
            except BaseException:summary['owned_exit_unconfirmed']=True
        if launch_entered and child is not None and not (exit_confirmed and child_identity_confirmed):summary['owned_exit_unconfirmed']=True
        if launch_entered and child is None:
            summary['owned_exit_unconfirmed']=True;summary['diagnostics_status']='untrusted_child'
        if launch_entered and not (exit_confirmed and child_identity_confirmed):
            summary['raw_artifact_inventory_unattributed']=unattributed_inventory(attempt)
        if child is not None:
            if not (exit_confirmed and child_identity_confirmed):
                summary['diagnostics_status']='untrusted_child'
            else:
                try:
                    summary['diagnostics_summary']=review_diagnostics(attempt,proof,child.pid,creation,validated_hashes if artifacts_valid else None)
                    summary['diagnostics_status']='validated'
                except BaseException as error:
                    summary['diagnostics_status']='missing' if isinstance(error,FileNotFoundError) else 'invalid'
                    summary['diagnostics_error_type']=type(error).__name__
        if summary['status']=='diagnostic_pending_final_checks' and summary['diagnostics_status']!='validated':
            summary.update(status='stopped_diagnostics',failure_stage='diagnostics')
        if attempt is not None:
            post_record={'schema_version':1,'scope':PARENT_SCOPE,'run_id':proof['proof_id'],'anchor':None,
                         'comparison_to_pre':'not_observed','reason':'target_unverified',
                         'owned_child_exit_confirmed':exit_confirmed and child_identity_confirmed}
            if target_verified:
                try:
                    post=context_metadata(adapter.anchor(target));post_record['anchor']=post
                    if parent is None:
                        post_record.update(comparison_to_pre='not_compared',reason='no_pre_context')
                    else:
                        same=anchor_ok(post,proof) and all(post[k]==parent[k] for k in ('pid','created','hwnd','thread'))
                        post_record.update(comparison_to_pre='same' if same else 'changed',
                                           reason='none' if same else 'context_metadata_changed')
                except BaseException as error:
                    post_record.update(comparison_to_pre='unknown',reason='context_read_failed',error_type=type(error).__name__)
                    summary['post_context_error_type']=type(error).__name__
            summary['post_context_status']=post_record['comparison_to_pre']
            summary['parent_context_metadata_unchanged']=summary['post_context_status']=='same'
            try:write_json(attempt/'post-context.json',post_record)
            except BaseException as error:
                summary['post_context_status']='unknown';summary['parent_context_metadata_unchanged']=False
                summary['post_context_write_error_type']=type(error).__name__
            if summary['status']=='diagnostic_pending_final_checks' and summary['post_context_status']!='same':
                summary.update(status='stopped_post_context',failure_stage='post_context')
        if target is not None:
            try:adapter.release_target(target)
            except BaseException as error:
                summary['target_release_failed']=True;summary['target_release_error_type']=type(error).__name__
                if summary['status']=='diagnostic_pending_final_checks':summary['status']='stopped_target_cleanup'
        if child is not None:
            try:adapter.release_child(child)
            except BaseException as error:
                summary['child_release_failed']=True;summary['child_release_error_type']=type(error).__name__
                if summary['status']=='diagnostic_pending_final_checks':summary['status']='stopped_child_cleanup'
        if hasattr(adapter,'retained_resources'):
            try:
                retained=adapter.retained_resources()
                keys={'children','targets','unreturned_processes','streams','backend_handles'}
                if type(retained) is not dict or set(retained)!=keys or any(type(v) is not int or not 0<=v<=1024 for v in retained.values()):
                    raise ValueError('adapter_resource_metadata')
                summary['adapter_retained_resources']=retained
                if any(retained.values()) and summary['status']=='diagnostic_pending_final_checks':
                    summary.update(status='stopped_adapter_cleanup',failure_stage='adapter_cleanup')
            except BaseException as error:
                summary['adapter_resource_error_type']=type(error).__name__
                if summary['status']=='diagnostic_pending_final_checks':summary['status']='stopped_adapter_cleanup'
        if summary['status']=='diagnostic_pending_final_checks':
            facts=summary['diagnostics_summary']
            summary['status']=('diagnostic_refusal_recorded' if facts['mode']=='not_entered' else
                               'diagnostic_failure_recorded' if facts['diagnostic_fatal'] else 'diagnostic_evidence_complete')
        if attempt is not None:
            try:
                if launch_entered:
                    write_json(attempt/'FAILED.json',{'reason':'not_a_validated_observation','diagnostic_disposition':summary['status'],
                        'owned_exit_confirmed':exit_confirmed and child_identity_confirmed,'observation_accepted':False})
                write_json(attempt/'summary.json',summary)
            except BaseException as error:
                summary['journal_write_failed']=True;summary['journal_write_error_type']=type(error).__name__
                if summary['status'].startswith('diagnostic_'):
                    summary.update(status='stopped_journal',failure_stage='journal')
    return summary

class NativeParent:
    """This batch has no enabled live adapter. Fake adapters exercise the shared supervisor."""
    def __init__(self):raise RuntimeError('live_execution_not_authorized')

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--live',action='store_true')
    args=parser.parse_args()
    if args.live:parser.error('live_execution_not_authorized: offline integration only')
    print(json.dumps(validate_bundle()))

if __name__=='__main__':main()
