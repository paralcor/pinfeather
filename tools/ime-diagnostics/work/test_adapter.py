from datetime import timedelta
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
import subprocess,unittest,uuid
from process_adapter import CandidateAdapter
import five_fixtures
import supervise as p
from test_parent_five import NOW,CHILD_CREATED,CREATED,receipt

class Clock:
    def __init__(self):self.ms=0
    def now_utc(self):return NOW+timedelta(milliseconds=self.ms)
    def monotonic_ms(self):return self.ms
    def delay_ms(self,value):self.ms+=value
class Handle(int):
    def __new__(cls,value):
        obj=int.__new__(cls,value);obj.closed=False;obj.closes=0;obj.fail=False;return obj
    def Close(self):
        if not self.closed:
            self.closed=True;self.closes+=1
            if self.fail:raise OSError('fake close failed after closed flag set')
class Process:
    def __init__(self,queries):self.pid=404;self._handle=Handle(22);self.returncode=None;self.queries=queries
    def wait(self,timeout):self.returncode=2;return 2
    def terminate(self):self.queries.terminate(int(self._handle))
class Queries:
    def __init__(self,clock):self.clock=clock;self.calls=[];self.wait_result=0;self.exit=2;self.birth=CHILD_CREATED
    def created(self,handle):self.calls.append(('created',handle));return self.birth if handle==22 else CREATED
    def wait(self,handle,ms):self.calls.append(('wait',handle,ms));return self.wait_result
    def exit_code(self,handle):self.calls.append(('exit',handle));return self.exit
    def terminate(self,handle):self.calls.append(('terminate',handle))
    def get_target(self,pid):return dict(pid=pid,created=CREATED,alive=True,handle=11)
    def release_target(self,target):self.calls.append(('close_target',target['handle']))
    def anchor(self,target):return dict(pid=101,created=CREATED,alive=True,hwnd=201,thread=301)
