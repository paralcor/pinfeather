"""Run representative fake-parent attempts and dump the closed invariants for aggregate verification.

Uses the real supervise.run_attempt path with synthetic fakes only; exits non-zero if any
attempt ever reports a granted flag, a valid idle sample, or a missing veto. The release_failure
case runs the real CandidateAdapter with an injected stream close failure and asserts both the
failure terminal state and the resource ledger, not only the closed paste flags.
"""
import json
from pathlib import Path
import sys
import uuid
from unittest.mock import patch

import supervise as p
from test_parent_five import FakeParent, receipt

CASES=(('complete','normal','normal'),('fatal','unknown','normal'),('refused','not-entered','normal'),
       ('rejected','truncated','normal'),('timeout','normal','timeout'),('cancel','normal','cancel'),
       ('spawn_unreturned','normal','spawn_unreturned'),('identity_unknown','normal','identity_unknown'),
       ('release_failure','normal','normal'))


def release_failure_attempt():
    from test_adapter import ControllerTests
    controller=ControllerTests()
    controller.setUp()
    fixture=controller.fixture
    held={}
    try:
        adapter=fixture.adapter
        release=adapter.release_child
        class FailClose:
            def __init__(self,stream):self.stream=stream
            @property
            def closed(self):return self.stream.closed
            def close(self):raise OSError('synthetic stream close fails before releasing descriptor')
        def inject(child):
            held['stream']=child._streams[0]
            child._streams[0]=FailClose(child._streams[0])
            return release(child)
        with patch.object(adapter,'release_child',side_effect=inject):
            result=controller.run_one()
        assert result['status']=='stopped_child_cleanup',result['status']
        assert result.get('child_release_failed') is True,result.get('child_release_failed')
        resources=result.get('adapter_retained_resources',{})
        assert resources.get('streams')==1,resources
        assert resources.get('children')==1,resources
        assert held['stream'].closed is False
        return result,resources
    finally:
        if 'stream' in held and not held['stream'].closed:held['stream'].close()
        fixture.tearDown()


def main():
    report={}
    for label,case,mode in CASES:
        if label=='release_failure':
            result,resources=release_failure_attempt()
        else:
            root=p.ROOT/'test-journals'/('invariants-'+uuid.uuid4().hex)
            parent=FakeParent(case);parent.mode=mode
            with patch.object(p,'check_prior_round',return_value=None):
                result=p.run_attempt(parent,receipt(),root,bundle_check=lambda:None)
            resources=None
        row=dict(status=result['status'],diagnostics_status=result.get('diagnostics_status'),
                 observation_accepted=result['observation_accepted'],
                 valid_idle_samples=result['valid_idle_samples'],
                 registration_verified=result['registration_verified'],
                 coverage_validated=result['coverage_validated'],
                 automatic_paste_allowed=result['automatic_paste_allowed'],
                 ime_judgement=result['ime_judgement'],veto_latched=result['veto_latched'])
        if resources is not None:
            row['adapter_retained_resources']=resources
            row['child_release_failed']=result.get('child_release_failed') is True
        assert row['observation_accepted'] is False,label
        assert row['valid_idle_samples']==0,label
        assert row['registration_verified'] is False,label
        assert row['coverage_validated'] is False,label
        assert row['automatic_paste_allowed'] is False,label
        assert row['ime_judgement']=='none',label
        assert row['veto_latched'] is True,label
        report[label]=row
    print(json.dumps(report,indent=2))


if __name__=='__main__':
    main()
