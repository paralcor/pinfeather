"""Win32 contract wrapper with injected ctypes/types/DLLs; no implicit system loading."""
class Win32Queries:
    def __init__(self,c,w,kernel,user):
        self.c,self.w,self.kernel,self.user=c,w,kernel,user
        if c.sizeof(w.HANDLE)!=8 or c.sizeof(w.DWORD)!=4 or c.sizeof(w.FILETIME)!=8:
            raise ValueError('x64_abi_required')
        pointer=c.POINTER
        signatures={
            'OpenProcess':([w.DWORD,w.BOOL,w.DWORD],w.HANDLE),
            'GetProcessTimes':([w.HANDLE]+[pointer(w.FILETIME)]*4,w.BOOL),
            'WaitForSingleObject':([w.HANDLE,w.DWORD],w.DWORD),
            'GetExitCodeProcess':([w.HANDLE,pointer(w.DWORD)],w.BOOL),
            'TerminateProcess':([w.HANDLE,w.UINT],w.BOOL),
            'CloseHandle':([w.HANDLE],w.BOOL)}
        for name,(args,result) in signatures.items():
            fn=getattr(kernel,name);fn.argtypes=args;fn.restype=result
        user.GetForegroundWindow.argtypes=[];user.GetForegroundWindow.restype=w.HWND
        user.GetWindowThreadProcessId.argtypes=[w.HWND,pointer(w.DWORD)]
        user.GetWindowThreadProcessId.restype=w.DWORD
        self._retained=[]
    @classmethod
    def from_system(cls,*args,**kwargs):raise RuntimeError('live_execution_not_authorized')
    def _must(self,result,code):
        if not result:raise OSError(self.c.get_last_error(),code)
    def created(self,handle):
        fields=[self.w.FILETIME() for _ in range(4)]
        self._must(self.kernel.GetProcessTimes(handle,*(self.c.byref(field) for field in fields)),'creation_query_failed')
        return (fields[0].dwHighDateTime<<32)|fields[0].dwLowDateTime
    def wait(self,handle,ms):
        result=self.kernel.WaitForSingleObject(handle,ms)
        if result==0xFFFFFFFF:raise OSError(self.c.get_last_error(),'wait_failed')
        return result
    def exit_code(self,handle):
        code=self.w.DWORD();self._must(self.kernel.GetExitCodeProcess(handle,self.c.byref(code)),'exit_code_failed')
        return code.value
    def terminate(self,handle):self._must(self.kernel.TerminateProcess(handle,1),'terminate_failed')
    def _alive(self,handle):
        state=self.wait(handle,0)
        if state not in (0,258):raise ValueError('unknown_process_state')
        return state==258
    def get_target(self,pid):
        handle=self.kernel.OpenProcess(0x1000|0x100000,False,pid)
        self._must(handle,'target_open_failed')
        try:return dict(pid=pid,created=self.created(handle),alive=self._alive(handle),handle=handle)
        except BaseException as error:
            try:self._must(self.kernel.CloseHandle(handle),'target_close_failed')
            except BaseException as cleanup:
                self._retained.append(handle);error.cleanup_error_type=type(cleanup).__name__
            raise
    def release_target(self,target):self._must(self.kernel.CloseHandle(target['handle']),'target_close_failed')
    def anchor(self,target):
        created=self.created(target['handle']);alive=self._alive(target['handle'])
        if not alive:return dict(pid=target['pid'],created=created,alive=False,hwnd=0,thread=0)
        hwnd=self.user.GetForegroundWindow();pid=self.w.DWORD()
        if not hwnd:raise ValueError('foreground_unknown')
        thread=self.user.GetWindowThreadProcessId(hwnd,self.c.byref(pid))
        if not thread or not pid.value:raise ValueError('foreground_identity_unknown')
        return dict(pid=pid.value,created=created,alive=True,hwnd=int(hwnd),thread=thread)
    def retained_resources(self):return len(self._retained)