class AdapterTests(unittest.TestCase):
    def setUp(self):
        self.root=p.ROOT/'adapter-tests'/uuid.uuid4().hex;self.root.mkdir(parents=True)
        self.clock=Clock();self.queries=Queries(self.clock);self.process=Process(self.queries);self.calls=[]
        def launcher(args,**kwargs):self.calls.append((args,kwargs));return self.process
        self.adapter=CandidateAdapter(p.ROOT,p.ROOT/'artifacts/header_probe.exe',self.queries,launcher,self.clock,
            lambda:dict(scope=p.READY_SCOPE,round_id=p.ROUND_ID))
    def spawn(self):return self.adapter.spawn(self.root,receipt())
    def test_wait_failed_is_not_exit(self):
        child=self.spawn();self.queries.wait_result=0xFFFFFFFF
        with self.assertRaises(OSError):self.adapter.wait(child,5.0)
        self.assertNotIn(('exit',22),self.queries.calls)
    def test_wait_timeout_and_unknown_state_not_exit(self):
        import subprocess
        child=self.spawn()
        for code,exception in ((258,subprocess.TimeoutExpired),(128,ValueError)):
            self.queries.wait_result=code
            with self.assertRaises(exception):self.adapter.wait(child,5.0)
    def test_confirmed_exit_releases_handle_once(self):
        child=self.spawn();self.adapter.wait(child,5.0);self.adapter.release_child(child);self.adapter.release_child(child)
        self.assertEqual(self.process._handle.closes,1)
    def test_unsettled_handle_is_not_closed(self):
        child=self.spawn()
        with self.assertRaisesRegex(ValueError,'exit_unconfirmed'):self.adapter.release_child(child)
        self.assertFalse(self.process._handle.closed)
    def test_foreign_equivalent_child_cannot_be_used(self):
        self.spawn();foreign=Process(self.queries);foreign._handle=self.process._handle
        with self.assertRaises(ValueError):self.adapter.created(foreign)
        with self.assertRaises(ValueError):self.adapter.terminate_owned(foreign)
    def test_copied_owned_wrapper_is_still_foreign(self):
        import copy
        child=self.spawn();foreign=copy.copy(child)
        with self.assertRaises(ValueError):self.adapter.created(foreign)
    def test_foreign_target_dictionary_cannot_close_owned_handle(self):
        target=self.adapter.get_target(101)
        with self.assertRaises(ValueError):self.adapter.release_target(dict(target))
        self.assertNotIn(('close_target',11),self.queries.calls)
    def test_second_launch_in_same_adapter_refused(self):
        self.spawn();other=self.root/'other';other.mkdir()
        with self.assertRaises(ValueError):self.adapter.spawn(other,receipt())
        self.assertEqual(len(self.calls),1)
    def test_existing_fifth_file_evidence_refuses_launch(self):
        (self.root/'registration-proof.json').write_text('{}',encoding='utf-8')
        with self.assertRaisesRegex(ValueError,'existing_evidence'):self.spawn()
        self.assertEqual(self.calls,[])
    def test_parent_logs_remain_owned_until_child_release(self):
        child=self.spawn();self.assertFalse(self.calls[0][1]['stdout'].closed)
        self.adapter.wait(child,5.0);self.adapter.release_child(child)
        self.assertTrue(self.calls[0][1]['stdout'].closed)
    def test_system_factory_disabled(self):
        with self.assertRaisesRegex(RuntimeError,'live_execution_not_authorized'):CandidateAdapter.from_system()
    def test_target_close_cannot_reenter_anchor(self):
        target=self.adapter.get_target(101);real=self.queries.anchor
        def reentrant(private):
            with self.assertRaisesRegex(ValueError,'target_busy'):self.adapter.release_target(target)
            return real(private)
        self.queries.anchor=reentrant;self.adapter.anchor(target)
    def test_runtime_private_handle_contract_is_pinned(self):
        fake=self.root/'different-subprocess.py';fake.write_text('# different runtime\n',encoding='utf-8')
        with patch.object(subprocess,'__file__',str(fake)):
            with self.assertRaisesRegex(RuntimeError,'runtime_contract_mismatch'):self.spawn()
        self.assertEqual(self.calls,[])
    def test_close_failure_is_not_retried(self):
        child=self.spawn();self.adapter.wait(child,5.0);self.process._handle.fail=True
        with self.assertRaises(OSError):self.adapter.release_child(child)
        with self.assertRaises(ValueError):self.adapter.release_child(child)
        self.assertEqual(self.process._handle.closes,1);self.assertEqual(self.adapter.retained_resources()['children'],1)
    def test_wait_and_release_do_not_overlap(self):
        child=self.spawn();original=self.queries.wait
        def pending(handle,ms):
            with self.assertRaisesRegex(ValueError,'child_busy'):self.adapter.release_child(child)
            return original(handle,ms)
        self.queries.wait=pending;self.adapter.wait(child,5.0)
    def test_held_handle_mutation_refused(self):
        child=self.spawn();self.process._handle=Handle(99)
        with self.assertRaisesRegex(ValueError,'held_handle_changed'):self.adapter.wait(child,5.0)
        self.assertEqual(self.queries.calls,[])
    def test_termination_requires_prior_and_current_identity(self):
        child=self.spawn()
        with self.assertRaisesRegex(ValueError,'child_identity_unproven'):self.adapter.terminate_owned(child)
        self.adapter.created(child);self.queries.birth=str(int(CHILD_CREATED)+1)
        with self.assertRaisesRegex(ValueError,'child_identity_changed'):self.adapter.terminate_owned(child)
        self.assertNotIn(('terminate',22),self.queries.calls)
    def test_signaled_exit259_is_exit_not_alive(self):
        child=self.spawn();self.queries.exit=259
        self.assertEqual(self.adapter.wait(child,5.0),259);self.adapter.release_child(child)
        self.assertTrue(self.process._handle.closed)
    def test_launch_flags_and_no_shell(self):
        self.spawn();args,kw=self.calls[0]
        self.assertIsInstance(args,list);self.assertEqual(args[1],'--observe')
        self.assertEqual(kw['creationflags'],0x08000000);self.assertFalse(kw['shell']);self.assertTrue(kw['close_fds'])
    def test_invalid_id_existing_evidence_and_bad_budget_reject(self):
        proof=receipt();proof['proof_id']='not-an-id'
        with self.assertRaises(ValueError):self.adapter.spawn(self.root,proof)
        self.assertEqual(self.calls,[])
        (self.root/'begin.json').write_text('{}',encoding='utf-8')
        with self.assertRaisesRegex(ValueError,'existing_evidence'):self.spawn()
        self.assertEqual(self.calls,[])
    def test_invalid_wait_budget_refused_before_api(self):
        child=self.spawn()
        for value in (True,-1,6,float('nan'),float('inf')):
            with self.subTest(value=value),self.assertRaises(ValueError):self.adapter.wait(child,value)
        self.assertEqual(self.queries.calls,[])
    def test_stream_ledger_counts_actual_held_state(self):
        cases={'fail-before-release':1,'raise-after-closed':0,'unknown-close-state':1}
        for kind,expected in cases.items():
            with self.subTest(kind=kind):
                fixture=AdapterTests();fixture.setUp();self.addCleanup(fixture.tearDown)
                child=fixture.spawn();fixture.adapter.wait(child,5.0)
                original=child._streams[0]
                class Wrapper:
                    def __init__(self,stream):self.stream=stream
                    @property
                    def closed(self):
                        if kind=='unknown-close-state':raise OSError('closed state unknown')
                        return self.stream.closed
                    def close(self):
                        if kind=='raise-after-closed':
                            self.stream.close();raise OSError('close raised after descriptor released')
                        raise OSError('close fails before releasing descriptor')
                child._streams[0]=Wrapper(original)
                try:
                    with self.assertRaises(OSError):fixture.adapter.release_child(child)
                    ledger=fixture.adapter.retained_resources()
                    self.assertEqual(ledger['streams'],expected,kind)
                    self.assertEqual(ledger['children'],1,kind)
                    self.assertEqual(fixture.process._handle.closes,1,kind)
                finally:
                    child._streams[0]=original
                    if not original.closed:original.close()
    def test_half_init_close_failures_use_actual_stream_state(self):
        cases={'fail-before-release':1,'raise-after-closed':0,'unknown-close-state':1}
        for kind,expected in cases.items():
            with self.subTest(kind=kind):
                fixture=AdapterTests();fixture.setUp();self.addCleanup(fixture.tearDown)
                real_open=Path.open
                class Wrapper:
                    def __init__(self,stream):self.stream=stream
                    @property
                    def closed(self):
                        if kind=='unknown-close-state':raise OSError('closed state unknown')
                        return self.stream.closed
                    def close(self):
                        if kind=='raise-after-closed':
                            self.stream.close();raise OSError('close raised after descriptor released')
                        raise OSError('close fails before releasing descriptor')
                def fake_open(path,*args,**kwargs):
                    stream=real_open(path,*args,**kwargs)
                    return Wrapper(stream) if Path(path).name=='child.stdout.log' else stream
                fixture.adapter.launcher=lambda args,**kwargs:(_ for _ in ()).throw(OSError('synthetic launch failure'))
                try:
                    with patch.object(Path,'open',fake_open):
                        with self.assertRaises(OSError):fixture.adapter.spawn(fixture.root,receipt())
                    self.assertEqual(fixture.adapter.retained_resources()['streams'],expected,kind)
                    self.assertEqual(fixture.adapter._initialization_errors[-1]['primary'],'OSError',kind)
                finally:
                    for stream in fixture.adapter._unclosed_streams:
                        if not stream.stream.closed:stream.stream.close()
    def tearDown(self):
        for child in self.adapter._children.values():
            for stream in child._streams:
                if not stream.closed:stream.close()

