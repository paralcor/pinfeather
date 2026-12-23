"""Run named parent-integration mutants in isolated copies; each must be detected by its test."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys

ROOT=Path(__file__).resolve().parent
BUNDLE_FILES=('supervise.py','process_adapter.py','win32_queries.py','native_wiring.py','proof_reader.py',
              'protocol_v4/__init__.py','protocol_v4/capability_reader.py','protocol_v4/capability_assembly.py',
              'protocol_v4/frozen_registration_reader.py')
CASES=[
    ('drop-fifth-required','supervise.py',
     "REQUIRED=('begin.json','result.json','diagnostics.json','capability.json','registration-proof.json')",
     "REQUIRED=('begin.json','result.json','diagnostics.json','capability.json')",
     'test_parent_five.Integration.test_review_report_binds_all_five_artifacts','AssertionError'),
    ('four-file-fallback','supervise.py',
     "value=proof_reader.check_directory(attempt,expected_run_id=proof['proof_id'],\n"
     "                                       expected_child_pid=pid,expected_child_created=created)",
     "value=dict(assembly.check_directory(attempt,expected_run_id=proof['proof_id'],\n"
     "                                       expected_child_pid=pid,expected_child_created=created),consumed_sha256=before)",
     'test_parent_five.Integration.test_r1_count_phase_contradiction_refused_in_parent_path','AssertionError'),
    ('skip-proof-semantics','proof_reader.py',
     "detail=validate(values[PROOF],values['begin.json'],values['result.json'],values['diagnostics.json'],values['capability.json'])",
     "detail=dict(entry_shape_recomputed=True,origin_phase='unknown',notification_dispatch_totals=[0,0,0],veto_latched=True,normal_cleanup_confirmed=True)",
     'test_parent_five.Integration.test_window_entry_and_target_changes_refuse','AssertionError'),
    ('live-constructs','supervise.py',
     "if args.live:parser.error('live_execution_not_authorized: offline integration only')",
     "if args.live:NativeParent()",
     'test_parent_five.Integration.test_default_and_live_cli_never_construct_a_native_adapter','native construction'),
    ('r1-bind-outer-hashes','supervise.py',
     "    if before!=after or consumed!=before or (expected_hashes is not None and after!=expected_hashes):raise ValueError('artifact_drift')\n"
     "    if value['identity_bound'] is not True:raise ValueError('unbound_artifacts')\n"
     "    value['_artifact_sha256']=consumed",
     "    if before!=after or (expected_hashes is not None and after!=expected_hashes):raise ValueError('artifact_drift')\n"
     "    if value['identity_bound'] is not True:raise ValueError('unbound_artifacts')\n"
     "    value['_artifact_sha256']=after",
     'test_parent_five.Integration.test_outer_interleaved_bytes_cannot_rebind_report_hashes','AssertionError'),
    ('r2-streams-ignores-child','process_adapter.py',
     "'streams':len(open_streams),",
     "'streams':len(self._unclosed_streams),",
     'test_adapter.ControllerTests.test_release_close_failure_reports_held_stream_and_blocks','AssertionError'),
]


def regenerate_bundle(work):
    files={}
    for name in BUNDLE_FILES:
        files[name]=hashlib.sha256((work/name).read_bytes()).hexdigest().upper()
    bundle={'schema_version':1,'scope':'synthetic-parent-integration-offline-v1',
            'round_id':'b6d2f4a8-3c51-4e2a-9f7d-1a8c0e5b3d42',
            'mode':'synthetic_offline_fake_dependencies','native_execution_authorized':False,'files':files}
    (work/'BUNDLE.json').write_text(json.dumps(bundle,indent=2)+'\n',encoding='utf-8')


def main():
    tag=sys.argv[1]
    assert tag.isascii() and tag.replace('-','').isalnum()
    results=[]
    for name,filename,old,new,detector,expected in CASES:
        destination=ROOT/'mutants-parent'/tag/name
        (destination/'build').mkdir(parents=True,exist_ok=False)
        shutil.copytree(ROOT/'work',destination/'work',
                        ignore=shutil.ignore_patterns('test-journals','adapter-tests','wiring-tests','__pycache__'))
        for exe in ('test_registration_proof.green.exe','test_runtime.green.exe'):
            shutil.copyfile(ROOT/'build'/exe,destination/'build'/exe)
        path=destination/'work'/filename
        assert destination.resolve() in path.resolve().parents
        text=path.read_text(encoding='utf-8')
        assert text.count(old)==1,(name,'mutation point not unique')
        path.write_text(text.replace(old,new),encoding='utf-8')
        regenerate_bundle(destination/'work')
        outcome=subprocess.run([sys.executable,'-B','-m','unittest','-v',detector],
                               cwd=destination/'work',capture_output=True)
        raw=outcome.stdout+outcome.stderr
        (destination/'failure.log').write_bytes(raw)
        assert outcome.returncode==1 and expected.encode() in raw,(name,'mutant survived or failed at wrong boundary',raw[-1500:])
        results.append(dict(name=name,detected=True,exit_code=outcome.returncode,
                            expected_failure=expected,log=str((destination/'failure.log').relative_to(ROOT))))
    output=ROOT/'logs'/('parent-mutations-'+tag+'.json')
    with output.open('x',encoding='utf-8') as stream:json.dump(dict(detected=len(results),cases=results),stream,indent=2)
    print(json.dumps(dict(detected=len(results),result=str(output))))


if __name__=='__main__':
    main()
