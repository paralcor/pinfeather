"""Explicit-dependency native wiring; field_entry owns the single-run authorization gate."""
import ctypes
from ctypes import wintypes
from datetime import datetime,timezone
import time

from process_adapter import CandidateAdapter,check_runtime
from win32_queries import Win32Queries
import supervise

class NativeClock:
    def now_utc(self):return datetime.now(timezone.utc)
    def monotonic_ms(self):return time.monotonic_ns()//1000000
    def delay_ms(self,value):
        if type(value) is not int or not 0<=value<=8000:raise ValueError('delay_budget')
        time.sleep(value/1000)

def bind_candidate(*,dll_loader,process_factory,clock):
    if not callable(dll_loader) or not callable(process_factory):raise ValueError('explicit_dependencies_required')
    if any(not callable(getattr(clock,name,None)) for name in ('now_utc','monotonic_ms','delay_ms')):
        raise ValueError('clock_contract')
    check_runtime()
    supervise.validate_bundle()
    kernel=dll_loader('kernel32.dll',use_last_error=True,winmode=0x800)
    user=dll_loader('user32.dll',use_last_error=True,winmode=0x800)
    queries=Win32Queries(ctypes,wintypes,kernel,user)
    return CandidateAdapter(supervise.ROOT,supervise.ROOT/'artifacts/header_probe.exe',queries,
                            process_factory,clock,supervise.validate_bundle)