class ControllerTests(unittest.TestCase):
    def setUp(self):
        self.fixture=AdapterTests();self.fixture.setUp();self.addCleanup(self.fixture.tearDown)
        f=self.fixture;self.case='normal';self.timeout=False;self.waits=0
        def launch(args,**kwargs):
            attempt=Path(args[3]);identifier=args[5]
            for name,value in five_fixtures.rewritten(self.case,identifier).items():
                p.write_json(attempt/name,value)
            f.calls.append((args,kwargs));return f.process
        def wait(handle,ms):
            self.waits+=1;f.queries.calls.append(('wait',handle,ms))
            if self.timeout and self.waits==1:f.clock.ms+=5000;return 258
            f.clock.ms+=2800 if self.waits==1 else 1;return 0
        f.adapter.launcher=launch;f.adapter.bundle_check=p.validate_bundle;f.queries.wait=wait
    def run_one(self):
        f=self.fixture;return p.run_attempt(f.adapter,receipt(),f.root/'journal')
    def test_candidate_runs_through_same_supervisor(self):
        result=self.run_one();f=self.fixture
        self.assertEqual(result['status'],'diagnostic_evidence_complete');self.assertEqual(result['valid_idle_samples'],0)
        self.assertTrue(result['diagnostics_summary']['identity_bound']);self.assertFalse(result['automatic_paste_allowed'])
        self.assertEqual(result['diagnostics_summary']['notification_dispatch_totals'],[1,0,0])
        self.assertTrue(f.process._handle.closed);self.assertEqual(f.adapter.retained_resources()['children'],0)
    def test_candidate_failure_is_only_a_failure_record(self):
        self.case='unknown';result=self.run_one()
        self.assertEqual(result['status'],'diagnostic_failure_recorded');self.assertFalse(result['automatic_paste_allowed'])
    def test_candidate_missing_fifth_file_is_not_accepted(self):
        original=self.fixture.adapter.launcher
        def drop_proof(args,**kwargs):
            child=original(args,**kwargs)
            (Path(args[3])/'registration-proof.json').unlink()
            return child
        self.fixture.adapter.launcher=drop_proof;result=self.run_one()
        self.assertEqual(result['status'],'stopped_error');self.assertNotIn('diagnostics_summary',result)
    def test_candidate_timeout_settles_without_success(self):
        self.timeout=True;result=self.run_one()
        self.assertEqual(result['status'],'stopped_error');self.assertIn(('terminate',22),self.fixture.queries.calls)
        self.assertFalse(result['observation_accepted']);self.assertTrue(self.fixture.process._handle.closed)
    def test_candidate_handle_close_failure_blocks_completion(self):
        self.fixture.process._handle.fail=True;result=self.run_one()
        self.assertEqual(result['status'],'stopped_child_cleanup');self.assertTrue(result['child_release_failed'])
    def test_candidate_retained_backend_handles_are_reported(self):
        self.fixture.queries.get_target=lambda pid:(_ for _ in ()).throw(OSError('fake target failure'))
        self.fixture.queries.retained_resources=lambda:1
        result=self.run_one()
        self.assertEqual(result.get('adapter_retained_resources',{}).get('backend_handles'),1)
        self.assertEqual(result['status'],'stopped_error')
    def test_retained_child_cannot_be_recorded_as_complete(self):
        self.fixture.adapter.release_child=lambda child:None
        result=self.run_one()
        self.assertEqual(result['status'],'stopped_adapter_cleanup')
    def test_release_close_failure_reports_held_stream_and_blocks(self):
        f=self.fixture;release=f.adapter.release_child;held={}
        class FailClose:
            def __init__(self,stream):self.stream=stream
            @property
            def closed(self):return self.stream.closed
            def close(self):raise OSError('synthetic stream close fails before releasing descriptor')
        def inject(child):
            held['stream']=child._streams[0]
            child._streams[0]=FailClose(child._streams[0])
            return release(child)
        try:
            with patch.object(f.adapter,'release_child',side_effect=inject):
                result=self.run_one()
            self.assertEqual(result['status'],'stopped_child_cleanup')
            self.assertTrue(result.get('child_release_failed'))
            ledger=result['adapter_retained_resources']
            self.assertEqual(ledger['streams'],1,
                'a stream still held after a failed close must appear in the streams ledger')
            self.assertEqual(ledger['children'],1)
            self.assertFalse(result['automatic_paste_allowed']);self.assertTrue(result['veto_latched'])
            self.assertFalse(held['stream'].closed)
            self.assertTrue(f.process._handle.closed);self.assertEqual(f.process._handle.closes,1)
        finally:
            if 'stream' in held and not held['stream'].closed:held['stream'].close()
if __name__=='__main__':unittest.main(verbosity=2)
