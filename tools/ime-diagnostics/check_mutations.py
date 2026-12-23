"""Compile/run named fake-only mutants in isolated archive copies; preserve every run."""
from pathlib import Path
import json
import shutil
import subprocess
import sys

ROOT=Path(__file__).resolve().parent


def main():
    tag=sys.argv[1]
    assert tag.isascii() and tag.replace('-','').isalnum()
    cases=[
        ('mask-devnotify','header_port.hpp','device.dwFlags==(RIDEV_INPUTSINK|RIDEV_DEVNOTIFY)',
         '(device.dwFlags & ~RIDEV_DEVNOTIFY)==RIDEV_INPUTSINK','test_capability.cpp','measured mismatch enters capability'),
        ('clear-veto','header_port.hpp','observation_.fail("registration_unverified");\n        capability_.entered=true;',
         'observation_.fail("registration_unverified");observation_.veto=false;\n        capability_.entered=true;',
         'test_capability.cpp','capability keeps veto and unknown'),
        ('drop-dispatch','probe_runtime.hpp','++context->notification_dispatch[static_cast<std::size_t>(context->proof_phase)][category];',
         '(void)category;','test_registration_proof.cpp','Lists differ'),
        ('hide-upgrade','registration_proof.hpp','boolean(ctx.observation.registration_verified)',
         'boolean(false)','test_registration_proof.cpp','proof must not hide an upgraded state'),
        ('r1-relax-accounting','../proof_reader.py','and accounted==cap_counts',
         'and True','test_registration_proof.cpp','ValueError not raised'),
        ('r2-repeat-directory-read','../proof_reader.py','facts=assembly.check_artifacts(*(values[name] for name in assembly.REQUIRED),expected_run_id=expected_run_id,',
         'facts=assembly.check_directory(directory,expected_run_id=expected_run_id,','test_registration_proof.cpp','2 != 1'),
    ]
    results=[]
    for name,filename,old,new,target,expected in cases:
        destination=ROOT/'mutants'/tag/name
        (destination/'build').mkdir(parents=True,exist_ok=False)
        shutil.copytree(ROOT/'work/native',destination/'work/native')
        shutil.copytree(ROOT/'work/protocol_v4',destination/'work/protocol_v4')
        for file in ('proof_reader.py','test_proof_reader.py'):
            shutil.copyfile(ROOT/'work'/file,destination/'work'/file)
        shutil.copyfile(ROOT/'build_fake.ps1',destination/'build_fake.ps1')
        path=destination/'work/native'/filename
        assert destination.resolve() in path.resolve().parents
        text=path.read_text(encoding='utf-8')
        assert text.count(old)==1,(name,'mutation point not unique')
        path.write_text(text.replace(old,new),encoding='utf-8')
        build=subprocess.run(['pwsh','-NoProfile','-File',str(destination/'build_fake.ps1'),'-Source',target,'-Tag','green'],
                             cwd=destination,capture_output=True)
        (destination/'compile.log').write_bytes(build.stdout+build.stderr)
        assert build.returncode==0,(name,'compile failed; not a detected behavioral fault')
        python_cases={'drop-dispatch':'test_dispatch_phases_keep_origin_unknown_and_veto',
                      'r1-relax-accounting':'test_r1_phase_ledger_must_be_conserved',
                      'r2-repeat-directory-read':'test_r2_interleaved_read_restore_cannot_mix_facts'}
        if name in python_cases:
            command=[sys.executable,'-B','-m','unittest','-v','test_proof_reader.ProofTests.'+python_cases[name]]
            cwd=destination/'work'
        else:
            command=[str(destination/'build'/(Path(target).stem+'.green.exe'))];cwd=destination
        outcome=subprocess.run(command,cwd=cwd,capture_output=True)
        raw=outcome.stdout+outcome.stderr
        (destination/'failure.log').write_bytes(raw)
        assert outcome.returncode==1 and expected.encode() in raw,(name,'mutant survived or failed at wrong boundary',raw)
        results.append(dict(name=name,detected=True,exit_code=outcome.returncode,expected_failure=expected,log=str((destination/'failure.log').relative_to(ROOT))))
    output=ROOT/'logs'/('mutations-'+tag+'.json')
    with output.open('x',encoding='utf-8') as stream:json.dump(dict(detected=len(results),cases=results),stream,indent=2)
    print(json.dumps(dict(detected=len(results),result=str(output))))


if __name__=='__main__':main()
