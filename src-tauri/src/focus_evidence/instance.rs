//! Lifetime only: no foreground, watch policy, eligibility or UIA query.
use crate::auto_paste::Target;
use std::os::windows::io::{OwnedHandle,FromRawHandle,AsRawHandle};
use windows_sys::Win32::{Foundation::*,System::Threading::*,UI::WindowsAndMessaging::*};
#[derive(Clone)]
struct Facts {alive:bool,created:u64,window_live:bool,focus_live:bool,pid:u32,tid:u32,focus_pid:u32,focus_tid:u32,root:usize}
impl Facts {
    fn matches(&self, target: &Target) -> bool {
        self.alive
            && self.created == target.created
            && self.window_live
            && self.focus_live
            && self.pid == target.pid
            && self.tid == target.tid
            && self.focus_pid == target.pid
            && self.focus_tid != 0
            && self.focus_tid == target.tid
            && self.root == target.window
    }
}
pub(crate) struct Instance {target:Target,process:OwnedHandle}
impl Instance {
    pub(crate) fn capture(target:&Target)->Option<Self>{
        let raw=unsafe{OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION|0x00100000,0,target.pid)};if raw.is_null(){return None;}
        let value=Self{target:target.clone(),process:unsafe{OwnedHandle::from_raw_handle(raw)}};value.valid().then_some(value)
    }
    pub(crate) fn valid(&self)->bool{
        let t=&self.target;let mut created:FILETIME=unsafe{std::mem::zeroed()};let mut exit=created;let mut kernel=created;let mut user=created;
        let raw=self.process.as_raw_handle();if unsafe{WaitForSingleObject(raw,0)}!=WAIT_TIMEOUT||unsafe{GetProcessTimes(raw,&mut created,&mut exit,&mut kernel,&mut user)}==0{return false;}
        let window=t.window as HWND;let focus=t.focus as HWND;let mut pid=0;let mut focus_pid=0;
        let tid=unsafe{GetWindowThreadProcessId(window,&mut pid)};let focus_tid=unsafe{GetWindowThreadProcessId(focus,&mut focus_pid)};
        let facts=unsafe{Facts{alive:true,created:((created.dwHighDateTime as u64)<<32)|created.dwLowDateTime as u64,window_live:IsWindow(window)!=0,focus_live:IsWindow(focus)!=0,pid,tid,focus_pid,focus_tid,root:GetAncestor(focus,GA_ROOT) as usize}};
        facts.matches(t)&&unsafe{WaitForSingleObject(raw,0)}==WAIT_TIMEOUT
    }
}

#[cfg(test)]mod tests {
    use super::*;
    #[test]fn focus_instance_consumer_rejects_process_window_and_thread_mismatches(){
        let t=Target{window:1,focus:2,pid:3,tid:4,created:5,control:vec![6]};let good=Facts{alive:true,created:5,window_live:true,focus_live:true,pid:3,tid:4,focus_pid:3,focus_tid:4,root:1};
        assert!(good.matches(&t));
        for field in 0..9{let mut f=good.clone();match field{0=>f.alive=false,1=>f.created=99,2=>f.window_live=false,3=>f.focus_live=false,4=>f.pid=99,5=>f.tid=99,6=>f.focus_pid=99,7=>f.focus_tid=0,_=>f.root=99};assert!(!f.matches(&t),"{field}");}
        let wrong_focus_thread = Facts { focus_tid: 99, ..good };
        assert!(!wrong_focus_thread.matches(&t), "a live focus window must still have the captured thread");
    }
}
