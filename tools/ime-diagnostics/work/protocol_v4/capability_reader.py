"""Strict v4 diagnostic reader; no native dependencies or permission-producing operations."""
import json
from pathlib import Path
import uuid

SCOPE = 'rawinput-capability-diagnosis-v4'
SCHEMA_VERSION = 4
MEASURED_FLAGS = 0x100
MAX = 2 ** 32 - 1
MODES = ('capability_only', 'not_entered', 'strict_owned')
DENIAL_REASONS = ('keyboard_flags_mismatch', 'keyboard_target_mismatch',
                  'keyboard_flags_and_target_mismatch', 'page_overlap',
                  'other_usage_targets_owned_window', 'pre_registration_not_empty',
                  'registration_failed', 'inventory_not_conflict', 'flags_shape_unknown', 'inventory_shape_conflict')
WINDOW_LIMITS = {'message_batch_limit': 128, 'message_bound': 8192,
                 'window_limit_ms': 2800, 'startup_limit_ms': 1800}
TOP_KEYS = {'schema_version', 'scope', 'run_id', 'mode', 'denial_reason',
            'observed_keyboard_flags', 'window', 'counters', 'termination',
            'permissions', 'removal', 'entry_shape_verified'}
WINDOW_KEYS = {'observation_ms'} | set(WINDOW_LIMITS)
COUNTERS = ('raw_messages', 'keyboard_packets', 'header_invalid', 'device_change_messages',
            'device_arrival', 'device_removal', 'unknown_notifications', 'foreground_cleanups')
PERMISSION_KEYS = {'registration_verified', 'coverage_validated', 'automatic_paste_allowed',
                   'ime_judgement', 'veto_latched'}
TERMINATION_CODES = {'not_entered': False, 'window_elapsed': False,
                     'startup_window_insufficient': True, 'observation_window_invalid': True,
                     'queue_bound': True, 'quit_requested': True, 'header_invalid': True,
                     'unknown_notification': True, 'stop_requested': True,
                     'window_destroyed': True, 'callback_failed': True,
                     'unknown_input_code': True, 'interrupted_before_observation': True}


def require(ok, code):
    if not ok:
        raise ValueError(code)


def unsigned(value):
    return type(value) is int and 0 <= value <= MAX


