"""Owned-process candidate. Dependencies are explicit; system factory stays disabled."""
from contextlib import contextmanager
import math
import hashlib
from pathlib import Path
import platform
import subprocess
import threading
import uuid
SUBPROCESS_SHA='D2F73C7128A3931F74411B46352146BA85322A8DC8F12A721D4801DC43D9766E'
def check_runtime():
    if (platform.python_version()!='3.9.13'
            or hashlib.sha256(Path(subprocess.__file__).read_bytes()).hexdigest().upper()!=SUBPROCESS_SHA):
        raise RuntimeError('runtime_contract_mismatch')

class _Child:
    def __init__(self,process,streams):
        self._process=process;self._handle=process._handle;self._pid=process.pid;self._streams=streams
        self.state='open';self.birth=None;self.exit_observed=False;self.code=None;self.lock=threading.Lock()
    @property
    def pid(self):return self._pid

class CandidateAdapter:
    def __init__(self,root,probe,queries,launcher,clock,bundle_check):
        check_runtime()
        self.root=Path(root).resolve();self.probe=Path(probe)
        self.queries,self.launcher,self.clock,self.bundle_check=queries,launcher,clock,bundle_check
        self._children={};self._targets={};self._launched=False;self._launch_lock=threading.Lock()
        self._unreturned=[];self._unclosed_streams=[];self._initialization_errors=[]
    @classmethod
    def from_system(cls,*args,**kwargs):raise RuntimeError('live_execution_not_authorized')
    def now_utc(self):return self.clock.now_utc()
    def monotonic_ms(self):return self.clock.monotonic_ms()
    def delay_ms(self,value):self.clock.delay_ms(value)
    def announce(self,case):pass
    def get_target(self,pid):
        if type(pid) is not int or not 0<pid<2**32:raise ValueError('target_pid')
        private=self.queries.get_target(pid)
        view={key:private[key] for key in ('pid','created','alive')}
        self._targets[id(view)]=[view,private,'open',threading.Lock()]
        return view
    def _target(self,target):
        row=self._targets.get(id(target))
        if row is None or row[0] is not target:raise ValueError('unowned_target')
        return row
    @contextmanager
    def _target_operation(self,target):
        row=self._target(target)
        if not row[3].acquire(False):raise ValueError('target_busy')
        try:yield row
        finally:row[3].release()
    def release_target(self,target):
        with self._target_operation(target) as row:
            if row[2]=='closed':return
            if row[2]!='open':raise ValueError('target_close_failed')
            row[2]='closing'
            try:self.queries.release_target(row[1])
            except BaseException:row[2]='failed';raise
            row[2]='closed'
    def anchor(self,target):
        with self._target_operation(target) as row:
            if row[2]!='open':raise ValueError('target_closed')
            return self.queries.anchor(row[1])
    def spawn(self,attempt,proof):
        check_runtime()
        binding=self.bundle_check()
        if (type(binding) is not dict or binding.get('scope')!=proof.get('scope')
                or binding.get('round_id')!=proof.get('round_id')):raise ValueError('bundle_binding_unknown')
        identifier=proof['proof_id']
        if type(identifier) is not str or str(uuid.UUID(identifier))!=identifier or uuid.UUID(identifier).version!=4:
            raise ValueError('run_id')
        raw=Path(attempt);attempt=raw.resolve()
        if raw.is_symlink() or self.root not in attempt.parents or not attempt.is_dir():raise ValueError('attempt_path')
        if self.probe.is_symlink() or self.probe.resolve()!=self.root/'artifacts/header_probe.exe':raise ValueError('probe_path')
        if any((attempt/name).exists() for name in ('begin.json','result.json','diagnostics.json','capability.json','registration-proof.json')):
            raise ValueError('existing_evidence')
        with self._launch_lock:
            if self._launched:raise ValueError('adapter_launch_consumed')
            self._launched=True
        streams=[];process=None
        try:
            streams.append((attempt/'child.stdout.log').open('xb'));streams.append((attempt/'child.stderr.log').open('xb'))
            process=self.launcher([str(self.probe),'--observe','--out-dir',str(attempt),'--run-id',identifier],
                stdin=-3,stdout=streams[0],stderr=streams[1],creationflags=0x08000000,shell=False,close_fds=True)
            child=_Child(process,streams);self._children[id(child)]=child
            return child
        except BaseException as primary:
            if process is not None:self._unreturned.append(process)
            cleanup_errors=[]
            for stream in streams:
                try:stream.close()
                except BaseException as error:
                    self._unclosed_streams.append(stream);cleanup_errors.append(type(error).__name__)
            self._initialization_errors.append({'primary':type(primary).__name__,'cleanup':cleanup_errors})
            raise
    def _child(self,child):
        if self._children.get(id(child)) is not child:raise ValueError('unowned_child')
        return child
    @contextmanager
    def _operation(self,child):
        check_runtime()
        child=self._child(child)
        if not child.lock.acquire(False):raise ValueError('child_busy')
        try:
            if child.state!='open':raise ValueError('child_closed_or_failed')
            if child._process._handle is not child._handle or getattr(child._handle,'closed',False):raise ValueError('held_handle_changed')
            yield child
        finally:child.lock.release()
    def _creation(self,child):
        value=str(self.queries.created(int(child._handle)))
        if not value.isascii() or not value.isdecimal() or str(int(value))!=value or not 0<int(value)<2**64:
            raise ValueError('child_creation')
        if child.birth is not None and child.birth!=value:raise ValueError('child_identity_changed')
        child.birth=value;return value
    def created(self,child):
        with self._operation(child):return self._creation(child)
    def wait(self,child,timeout):
        if type(timeout) not in (int,float) or not math.isfinite(timeout) or not 0<=timeout<=5:
            raise ValueError('wait_budget')
        with self._operation(child):
            if child.exit_observed:return child.code
            status=self.queries.wait(int(child._handle),int(timeout*1000))
            if status==258:raise subprocess.TimeoutExpired('owned_header_probe',timeout)
            if status==0xFFFFFFFF:raise OSError('wait_failed')
            if type(status) is not int or status!=0:raise ValueError('unknown_wait_result')
            code=self.queries.exit_code(int(child._handle))
            if type(code) is not int or not 0<=code<2**32:raise ValueError('exit_code_type')
            child.code=code;child.exit_observed=True;child._process.returncode=code
            return code
    def terminate_owned(self,child):
        with self._operation(child):
            if child.birth is None:raise ValueError('child_identity_unproven')
            self._creation(child)
            if not child.exit_observed:self.queries.terminate(int(child._handle))
    def release_child(self,child):
        child=self._child(child)
        if child.state=='closed':return
        with self._operation(child):
            if not child.exit_observed:raise ValueError('exit_unconfirmed')
            child.state='closing';failure=None
            for stream in child._streams:
                try:stream.close()
                except BaseException as error:
                    if failure is None:failure=error
            try:child._handle.Close()
            except BaseException as error:
                if failure is None:failure=error
            child.state='failed' if failure else 'closed'
            if failure:raise failure
    def retained_resources(self):
        def held(stream):
            try:return not stream.closed
            except BaseException:return True
        open_streams=set()
        for child in self._children.values():
            for stream in child._streams:
                if held(stream):open_streams.add(id(stream))
        for stream in self._unclosed_streams:
            if held(stream):open_streams.add(id(stream))
        return {'children':sum(child.state!='closed' for child in self._children.values()),
                'targets':sum(row[2]!='closed' for row in self._targets.values()),
                'unreturned_processes':len(self._unreturned),'streams':len(open_streams),
                'backend_handles':getattr(self.queries,'retained_resources',lambda:0)()}
