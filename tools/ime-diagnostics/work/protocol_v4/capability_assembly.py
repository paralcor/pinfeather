"""Cross-artifact consumer for one capability-diagnostic attempt directory.

Reads begin/result/diagnostics/capability, validates each strictly with its own reader, then
requires that the four agree about the same facts. Two artifacts disagreeing is a failure, never a
merge. Nothing here grants a permission; it can only refuse.
"""
import json
from pathlib import Path
import uuid

from . import capability_reader
from . import frozen_registration_reader

REQUIRED = ('begin.json', 'result.json', 'diagnostics.json', 'capability.json')
BEGIN_KEYS = {'schema_version', 'scope', 'run_id', 'child_pid', 'child_created'}
RESULT_KEYS = {'schema_version', 'scope', 'run_id', 'generation', 'observation_status',
               'registration_verified', 'raw_messages', 'keyboard_packets', 'epoch',
               'foreground_cleanups', 'observation_ms', 'veto_latched', 'reason',
               'removal_confirmed', 'drain_completed', 'window_destroyed', 'class_released',
               'coverage_validated', 'automatic_paste_allowed', 'ime_judgement'}
MAX = 2 ** 32 - 1


def require(ok, code):
    if not ok:
        raise ValueError(code)


def unsigned(value):
    return type(value) is int and 0 <= value <= MAX


def load(directory):
    directory = Path(directory)
    require(directory.is_dir(), 'artifact_directory_missing')
    for name in REQUIRED:
        require((directory / name).is_file(), 'artifact_missing_' + name.replace('.', '_'))
    def read(name):
        return capability_reader.read_json(directory / name)
    return read('begin.json'), read('result.json'), read('diagnostics.json'), read('capability.json')


def check_begin(value):
    require(type(value) is dict and set(value) == BEGIN_KEYS, 'begin_shape')
    require(type(value['schema_version']) is int and value['schema_version'] == 1 and value['scope'] == 'rawinput-header-v1', 'begin_scope')
    require(type(value['run_id']) is str and str(uuid.UUID(value['run_id'])) == value['run_id'],
            'begin_run_identity')
    require(unsigned(value['child_pid']) and value['child_pid'] > 0, 'begin_pid')
    require(type(value['child_created']) is str and value['child_created'].isdigit()
            and value['child_created'].isascii() and 0 < int(value['child_created']) <= 2**64-1
            and str(int(value['child_created'])) == value['child_created'], 'begin_created')
    return value


def check_result(value):
    require(type(value) is dict and set(value) == RESULT_KEYS, 'result_shape')
    require(type(value['schema_version']) is int and value['schema_version'] == 1 and value['scope'] == 'rawinput-header-v1', 'result_scope')
    require(type(value['run_id']) is str and str(uuid.UUID(value['run_id'])) == value['run_id'],
            'result_run_identity')
    for name in ('generation', 'raw_messages', 'keyboard_packets', 'epoch', 'foreground_cleanups',
                 'observation_ms'):
        require(unsigned(value[name]), 'result_number_type')
    require(value['generation'] == 1, 'result_generation')
    for name in ('registration_verified', 'veto_latched', 'removal_confirmed', 'drain_completed',
                 'window_destroyed', 'class_released', 'coverage_validated',
                 'automatic_paste_allowed'):
        require(type(value[name]) is bool, 'result_bool_type')
    require(value['observation_status'] in ('recorded', 'unknown'), 'result_status')
    require(type(value['reason']) is str and value['reason'], 'result_reason')
    require(value['ime_judgement'] == 'none', 'result_ime_judgement')
    return value


def check_identity(begin, artifacts, expected_run_id):
    """File identity is a fact about the files, checked before any semantic validation."""
    if isinstance(begin, dict) and isinstance(begin.get('run_id'), str):
        for name, value in artifacts:
            if isinstance(value, dict) and isinstance(value.get('run_id'), str):
                require(value['run_id'] == begin['run_id'], 'run_id_mismatch_' + name)
        if expected_run_id is not None:
            require(begin['run_id'] == expected_run_id, 'begin_run_identity')