def validate(value, expected_run_id):
    require(type(value) is dict and set(value) == TOP_KEYS, 'top_shape')
    require(type(value['schema_version']) is int and value['schema_version'] == SCHEMA_VERSION,
            'schema_version')
    require(value['scope'] == SCOPE, 'scope')
    require(type(value['run_id']) is str and value['run_id'] == expected_run_id
            and str(uuid.UUID(value['run_id'])) == value['run_id']
            and uuid.UUID(value['run_id']).version == 4, 'run_identity')
    require(type(value['mode']) is str and value['mode'] in MODES, 'mode')
    require(type(value['entry_shape_verified']) is bool, 'entry_shape_type')
    require(value['denial_reason'] is None or (type(value['denial_reason']) is str and value['denial_reason'] in DENIAL_REASONS),
            'denial_reason')
    flags = value['observed_keyboard_flags']
    require(flags is None or unsigned(flags), 'observed_flags_type')

    window = value['window']
    require(type(window) is dict and set(window) == WINDOW_KEYS, 'window_shape')
    require(unsigned(window['observation_ms']), 'observation_ms_type')
    for name, expected in WINDOW_LIMITS.items():
        require(type(window[name]) is int and window[name] == expected, 'window_constant')

    counters = value['counters']
    require(type(counters) is dict and set(counters) == set(COUNTERS), 'counters_shape')
    for name in COUNTERS:
        require(unsigned(counters[name]), 'counter_type')

    termination = value['termination']
    require(type(termination) is dict and set(termination) == {'code', 'fatal'}, 'termination_shape')
    require(type(termination['code']) is str and termination['code'] in TERMINATION_CODES, 'termination_code')
    require(type(termination['fatal']) is bool, 'termination_fatal_type')

    permissions = value['permissions']
    require(type(permissions) is dict and set(permissions) == PERMISSION_KEYS, 'permissions_shape')
    require(type(permissions['ime_judgement']) is str, 'ime_judgement_type')
    for name in ('registration_verified', 'coverage_validated', 'automatic_paste_allowed',
                 'veto_latched'):
        require(type(permissions[name]) is bool, 'permission_type')

    removal = value['removal']
    require(type(removal) is dict and set(removal) == {'attempted', 'reason'}, 'removal_shape')
    require(type(removal['attempted']) is bool, 'removal_attempted_type')
    require(type(removal['reason']) is str, 'removal_reason_type')

    # Safety spine: a diagnostic round may never carry a permission, and its numbers must add up.
    observation_ms = window['observation_ms']
    require(permissions['coverage_validated'] is False, 'permission_coverage')
    require(permissions['automatic_paste_allowed'] is False, 'permission_paste')
    require(permissions['ime_judgement'] == 'none', 'permission_ime_judgement')
    if value['mode'] != 'strict_owned':
        require(permissions['registration_verified'] is False, 'permission_registration_verified')
        require(permissions['veto_latched'] is True, 'permission_veto')
        require(removal['attempted'] is False, 'removal_without_ownership')
        require(removal['reason'] == 'ownership_unproven', 'removal_reason')
    if value['mode'] == 'capability_only':
        require(value['entry_shape_verified'] is True, 'entry_shape_unproven')
        require(flags == MEASURED_FLAGS, 'observed_flags_shape')
        require(value['denial_reason'] == 'keyboard_flags_mismatch', 'denial_reason_mode')
        require(counters['keyboard_packets'] <= counters['raw_messages'], 'keyboard_packets_bound')
        require(counters['header_invalid'] <= counters['raw_messages'], 'header_invalid_bound')
        require(counters['raw_messages'] <= WINDOW_LIMITS['message_bound'], 'raw_message_bound')
        require(counters['foreground_cleanups'] <= counters['raw_messages'], 'foreground_cleanup_bound')
        accounted = counters['keyboard_packets'] + counters['header_invalid']
        require(accounted <= counters['raw_messages'], 'raw_accounting_bound')
        require(counters['header_invalid'] <= 1 and counters['unknown_notifications'] <= 1,
                'fatal_counter_bound')
        require(counters['device_arrival'] + counters['device_removal']
                + counters['unknown_notifications'] == counters['device_change_messages'],
                'device_change_sum')
        require(termination['code'] != 'not_entered', 'capability_termination_code')
        if termination['code'] == 'header_invalid':
            require(counters['header_invalid'] >= 1, 'termination_counter_header')
        if termination['code'] == 'unknown_notification':
            require(counters['unknown_notifications'] >= 1, 'termination_counter_notification')
        if counters['header_invalid']:
            require(termination['code'] == 'header_invalid', 'header_counter_termination')
        if counters['unknown_notifications']:
            require(termination['code'] == 'unknown_notification', 'notification_counter_termination')
        unclassified = counters['raw_messages'] - accounted
        require(unclassified <= (1 if termination['code'] in ('unknown_input_code', 'callback_failed') else 0),
                'raw_unclassified')
        if termination['code'] == 'window_elapsed':
            require(observation_ms >= 1000, 'window_elapsed_too_short')
            require(observation_ms <= 3000, 'window_elapsed_too_long')
            require(counters['header_invalid'] == 0 and counters['unknown_notifications'] == 0,
                    'nonfatal_with_fatal_counters')
            require(counters['keyboard_packets'] == counters['raw_messages'], 'normal_raw_accounting')
    else:
        require(value['entry_shape_verified'] is False, 'not_entered_entry_shape')
        require(termination['code'] == 'not_entered', 'not_entered_termination')
        if value['mode'] == 'strict_owned':
            require(flags == 0x2100 and permissions['registration_verified'] is True
                    and value['denial_reason'] is None, 'strict_owned_metadata')
            require(removal['reason'] == 'strict_owned_path', 'strict_owned_removal_reason')
        else:
            require(flags is None, 'not_entered_with_flags')
        require(all(counters[name] == 0 for name in COUNTERS), 'not_entered_with_evidence')
        require(observation_ms == 0, 'not_entered_window')
    require(TERMINATION_CODES[termination['code']] == termination['fatal'],
            'termination_fatal_mismatch')

    require(len(json.dumps(value, separators=(',', ':')).encode('utf-8')) <= 4096,
            'sidecar_too_large')
    return value


def unique_pairs(pairs):
    out = {}
    for key, value in pairs:
        require(key not in out, 'duplicate_json_key')
        out[key] = value
    return out


def read_json(path):
    with Path(path).open('rb') as stream:
        data = stream.read(4097)
    require(len(data) <= 4096, 'sidecar_too_large')
    return json.loads(data.decode('utf-8-sig'), object_pairs_hook=unique_pairs)


def read_sidecar(path, expected_run_id):
    return validate(read_json(path), expected_run_id)
