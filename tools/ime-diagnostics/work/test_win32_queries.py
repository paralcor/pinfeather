from types import SimpleNamespace
import unittest
from win32_queries import Win32Queries
class DWORD:
    def __init__(self):self.value=0
class FILETIME:
    def __init__(self):self.dwHighDateTime=0;self.dwLowDateTime=0
class FakeC:
    sizes={int:8,DWORD:4,FILETIME:8}
    @staticmethod
    def sizeof(value):return FakeC.sizes[value]
    @staticmethod
    def POINTER(value):return ('pointer',value)
    @staticmethod
    def byref(value):return value
    @staticmethod
    def get_last_error():return 5
class Function:
    def __init__(self,fn):self.fn=fn;self.calls=[]
    def __call__(self,*args):self.calls.append(args);return self.fn(*args)
class ApiTests(unittest.TestCase):
    def setUp(self):
        self.state=258;self.fail_time=False;self.close_ok=True;self.exit=2
        def times(handle,created,exit,kernel,user):
            created.dwHighDateTime=3;created.dwLowDateTime=7;return not self.fail_time
        def code(handle,out):out.value=self.exit;return 1
        self.kernel=SimpleNamespace(OpenProcess=Function(lambda *args:11),GetProcessTimes=Function(times),
            WaitForSingleObject=Function(lambda *args:self.state),GetExitCodeProcess=Function(code),
            TerminateProcess=Function(lambda *args:1),CloseHandle=Function(lambda *args:self.close_ok))
        def thread(hwnd,out):out.value=101;return 301
        self.user=SimpleNamespace(GetForegroundWindow=Function(lambda:201),GetWindowThreadProcessId=Function(thread))
        self.types=SimpleNamespace(HANDLE=int,DWORD=DWORD,FILETIME=FILETIME,BOOL=bool,UINT=DWORD,HWND=int)
        self.api=Win32Queries(FakeC,self.types,self.kernel,self.user)
    def test_abi_and_signatures(self):
        self.assertEqual(self.kernel.WaitForSingleObject.restype,DWORD)
        self.assertEqual(self.kernel.GetProcessTimes.argtypes,[int]+[('pointer',FILETIME)]*4)
        self.assertEqual(self.user.GetForegroundWindow.restype,int)
        bad=SimpleNamespace(sizeof=lambda value:4,POINTER=FakeC.POINTER,byref=FakeC.byref,get_last_error=FakeC.get_last_error)
        with self.assertRaisesRegex(ValueError,'x64_abi_required'):Win32Queries(bad,self.types,self.kernel,self.user)
    def test_creation_filetime_and_access_mask(self):
        target=self.api.get_target(101)
        self.assertEqual(target['created'],(3<<32)|7);self.assertTrue(target['alive'])
        self.assertEqual(self.kernel.OpenProcess.calls[0],(0x101000,False,101))
    def test_wait_failed_and_unknown_not_alive(self):
        self.state=0xFFFFFFFF
        with self.assertRaises(OSError):self.api.get_target(101)
        self.assertEqual(self.kernel.CloseHandle.calls,[(11,)])
        self.state=128
        with self.assertRaises(ValueError):self.api.get_target(101)
    def test_exit_read_and_terminate_exact_handle(self):
        self.assertEqual(self.api.exit_code(22),2);self.api.terminate(22)
        self.assertEqual(self.kernel.TerminateProcess.calls,[(22,1)])
    def test_partial_target_initialization_cleanup_keeps_first_error(self):
        self.fail_time=True;self.close_ok=False
        with self.assertRaises(OSError) as caught:self.api.get_target(101)
        self.assertIn('creation_query_failed',str(caught.exception))
        self.assertEqual(caught.exception.cleanup_error_type,'OSError');self.assertEqual(self.api.retained_resources(),1)
    def test_dead_target_does_not_query_foreground(self):
        self.state=0;target=self.api.get_target(101);anchor=self.api.anchor(target)
        self.assertFalse(anchor['alive']);self.assertEqual(self.user.GetForegroundWindow.calls,[])
    def test_live_target_context_is_metadata_only(self):
        target=self.api.get_target(101);anchor=self.api.anchor(target)
        self.assertEqual(set(anchor),{'pid','created','alive','hwnd','thread'})
        self.assertEqual(anchor['pid'],101)
    def test_no_system_binding_factory(self):
        with self.assertRaisesRegex(RuntimeError,'live_execution_not_authorized'):Win32Queries.from_system()
if __name__=='__main__':unittest.main(verbosity=2)