def check_cross_facts(result, diagnostics, capability):
    post, pre = diagnostics['stages'][1], diagnostics['stages'][2]
    require(capability['mode'] != 'strict_owned', 'diagnostic_not_applicable')
    if capability['mode'] == 'capability_only':
        require(post['detail'] == 'keyboard_flags_mismatch', 'mode_detail_contradiction')
        require(post['observed_keyboard_flags'] == capability['observed_keyboard_flags'], 'observed_flags_contradiction')
        require(pre['attempted'] is False and diagnostics['removal']['attempted'] is False
                and diagnostics['stages'][3]['attempted'] is False, 'diagnostic_cleanup_attempted')
    else:
        require(post['inventory_outcome'] != 'owned', 'mode_detail_contradiction')
        denial = capability['denial_reason']
        if denial == 'flags_shape_unknown':
            require(post['detail'] == 'keyboard_flags_mismatch'
                    and post['observed_keyboard_flags'] not in (0x100, 0x2100), 'denial_reason_contradiction')
        elif denial == 'inventory_shape_conflict':
            require(post['detail'] == 'keyboard_flags_mismatch' and post['observed_keyboard_flags'] == 0x100,
                    'denial_reason_contradiction')
        elif denial == 'inventory_not_conflict':
            require(post['attempted'] and post['inventory_outcome'] in ('none', 'unknown'), 'mode_detail_contradiction')
        elif denial == 'pre_registration_not_empty':
            require(diagnostics['stages'][0]['inventory_outcome'] in ('owned', 'conflict', 'unknown')
                    and diagnostics['registration']['attempted'] is False, 'denial_reason_contradiction')
        elif denial == 'registration_failed':
            require(diagnostics['registration']['succeeded'] is False, 'denial_reason_contradiction')
        elif denial is not None:
            require(post['detail'] == denial and denial not in ('keyboard_flags_mismatch',), 'denial_reason_contradiction')
        else:
            require(diagnostics['registration']['attempted'] is False, 'denial_reason_contradiction')
        if denial is not None:
            expected_reason = ('registration_conflict_or_unknown' if denial == 'pre_registration_not_empty'
                               else 'registration_failed' if denial == 'registration_failed'
                               else 'registration_unverified')
            require(result['reason'] == expected_reason, 'result_reason_contradiction')

    # Nothing in a diagnostic round may look like a permission or a clean shutdown.
    require(result['registration_verified'] is False, 'result_granted_registration')
    require(result['coverage_validated'] is False, 'result_granted_coverage')
    require(result['automatic_paste_allowed'] is False, 'result_granted_paste')
    require(result['veto_latched'] is True, 'result_veto_cleared')
    require(result['observation_status'] == 'unknown', 'result_status_contradiction')
    for name in ('removal_confirmed', 'drain_completed', 'window_destroyed', 'class_released'):
        require(result[name] is False, 'result_cleanup_claim')
    if capability['mode'] == 'capability_only':
        require(result['reason'] == 'registration_unverified', 'result_reason_contradiction')

    counters = capability['counters']
    require(counters['raw_messages'] == result['raw_messages'], 'raw_messages_contradiction')
    require(counters['keyboard_packets'] == result['keyboard_packets'],
            'keyboard_packets_contradiction')
    require(counters['foreground_cleanups'] == result['foreground_cleanups'],
            'foreground_cleanups_contradiction')
    require(capability['window']['observation_ms'] == result['observation_ms'],
            'observation_ms_contradiction')
    require(result['epoch'] == result['raw_messages'], 'epoch_contradiction')


def check_directory(directory, expected_run_id=None, expected_child_pid=None, expected_child_created=None):
    return check_artifacts(*load(directory), expected_run_id=expected_run_id,
                           expected_child_pid=expected_child_pid, expected_child_created=expected_child_created)


def check_artifacts(begin, result, diagnostics, capability, expected_run_id=None,
                    expected_child_pid=None, expected_child_created=None):
    """Validate and summarize the supplied objects without reading a second file version."""
    check_identity(begin, (('result', result), ('diagnostics', diagnostics),
                           ('capability', capability)), expected_run_id)
    check_begin(begin)
    check_result(result)
    require((expected_child_pid is None) == (expected_child_created is None), 'expected_child_identity_pair')
    if expected_child_pid is not None:
        require(type(expected_child_pid) is int and type(expected_child_created) is str
                and begin['child_pid'] == expected_child_pid and begin['child_created'] == expected_child_created,
                'child_identity_mismatch')
    frozen_registration_reader.validate(diagnostics, begin['run_id'])
    capability_reader.validate(capability, begin['run_id'])
    check_cross_facts(result, diagnostics, capability)
    return {
        'run_id': begin['run_id'],
        'child_pid': begin['child_pid'],
        'child_created': begin['child_created'],
        'identity_bound': expected_run_id is not None and expected_child_pid is not None,
        'mode': capability['mode'],
        'denial_reason': capability['denial_reason'],
        'observed_keyboard_flags': capability['observed_keyboard_flags'],
        'observation_ms': capability['window']['observation_ms'],
        'raw_messages': capability['counters']['raw_messages'],
        'keyboard_packets': capability['counters']['keyboard_packets'],
        'device_change_messages': capability['counters']['device_change_messages'],
        'device_arrival': capability['counters']['device_arrival'],
        'device_removal': capability['counters']['device_removal'],
        'termination': capability['termination']['code'],
        'registration_verified': result['registration_verified'],
        'automatic_paste_allowed': result['automatic_paste_allowed'],
        'ime_judgement': result['ime_judgement'],
    }


if __name__ == '__main__':
    import sys
    print(json.dumps(check_directory(sys.argv[1]), indent=2))
