import copy
import json
from pathlib import Path
import subprocess
import unittest
import uuid

from protocol_v4 import capability_assembly as current
from reference_protocol_v4 import capability_assembly as reference

ROOT=Path(__file__).resolve().parent.parent
IDENTITY=dict(expected_run_id='00000000-0000-4000-8000-000000000001',expected_child_pid=404,expected_child_created='134374000000000003')


class CompatibilityTests(unittest.TestCase):
    def outcome(self,call):
        try:return ('accepted',call())
        except ValueError as error:return ('rejected',str(error))

    def compare(self,fixture):
        directory=ROOT/'test-output'/uuid.uuid4().hex;directory.mkdir(parents=True)
        values=[fixture[name] for name in ('begin','result','diagnostics','capability')]
        for name,value in zip(current.REQUIRED,values):(directory/name).write_text(json.dumps(value),encoding='utf-8')
        expected=self.outcome(lambda:reference.check_directory(directory,**IDENTITY))
        self.assertEqual(expected,self.outcome(lambda:current.check_directory(directory,**IDENTITY)))
        self.assertEqual(expected,self.outcome(lambda:current.check_artifacts(*values,**IDENTITY)))

    def fixture(self,name='capability'):
        return json.loads(subprocess.check_output([str(ROOT/'build/test_runtime.green.exe'),'--emit-fixture',name,IDENTITY['expected_run_id']],encoding='utf-8'))

    def test_seven_frozen_fixture_outcomes_match_both_entry_points(self):
        for scenario in ('capability','bad-header','unknown-notification','startup-timeout','not-entered','unknown-flags','strict-owned'):
            with self.subTest(scenario=scenario):self.compare(self.fixture(scenario))

    def test_invalid_format_identity_and_permission_outcomes_match(self):
        original=self.fixture()
        changes=[('begin','child_pid',405),('begin','schema_version',True),('result','automatic_paste_allowed',True),
                 ('result','veto_latched',False),('result','removal_confirmed',True),('capability','schema_version',3),
                 ('capability','run_id','00000000-0000-4000-8000-000000000002'),('diagnostics','expected_keyboard_flags',256)]
        for name,key,bad in changes:
            data=copy.deepcopy(original);data[name][key]=bad
            with self.subTest(name=name,key=key):self.compare(data)

    def test_original_validation_and_summary_body_is_unchanged(self):
        old=Path(reference.__file__).read_text(encoding='utf-8');new=Path(current.__file__).read_text(encoding='utf-8')
        marker="    check_identity(begin, (('result', result)"
        self.assertEqual(old[old.index(marker):],new[new.index(marker):])

if __name__=='__main__':unittest.main()
