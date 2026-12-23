import ctypes
from ctypes import wintypes
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import Mock,patch
import uuid

import native_wiring as wiring
import five_fixtures
import supervise as p
from test_adapter import Clock,Handle
from test_parent_five import CREATED,CHILD_CREATED,receipt
from test_win32_queries import Function
from win32_queries import Win32Queries

class World:
    def __init__(self):
        self.clock=Clock();self.loads=[];self.launches=[];self.waits=0;self.mode='normal';self.case='normal'
        self.target_birth=int(CREATED);self.exit_code=2;self.close_ok=True
        self.child=SimpleNamespace(pid=404,_handle=Handle(22),returncode=None)
        def times(handle,created,exit,kernel,user):
            birth=self.target_birth if handle==11 else int(CHILD_CREATED)
            created._obj.dwHighDateTime=birth>>32;created._obj.dwLowDateTime=birth&0xFFFFFFFF
            return 1
        def wait(handle,ms):
            if handle==11:return 258
            self.waits+=1
            if self.waits==1 and self.mode=='timeout':self.clock.ms+=5000;return 258
            if self.waits==1 and self.mode=='wait_failed':return 0xFFFFFFFF
            self.clock.ms+=2800 if self.waits==1 else 1;return 0
        def code(handle,out):out._obj.value=self.exit_code;return 1
        self.kernel=SimpleNamespace(OpenProcess=Function(lambda *args:11),GetProcessTimes=Function(times),
            WaitForSingleObject=Function(wait),GetExitCodeProcess=Function(code),
            TerminateProcess=Function(lambda *args:1),CloseHandle=Function(lambda handle:self.close_ok))
        def thread(hwnd,out):out._obj.value=101;return 301
        self.user=SimpleNamespace(GetForegroundWindow=Function(lambda:201),GetWindowThreadProcessId=Function(thread))
    def load(self,name,**kwargs):
        self.loads.append((name,kwargs))
        if self.mode=='dll_failure' and name=='user32.dll':raise OSError('fake DLL failure')
        return self.kernel if name=='kernel32.dll' else self.user
    def launch(self,args,**kwargs):
        self.launches.append((args,kwargs));attempt=Path(args[args.index('--out-dir')+1]);run_id=args[args.index('--run-id')+1]
        for name,value in five_fixtures.rewritten(self.case,run_id).items():
            p.write_json(attempt/name,value)
        return self.child
    def bind(self):return wiring.bind_candidate(dll_loader=self.load,process_factory=self.launch,clock=self.clock)

