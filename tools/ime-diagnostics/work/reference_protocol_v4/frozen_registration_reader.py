"""Strict offline reader for a bounded registration sidecar; no native dependencies."""
import json
from pathlib import Path
import uuid
SCOPE='rawinput-registration-flags-v6'
EXPECTED_KEYBOARD_FLAGS=0x2100
MAX=2**32-1
STAGES=('pre_registration','post_registration','pre_removal','post_removal')
TOP_KEYS={'schema_version','scope','run_id','expected_keyboard_flags','stages','registration','removal'}
STAGE_KEYS={'stage','attempted','count_return','required_count','count_error','fetch_attempted',
'fetch_capacity','fetch_return','fetch_count','fetch_error','observed_keyboard_flags','inventory_outcome','detail'}
NUMBERS=('count_return','required_count','count_error','fetch_capacity','fetch_return','fetch_count','fetch_error','observed_keyboard_flags')
DETAIL_OUTCOME={'count_query_failed':'unknown','count_return_unexpected':'unknown','count_limit':'unknown',
'no_registrations':'none','fetch_failed':'unknown','fetch_count_inconsistent':'unknown','duplicate_owned':'unknown',
'keyboard_flags_mismatch':'conflict','keyboard_target_mismatch':'conflict','keyboard_flags_and_target_mismatch':'conflict',
'page_overlap':'conflict','other_usage_targets_owned_window':'conflict','owned':'owned','no_keyboard':'none'}
ENTRY_DETAILS={'duplicate_owned','keyboard_flags_mismatch','keyboard_target_mismatch','keyboard_flags_and_target_mismatch',
'page_overlap','other_usage_targets_owned_window','owned','no_keyboard'}
def require(ok,code):
    if not ok:raise ValueError(code)
def unsigned(value):return type(value) is int and 0<=value<=MAX
def validate_call(value):
    require(type(value) is dict and set(value)=={'attempted','succeeded','error'},'call_shape')
    require(type(value['attempted']) is bool,'call_attempt_type')
    if not value['attempted']:require(value['succeeded'] is None and value['error'] is None,'unattempted_call_data')
    else:
        require(type(value['succeeded']) is bool,'call_success_type')
        require((value['error'] is None) if value['succeeded'] else unsigned(value['error']),'call_error_state')
def validate_stage(value,name):
    require(type(value) is dict and set(value)==STAGE_KEYS,'stage_shape')
    require(value['stage']==name,'stage_identity')
    require(type(value['attempted']) is bool and type(value['fetch_attempted']) is bool,'stage_bool_type')
    require(all(value[k] is None or unsigned(value[k]) for k in NUMBERS),'count_type')
    if not value['attempted']:
        require(all(value[k] is None for k in NUMBERS) and value['fetch_attempted'] is False
            and value['inventory_outcome']=='not_attempted' and value['detail']=='not_attempted','unattempted_stage_data')
        return
    require(unsigned(value['count_return']) and unsigned(value['required_count']),'count_required')
    require(unsigned(value['count_error']) if value['count_return']==MAX else value['count_error'] is None,'count_error_state')
    require(type(value['detail']) is str and value['detail'] in DETAIL_OUTCOME,'detail_unknown')
    require(value['inventory_outcome']==DETAIL_OUTCOME[value['detail']],'detail_outcome')
    returned,needed=value['count_return'],value['required_count']
    expected=None
    if returned==MAX and value['count_error']!=122:expected='count_query_failed'
    elif returned not in (0,MAX):expected='count_return_unexpected'
    elif needed>64:expected='count_limit'
    elif needed==0:expected='no_registrations'
    if expected:
        require(value['detail']==expected and value['fetch_attempted'] is False
            and all(value[k] is None for k in ('fetch_capacity','fetch_return','fetch_count','fetch_error')),'count_branch')
        require(value['observed_keyboard_flags'] is None,'flags_without_entries')
        return
    require(value['fetch_attempted'] is True and value['fetch_capacity']==needed
        and unsigned(value['fetch_return']) and unsigned(value['fetch_count']),'fetch_required')
    require(unsigned(value['fetch_error']) if value['fetch_return']==MAX else value['fetch_error'] is None,'fetch_error_state')
    if value['fetch_return']==MAX:expected='fetch_failed'
    elif value['fetch_return']>needed or value['fetch_count']>needed or value['fetch_count']!=value['fetch_return']:
        expected='fetch_count_inconsistent'
    require(value['detail']==expected if expected else value['detail'] in ENTRY_DETAILS,'fetch_branch')
    if expected is None and value['fetch_return']==0:require(value['detail']=='no_keyboard','empty_entries_detail')
    flags=value['observed_keyboard_flags']
    if expected or value['detail']=='no_keyboard':
        require(flags is None,'flags_without_entries')
    elif value['detail'] in ('keyboard_flags_mismatch','keyboard_flags_and_target_mismatch'):
        require(flags is not None and flags!=EXPECTED_KEYBOARD_FLAGS,'flags_mismatch_evidence')
    elif value['detail'] in ('owned','duplicate_owned','keyboard_target_mismatch'):
        require(flags==EXPECTED_KEYBOARD_FLAGS,'flags_match_evidence')
    else:
        require(flags is None or flags==EXPECTED_KEYBOARD_FLAGS,'prior_keyboard_flags')
def validate(value,expected_run_id):
    require(type(value) is dict and set(value)==TOP_KEYS,'top_shape')
    require(type(value['schema_version']) is int and value['schema_version']==2,'schema_version')
    require(value['scope']==SCOPE,'scope')
    require(type(value['expected_keyboard_flags']) is int
        and value['expected_keyboard_flags']==EXPECTED_KEYBOARD_FLAGS,'expected_keyboard_flags')
    require(type(value['run_id']) is str and value['run_id']==expected_run_id
        and str(uuid.UUID(value['run_id']))==value['run_id'],'run_identity')
    require(type(value['stages']) is list and len(value['stages'])==4,'stage_inventory')
    for entry,name in zip(value['stages'],STAGES):validate_stage(entry,name)
    for name in ('registration','removal'):validate_call(value[name])
    pre,post,cleanup,removed=value['stages'];registration,removal=value['registration'],value['removal']
    require(registration['attempted']==(pre['attempted'] and pre['inventory_outcome']=='none'),'registration_transition')
    require(post['attempted']==(registration['succeeded'] is True),'post_registration_transition')
    require(removal['attempted']==(cleanup['attempted'] and cleanup['inventory_outcome']=='owned'),'removal_transition')
    require(removed['attempted']==(removal['succeeded'] is True),'post_removal_transition')
    require(len(json.dumps(value,separators=(',',':')).encode('utf-8'))<=4096,'sidecar_too_large')
    return value
def unique_pairs(pairs):
    out={}
    for key,value in pairs:
        require(key not in out,'duplicate_json_key');out[key]=value
    return out
def read_sidecar(path,expected_run_id):
    with Path(path).open('rb') as stream:data=stream.read(4097)
    require(len(data)<=4096,'sidecar_too_large')
    return validate(json.loads(data.decode('utf-8-sig'),object_pairs_hook=unique_pairs),expected_run_id)

