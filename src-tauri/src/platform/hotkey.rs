//! A single owning thread registers, polls and unregisters the thread hotkey.
use std::{
    sync::{Arc, Mutex, mpsc::{self, SyncSender}, atomic::{AtomicBool, Ordering}},
    thread::JoinHandle,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, ERROR_HOTKEY_NOT_REGISTERED, GetLastError},
    System::SystemInformation::GetTickCount,
    UI::{
        Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey},
        WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_HOTKEY},
    },
};
use crate::contracts::{ContractError, ContractResult, ErrorCode, HotkeyBinding, HotkeyModifiers};

pub(crate) type SaveBinding = Box<dyn FnOnce(&mut dyn FnMut() -> bool) -> ContractResult<()> + Send>;

pub(crate) trait HotkeyApi: Send {
    fn register(&mut self) -> Result<(), String>;
    fn poll(&mut self) -> Result<bool, String>;
    fn trigger(&self) -> u32 { 0 }
    fn poll_measured(&mut self) -> Result<Vec<u64>, String> {
        if self.poll()? {
            use crate::measurement::Clock;
            Ok(vec![crate::measurement::Qpc.now().map_err(|_| "measurement clock failed")?])
        } else {
            Ok(Vec::new())
        }
    }
    fn unregister(&mut self) -> Result<(), String>;
    fn rebind(&mut self, _binding: HotkeyBinding, _save: SaveBinding) -> ContractResult<()> {
        Err(unavailable())
    }
}

fn unavailable() -> ContractError {
    ContractError::new(ErrorCode::ShortcutUnavailable, "快捷键服务不可用。可使用主窗口入口。")
}

#[derive(Clone)]
pub(crate) struct BindingControl {
    commands: SyncSender<Command>,
    stopping: Arc<AtomicBool>,
}

impl BindingControl {
    pub(crate) fn apply(&self, binding: HotkeyBinding, save: SaveBinding) -> ContractResult<()> {
        if self.stopping.load(Ordering::Acquire) { return Err(unavailable()); }
        let (reply, result) = mpsc::channel();
        self.commands.try_send(Command::Apply(binding, save, reply)).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => ContractError::new(ErrorCode::Busy, "正在更换快捷键，请稍后重试。"),
            mpsc::TrySendError::Disconnected(_) => unavailable(),
        })?;
        // A reply confirms the storage and registration outcome. Timing out an admitted write
        // would let the UI report failure while the owner can still commit the binding.
        result.recv().map_err(|_| unavailable())?
    }
}

enum Command {
    Stop(mpsc::Sender<Result<(), String>>),
    Apply(HotkeyBinding, SaveBinding, mpsc::Sender<ContractResult<()>>),
}

struct OwnedThread {
    control: BindingControl,
    thread: JoinHandle<()>,
}
static RETAINED: Mutex<Vec<OwnedThread>> = Mutex::new(Vec::new());

pub(crate) struct HotkeyOwner {
    owned: Option<OwnedThread>,
    cleanup_failed: bool,
}

impl HotkeyOwner {
    pub(crate) fn start(api: Box<dyn HotkeyApi>, dispatch: Arc<dyn Fn() + Send + Sync>, failure: Arc<dyn Fn(String) + Send + Sync>) -> (Self, Result<(), String>) {
        Self::start_with_budget(api, dispatch, failure, Duration::from_secs(3))
    }

    pub(crate) fn start_product(
        binding: HotkeyBinding,
        dispatch: Arc<dyn Fn(u32) + Send + Sync>,
        measured: Option<Arc<dyn Fn(Vec<u64>) + Send + Sync>>,
        failure: Arc<dyn Fn(String) + Send + Sync>,
    ) -> (Self, Result<(), String>) {
        Self::start_internal(Box::new(WindowsHotkey::new(binding)), dispatch, measured, failure, Duration::from_secs(3), true)
    }

    fn start_with_budget(api: Box<dyn HotkeyApi>, dispatch: Arc<dyn Fn() + Send + Sync>, failure: Arc<dyn Fn(String) + Send + Sync>, startup: Duration) -> (Self, Result<(), String>) {
        Self::start_internal(api, Arc::new(move |_| dispatch()), None, failure, startup, false)
    }