class WiringTests(unittest.TestCase):
    def setUp(self):self.world=World()
    def run_one(self,adapter):
        return p.run_attempt(adapter,receipt(),p.ROOT/'wiring-tests'/uuid.uuid4().hex)
    def test_real_wrappers_and_supervisor_share_the_held_fake_process(self):
        adapter=self.world.bind();result=self.run_one(adapter)
        self.assertIsInstance(adapter.queries,Win32Queries)
        self.assertEqual(result['status'],'diagnostic_evidence_complete')
        self.assertFalse(result['automatic_paste_allowed']);self.assertEqual(result['valid_idle_samples'],0)
        self.assertTrue(result['diagnostics_summary']['identity_bound'])
        self.assertEqual(result['diagnostics_summary']['notification_dispatch_totals'],[1,0,0])
        self.assertTrue(self.world.child._handle.closed)
        self.assertEqual(len(self.world.launches),1)
        self.assertTrue(all(value==0 for value in adapter.retained_resources().values()))
    def test_dll_loader_uses_system32_and_cached_last_error_contract(self):
        adapter=self.world.bind()
        self.assertEqual(self.world.loads,[(name,dict(use_last_error=True,winmode=0x800))
                                         for name in ('kernel32.dll','user32.dll')])
        self.assertEqual(adapter.queries.kernel.GetProcessTimes.argtypes,
                         [wintypes.HANDLE]+[ctypes.POINTER(wintypes.FILETIME)]*4)
        self.assertEqual(adapter.queries.kernel.WaitForSingleObject.restype,wintypes.DWORD)
        self.assertEqual(adapter.queries.user.GetForegroundWindow.restype,wintypes.HWND)
        self.assertEqual(self.world.kernel.OpenProcess.calls,[])
        self.assertEqual(self.world.user.GetForegroundWindow.calls,[])
    def test_runtime_failure_precedes_dll_loading(self):
        with patch('process_adapter.platform.python_version',return_value='0.0.0'):
            with self.assertRaisesRegex(RuntimeError,'runtime_contract_mismatch'):self.world.bind()
        self.assertEqual(self.world.loads,[]);self.assertEqual(self.world.launches,[])
    def test_bundle_drift_precedes_dll_loading(self):
        shadow=p.ROOT/'wiring-tests'/uuid.uuid4().hex;shadow.mkdir(parents=True)
        for name in ('BUNDLE.json',*p.BUNDLE_FILES):
            target=shadow/name;target.parent.mkdir(parents=True,exist_ok=True)
            target.write_bytes((p.ROOT/name).read_bytes())
        path=shadow/'native_wiring.py';path.write_bytes(path.read_bytes()+b'\n# fake drift\n')
        with patch.object(p,'ROOT',shadow):
            with self.assertRaisesRegex(ValueError,'bundle_drift'):self.world.bind()
        self.assertEqual(self.world.loads,[]);self.assertEqual(self.world.launches,[])
    def test_partial_dll_failure_never_opens_target_or_launches(self):
        self.world.mode='dll_failure'
        with self.assertRaisesRegex(OSError,'fake DLL failure'):self.world.bind()
        self.assertEqual(len(self.world.loads),2);self.assertEqual(self.world.launches,[])
        self.assertEqual(self.world.kernel.OpenProcess.calls,[])
    def test_explicit_dependencies_and_clock_are_required(self):
        with self.assertRaises(TypeError):wiring.bind_candidate()
        with self.assertRaisesRegex(ValueError,'explicit_dependencies_required'):
            wiring.bind_candidate(dll_loader=None,process_factory=self.world.launch,clock=self.world.clock)
        with self.assertRaisesRegex(ValueError,'clock_contract'):
            wiring.bind_candidate(dll_loader=self.world.load,process_factory=self.world.launch,clock=None)
        self.assertEqual(self.world.loads,[]);self.assertEqual(self.world.launches,[])
    def test_system_entry_points_remain_disabled(self):
        from process_adapter import CandidateAdapter
        with patch.object(ctypes,'WinDLL',side_effect=AssertionError('real DLL loading')):
            for factory in (CandidateAdapter.from_system,Win32Queries.from_system,p.NativeParent):
                with self.subTest(factory=factory.__name__),self.assertRaisesRegex(RuntimeError,'live_execution_not_authorized'):
                    factory()
        self.assertEqual(self.world.loads,[]);self.assertEqual(self.world.launches,[])
    def test_timeout_terminates_only_held_fake_child_and_stays_failed(self):
        self.world.mode='timeout';adapter=self.world.bind();result=self.run_one(adapter)
        self.assertEqual(result['status'],'stopped_error');self.assertFalse(result['observation_accepted'])
        self.assertEqual(self.world.kernel.TerminateProcess.calls,[(22,1)])
        waits=[args[1] for args in self.world.kernel.WaitForSingleObject.calls if args[0]==22]
        self.assertEqual(waits,[5000,2000]);self.assertTrue(self.world.child._handle.closed)
    def test_failed_wait_uses_owned_failure_settlement_without_promotion(self):
        self.world.mode='wait_failed';adapter=self.world.bind();result=self.run_one(adapter)
        self.assertEqual(result['status'],'stopped_error');self.assertEqual(result['error_type'],'OSError')
        self.assertEqual(self.world.kernel.TerminateProcess.calls,[(22,1)])
        self.assertFalse(result['automatic_paste_allowed']);self.assertTrue(self.world.child._handle.closed)
    def test_unexpected_exit_is_not_rescued_by_fixtures(self):
        self.world.exit_code=0;adapter=self.world.bind();result=self.run_one(adapter)
        self.assertEqual(result['status'],'stopped_error');self.assertEqual(result['child_exit_code'],0)
        self.assertEqual(result['diagnostics_status'],'validated');self.assertFalse(result['observation_accepted'])
        self.assertEqual(self.world.kernel.TerminateProcess.calls,[])
    def test_target_identity_mismatch_never_launches(self):
        self.world.target_birth+=1;adapter=self.world.bind();result=self.run_one(adapter)
        self.assertEqual(result['status'],'stopped_error');self.assertEqual(result['failure_stage'],'target_identity')
        self.assertEqual(self.world.launches,[]);self.assertEqual(self.world.kernel.CloseHandle.calls,[(11,)])
        self.assertTrue(all(value==0 for value in adapter.retained_resources().values()))
    def test_target_close_failure_remains_in_adapter_ledger(self):
        self.world.close_ok=False;adapter=self.world.bind();result=self.run_one(adapter)
        self.assertEqual(result['status'],'stopped_target_cleanup');self.assertTrue(result['target_release_failed'])
        self.assertEqual(result['adapter_retained_resources']['targets'],1)
        self.assertFalse(result['automatic_paste_allowed'])
    def test_child_close_failure_remains_in_adapter_ledger(self):
        self.world.child._handle.fail=True;adapter=self.world.bind();result=self.run_one(adapter)
        self.assertEqual(result['status'],'stopped_child_cleanup');self.assertTrue(result['child_release_failed'])
        self.assertEqual(result['adapter_retained_resources']['children'],1)
        self.assertEqual(self.world.child._handle.closes,1)
    def test_fatal_notification_stays_a_denied_diagnostic_record(self):
        self.world.case='unknown';adapter=self.world.bind();result=self.run_one(adapter)
        self.assertEqual(result['status'],'diagnostic_failure_recorded')
        self.assertFalse(result['registration_verified']);self.assertFalse(result['coverage_validated'])
        self.assertTrue(result['veto_latched']);self.assertEqual(result['ime_judgement'],'none')
    def test_missing_fifth_file_stops_the_shared_wired_path(self):
        original=self.world.launch
        def drop_proof(args,**kwargs):
            child=original(args,**kwargs)
            (Path(args[args.index('--out-dir')+1])/'registration-proof.json').unlink()
            return child
        self.world.launch=drop_proof;adapter=self.world.bind();result=self.run_one(adapter)
        self.assertEqual(result['status'],'stopped_error');self.assertNotIn('diagnostics_summary',result)

class ClockTests(unittest.TestCase):
    def test_utc_and_monotonic_sources_are_separate(self):
        from test_parent_five import NOW
        utc=Mock(return_value=NOW)
        with patch.object(wiring,'datetime',SimpleNamespace(now=utc)),patch.object(wiring.time,'monotonic_ns',return_value=1234567890):
            clock=wiring.NativeClock();self.assertEqual(clock.now_utc(),NOW)
            self.assertEqual(clock.monotonic_ms(),1234);utc.assert_called_once_with(wiring.timezone.utc)
    def test_delay_is_bounded_and_uses_milliseconds(self):
        with patch.object(wiring.time,'sleep') as sleep:
            clock=wiring.NativeClock();clock.delay_ms(8000);sleep.assert_called_once_with(8.0)
            for bad in (-1,8001,True,0.5,float('inf')):
                with self.subTest(value=bad),self.assertRaisesRegex(ValueError,'delay_budget'):clock.delay_ms(bad)
            sleep.assert_called_once_with(8.0)