    fn start_internal(
        mut api: Box<dyn HotkeyApi>,
        dispatch: Arc<dyn Fn(u32) + Send + Sync>,
        measured: Option<Arc<dyn Fn(Vec<u64>) + Send + Sync>>,
        failure: Arc<dyn Fn(String) + Send + Sync>,
        startup: Duration,
        recoverable: bool,
    ) -> (Self, Result<(), String>) {
        let (commands, rx) = mpsc::sync_channel(1);
        let (tx, ready) = mpsc::sync_channel(1);
        let stopping = Arc::new(AtomicBool::new(false));
        let flag = stopping.clone();
        let thread = std::thread::Builder::new().name("manual-panel-hotkey".into()).spawn(move || {
            let registered = api.register();
            let failed = registered.is_err();
            let _ = tx.send(registered);
            if failed && !recoverable { return; }
            loop {
                match rx.recv_timeout(Duration::from_millis(15)) {
                    Ok(Command::Apply(binding, save, reply)) => {
                        let result = if flag.load(Ordering::Acquire) { Err(unavailable()) } else { api.rebind(binding, save) };
                        let _ = reply.send(result);
                    }
                    Ok(Command::Stop(reply)) => {
                        let result = api.unregister();
                        let done = result.is_ok();
                        let _ = reply.send(result);
                        if done { return; }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        flag.store(true, Ordering::Release);
                        if api.unregister().is_ok() { return; }
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                if flag.load(Ordering::Acquire) { continue; }
                let error = if let Some(callback) = &measured {
                    // The measured panel uses empty polls to retire expired native tickets.
                    api.poll_measured().map(|ticks| callback(ticks)).err()
                } else {
                    api.poll().map(|pressed| { if pressed { dispatch(api.trigger()); } }).err()
                };
                if let Some(error) = error {
                    flag.store(true, Ordering::Release);
                    failure(error);
                }
            }
        });
        let Ok(thread) = thread else {
            return (Self { owned: None, cleanup_failed: false }, Err("快捷键线程创建失败。".into()));
        };
        let control = BindingControl { commands, stopping };
        let result = match ready.recv_timeout(startup) {
            Ok(result) => result,
            Err(_) => {
                control.stopping.store(true, Ordering::Release);
                Err("快捷键线程启动未确认。".into())
            }
        };
        let owner = Self { owned: Some(OwnedThread { control, thread }), cleanup_failed: false };
        (owner, result)
    }

    pub(crate) fn control(&self) -> Option<BindingControl> {
        self.owned.as_ref().map(|owned| owned.control.clone())
    }

    pub(crate) fn stop(&mut self, budget: Duration) -> Result<(), String> {
        self.stop_until(Instant::now() + budget)
    }

    pub(crate) fn stop_until(&mut self, deadline: Instant) -> Result<(), String> {
        if self.cleanup_failed { return Err("快捷键线程回收曾失败，保留退出失败状态。".into()); }
        let Some(owned) = self.owned.as_ref() else { return Ok(()); };
        owned.control.stopping.store(true, Ordering::Release);
        while !owned.thread.is_finished() {
            let (tx, rx) = mpsc::channel();
            match owned.control.commands.try_send(Command::Stop(tx)) {
                Ok(()) => {
                    match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                        Ok(result) => result?,
                        Err(mpsc::RecvTimeoutError::Disconnected) => {}
                        Err(mpsc::RecvTimeoutError::Timeout) => return Err("快捷键停止未完成。".into()),
                    }
                    break;
                }
                Err(mpsc::TrySendError::Disconnected(_)) => break,
                Err(mpsc::TrySendError::Full(_)) => {
                    if Instant::now() >= deadline { return Err("快捷键停止请求未接纳。".into()); }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        while !owned.thread.is_finished() {
            if Instant::now() >= deadline { return Err("快捷键线程仍归宿主所有，退出未完成。".into()); }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.owned.take().unwrap().thread.join().map_err(|_| {
            self.cleanup_failed = true;
            "快捷键线程异常退出。".into()
        })
    }
    #[cfg(test)]
    fn retains_thread(&self) -> bool { self.owned.is_some() }
}

impl Drop for HotkeyOwner {
    fn drop(&mut self) {
        if self.stop(Duration::from_millis(100)).is_err() {
            if let Some(owned) = self.owned.take() {
                RETAINED.lock().unwrap_or_else(|e| e.into_inner()).push(owned);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Registration {
    id: i32,
    binding: HotkeyBinding,
}

impl Registration {
    fn accepts(self, message: &MSG, activated_at: Option<u32>) -> bool {
        message.message == WM_HOTKEY && message.wParam == self.id as usize
            // Candidate presses queued while saving are discarded along with old IDs.
            && activated_at.is_none_or(|activated| (message.time.wrapping_sub(activated) as i32) > 0)
    }
}

pub(crate) struct WindowsHotkey {
    initial: HotkeyBinding,
    active: Option<Registration>,
    next_id: i32,
    retired: Option<i32>,
    activated_at: Option<u32>,
}

impl Default for WindowsHotkey {
    fn default() -> Self { Self::new(HotkeyBinding::default()) }
}

impl WindowsHotkey {
    fn new(initial: HotkeyBinding) -> Self {
        Self { initial, active: None, next_id: 1, retired: None, activated_at: None }
    }

    fn reserve(&mut self, binding: HotkeyBinding) -> ContractResult<Registration> {
        let id = self.next_id;
        if id > 0xbfff {
            return Err(ContractError::new(ErrorCode::CapacityExceeded, "快捷键更换次数已达上限，请重新启动片羽。"));
        }
        let modifiers = match binding.modifiers {
            HotkeyModifiers::CtrlAlt => MOD_CONTROL | MOD_ALT,
            HotkeyModifiers::CtrlShift => MOD_CONTROL | MOD_SHIFT,
            HotkeyModifiers::CtrlAltShift => MOD_CONTROL | MOD_ALT | MOD_SHIFT,
        };
        if unsafe { RegisterHotKey(std::ptr::null_mut(), id, modifiers | MOD_NOREPEAT, binding.key.virtual_key()) } == 0 {
            return Err(if unsafe { GetLastError() } == ERROR_HOTKEY_ALREADY_REGISTERED {
                ContractError::new(ErrorCode::Busy, &format!("{binding} 与系统或其他软件的全局快捷键冲突，请换一个组合键。"))
            } else {
                ContractError::new(ErrorCode::ShortcutUnavailable, &format!("{binding} 注册失败。"))
            });
        }
        // Never reuse successful IDs during this thread's lifetime. Windows can queue an old
        // WM_HOTKEY even after that registration has been retired.
        self.next_id += 1;
        Ok(Registration { id, binding })
    }

    fn release(id: i32) -> bool {
        unsafe { UnregisterHotKey(std::ptr::null_mut(), id) != 0 || GetLastError() == ERROR_HOTKEY_NOT_REGISTERED }
    }

    fn retry_retired(&mut self) -> bool {
        if let Some(id) = self.retired {
            if !Self::release(id) { return false; }
            self.retired = None;
        }
        true
    }

    fn next_message(&mut self) -> Option<bool> {
        let mut message: MSG = unsafe { std::mem::zeroed() };
        if unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } == 0 {
            if self.activated_at.is_some_and(|activated| unsafe { GetTickCount() } != activated) {
                self.activated_at = None;
            }
            return None;
        }
        Some(self.active.is_some_and(|active| active.accepts(&message, self.activated_at)))
    }
}

fn dequeue_hotkeys(mut next: impl FnMut() -> Option<bool>, mut qpc: impl FnMut() -> Result<u64, String>) -> Result<Vec<u64>, String> {
    let mut ticks = Vec::new();
    for _ in 0..32 {
        match next() {
            Some(true) => ticks.push(qpc()?),
            Some(false) => {}
            None => break,
        }
    }
    Ok(ticks)
}

impl HotkeyApi for WindowsHotkey {
    fn trigger(&self) -> u32 { self.active.map_or(0, |registration| registration.binding.key.virtual_key()) }
    fn register(&mut self) -> Result<(), String> {
        self.active = Some(self.reserve(self.initial).map_err(|error| {
            format!("{}可使用主窗口入口。", error.message)
        })?);
        Ok(())
    }

    fn poll(&mut self) -> Result<bool, String> {
        self.retry_retired();
        let mut pressed = false;
        for _ in 0..32 {
            let Some(matches) = self.next_message() else { break; };
            pressed |= matches;
        }
        Ok(pressed)
    }

    fn poll_measured(&mut self) -> Result<Vec<u64>, String> {
        use crate::measurement::Clock;
        self.retry_retired();
        dequeue_hotkeys(|| self.next_message(), || {
            crate::measurement::Qpc.now().map_err(|_| "measurement clock failed".into())
        })
    }

    fn unregister(&mut self) -> Result<(), String> {
        let mut done = self.retry_retired();
        if let Some(active) = self.active {
            if Self::release(active.id) { self.active = None; } else { done = false; }
        }
        if done { Ok(()) } else { Err("快捷键注销失败，保留线程以便重试退出。".into()) }
    }

    fn rebind(&mut self, binding: HotkeyBinding, save: SaveBinding) -> ContractResult<()> {
        if !self.retry_retired() {
            return Err(ContractError::new(ErrorCode::CleanupFailed, "上一次快捷键注册仍在释放，请稍后重试。"));
        }
        if self.active.is_some_and(|active| active.binding == binding) {
            return save(&mut || false);
        }
        let candidate = self.reserve(binding)?;
        let old = self.active;
        let result = save(&mut || {
            self.active = Some(candidate);
            self.activated_at = Some(unsafe { GetTickCount() });
            true
        });
        let retire = if result.is_ok() { old } else { Some(candidate) };
        if let Some(registration) = retire.filter(|registration| !Self::release(registration.id)) {
            self.retired = Some(registration.id);
        }
        result
    }
}

#[cfg(test)]mod tests {
    use super::*;use std::sync::atomic::AtomicUsize;
    #[test]
    fn a1_3_only_current_id_and_post_activation_messages_dispatch_after_a_b_a() {
        let a = HotkeyBinding::default();
        let new_a = Registration { id: 3, binding: a };
        let message = |id, time| MSG { message: WM_HOTKEY, wParam: id, time, ..unsafe { std::mem::zeroed() } };
        assert!(!new_a.accepts(&message(1, 41), None), "old registration for the same key");
        assert!(!new_a.accepts(&message(2, 41), Some(40)), "intermediate registration");
        assert!(!new_a.accepts(&message(3, 39), Some(40)), "press before the save committed");
        assert!(!new_a.accepts(&message(3, 40), Some(40)), "same clock tick as activation");
        assert!(new_a.accepts(&message(3, 41), Some(40)));
        assert!(new_a.accepts(&message(3, 1), Some(u32::MAX)), "clock rollover");
    }
    #[test]fn measurement_qpc_taken_at_each_matching_dequeue_before_next_message(){use std::cell::RefCell;let events=RefCell::new(Vec::new());let mut messages=vec![true,false,true].into_iter();let ticks=dequeue_hotkeys(||{events.borrow_mut().push("dequeue");messages.next()},||{events.borrow_mut().push("qpc");Ok(10)}).unwrap();assert_eq!(ticks,vec![10,10]);assert_eq!(*events.borrow(),vec!["dequeue","qpc","dequeue","dequeue","qpc","dequeue"]);let mut reads=0;assert_eq!(dequeue_hotkeys(||{reads+=1;Some(true)},||Ok(10)).unwrap().len(),32);assert_eq!(reads,32);assert!(dequeue_hotkeys(||Some(true),||Err("clock failed".into())).is_err());}
    struct Fake {register_fail:bool,unregister_fail:Arc<AtomicBool>,registered:Arc<AtomicBool>,polls:Arc<AtomicUsize>}
    impl HotkeyApi for Fake {
        fn register(&mut self)->Result<(),String>{if self.register_fail{return Err("conflict".into());}self.registered.store(true,Ordering::SeqCst);Ok(())}
        fn poll(&mut self)->Result<bool,String>{self.polls.fetch_add(1,Ordering::SeqCst);Ok(true)}
        fn unregister(&mut self)->Result<(),String>{if self.unregister_fail.load(Ordering::SeqCst){Err("retry".into())}else{self.registered.store(false,Ordering::SeqCst);Ok(())}}
    }
    fn start(fail:bool)->(HotkeyOwner,Result<(),String>,Arc<AtomicBool>,Arc<AtomicBool>){let unregister=Arc::new(AtomicBool::new(false));let registered=Arc::new(AtomicBool::new(false));let(owner,result)=HotkeyOwner::start(Box::new(Fake{register_fail:fail,unregister_fail:unregister.clone(),registered:registered.clone(),polls:Arc::new(AtomicUsize::new(0))}),Arc::new(||{}),Arc::new(|_|{}));(owner,result,unregister,registered)}
    #[test]fn manual_panel_hotkey_conflict_retains_fallback_and_reaps_thread(){let(mut owner,result,_,registered)=start(true);assert!(result.is_err());owner.stop(Duration::from_secs(1)).unwrap();assert!(!registered.load(Ordering::SeqCst));assert!(!owner.retains_thread());owner.stop(Duration::ZERO).unwrap();}
    #[test]fn manual_panel_hotkey_unregister_failure_retains_owner_and_retry(){let(mut owner,result,fail,registered)=start(false);result.unwrap();fail.store(true,Ordering::SeqCst);assert!(owner.stop(Duration::from_secs(1)).is_err());assert!(owner.retains_thread());assert!(registered.load(Ordering::SeqCst));fail.store(false,Ordering::SeqCst);owner.stop(Duration::from_secs(1)).unwrap();assert!(!registered.load(Ordering::SeqCst));assert!(!owner.retains_thread());owner.stop(Duration::ZERO).unwrap();}
    #[test]fn manual_panel_hotkey_panic_is_sticky_after_join(){struct PanicApi;impl HotkeyApi for PanicApi{fn register(&mut self)->Result<(),String>{panic!("synthetic startup panic")}fn poll(&mut self)->Result<bool,String>{unreachable!()}fn unregister(&mut self)->Result<(),String>{unreachable!()}}let(mut owner,result)=HotkeyOwner::start(Box::new(PanicApi),Arc::new(||{}),Arc::new(|_|{}));assert!(result.is_err());while !owner.owned.as_ref().unwrap().thread.is_finished(){std::thread::yield_now();}assert!(owner.stop(Duration::from_secs(1)).is_err());assert!(owner.stop(Duration::from_secs(1)).is_err(),"consumed failed join must remain failure");}
    #[test]fn manual_panel_hotkey_partial_start_timeout_keeps_thread_and_suppresses_late_registration(){
        struct Slow {release:mpsc::Receiver<()>,unregistered:Arc<AtomicBool>}
        impl HotkeyApi for Slow{fn register(&mut self)->Result<(),String>{self.release.recv().unwrap();Ok(())}fn poll(&mut self)->Result<bool,String>{Ok(true)}fn unregister(&mut self)->Result<(),String>{self.unregistered.store(true,Ordering::SeqCst);Ok(())}}
        let(tx,rx)=mpsc::channel();let unregistered=Arc::new(AtomicBool::new(false));let calls=Arc::new(AtomicUsize::new(0));let c=calls.clone();
        let(mut owner,result)=HotkeyOwner::start_with_budget(Box::new(Slow{release:rx,unregistered:unregistered.clone()}),Arc::new(move||{c.fetch_add(1,Ordering::SeqCst);}),Arc::new(|_|{}),Duration::ZERO);
        assert!(result.is_err());assert!(owner.retains_thread());assert!(owner.stop(Duration::ZERO).is_err());assert!(owner.retains_thread());tx.send(()).unwrap();
        // A pending timed-out stop may complete before this retry; both paths must reap it.
        let deadline=Instant::now()+Duration::from_secs(1);while !owner.owned.as_ref().unwrap().thread.is_finished(){assert!(Instant::now()<deadline);std::thread::yield_now();}
        owner.stop(Duration::from_secs(1)).unwrap();assert!(unregistered.load(Ordering::SeqCst));assert_eq!(calls.load(Ordering::SeqCst),0);assert!(!owner.retains_thread());
    }
}
