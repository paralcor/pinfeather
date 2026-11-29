use std::{
    cell::RefCell,
    io,
    ptr::null_mut,
    sync::{Arc, Mutex, mpsc, atomic::{AtomicBool, Ordering}},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK},
        WindowsAndMessaging::{DispatchMessageW, PeekMessageW, EVENT_SYSTEM_FOREGROUND, PM_REMOVE, WINEVENT_OUTOFCONTEXT, WM_QUIT},
    },
};

const PUMP_INTERVAL: Duration = Duration::from_millis(10);
const PUMP_BUDGET: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Original, Panel, Hiding, Returned, Revoked(&'static str) }

struct Sequence {
    original: usize,
    panel: usize,
    phase: Phase,
}

impl Sequence {
    fn foreground(&mut self, hwnd: usize) {
        use Phase::*;
        self.phase = match self.phase {
            Original if hwnd == self.original => Original,
            Original | Panel if hwnd == self.panel => Panel,
            Hiding if hwnd == self.panel => Hiding,
            Hiding | Returned if hwnd == self.original => Returned,
            Revoked(reason) => Revoked(reason),
            Panel if hwnd == self.original => Revoked("original_before_hide"),
            Returned if hwnd == self.panel => Revoked("panel_reentered"),
            _ => Revoked("unexpected_foreground"),
        };
    }
}

thread_local! {
    static SEQUENCE: RefCell<Option<Arc<Mutex<Sequence>>>> = const { RefCell::new(None) };
}

unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
    SEQUENCE.with_borrow(|sequence| {
        if let Some(sequence) = sequence {
            sequence.lock().unwrap_or_else(|error| error.into_inner()).foreground(hwnd as usize);
        }
    });
}

fn pump() -> bool {
    let mut message = Default::default();
    // Bound each batch so a busy message queue cannot obstruct shutdown.
    for _ in 0..64 {
        if unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } == 0 {
            return true;
        }
        if message.message == WM_QUIT {
            break;
        }
        unsafe { DispatchMessageW(&message); }
    }
    false
}

pub(in crate::auto_paste::editor) struct ForegroundWatch {
    sequence: Arc<Mutex<Sequence>>,
    inspect: mpsc::Sender<mpsc::SyncSender<()>>,
    stop: Arc<AtomicBool>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

impl ForegroundWatch {
    #[cfg(test)]
    pub(in crate::auto_paste::editor) fn fixture(original: usize, panel: usize) -> Self {
        let (inspect, _) = mpsc::channel();
        Self { sequence: Arc::new(Mutex::new(Sequence { original, panel, phase: Phase::Original })),
            inspect, stop: Arc::default(), worker: Mutex::new(None) }
    }

    pub(in crate::auto_paste::editor) fn start(original: usize, panel: usize, lease: Instant,
        startup: Instant, close: impl FnOnce() + Send + 'static) -> io::Result<Self> {
        if original == 0 || panel == 0 || original == panel {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let sequence = Arc::new(Mutex::new(Sequence { original, panel, phase: Phase::Original }));
        let monitor = sequence.clone();
        let (inspect, requests) = mpsc::channel::<mpsc::SyncSender<()>>();
        let (ready, started) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let worker = thread::Builder::new().name("editor-foreground-watch".into()).spawn(move || {
            SEQUENCE.with_borrow_mut(|slot| *slot = Some(monitor.clone()));
            let hook = unsafe { SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND,
                null_mut(), Some(on_foreground), 0, 0, WINEVENT_OUTOFCONTEXT) };
            if !hook.is_null() {
                if ready.send(()).is_ok() {
                    while !stopped.load(Ordering::Acquire) && Instant::now() < lease && pump() {
                        if matches!(monitor.lock().unwrap_or_else(|error| error.into_inner()).phase, Phase::Revoked(_)) {
                            break;
                        }
                        match requests.recv_timeout(PUMP_INTERVAL) {
                            Ok(reply) if pump() => { let _ = reply.send(()); }
                            Err(mpsc::RecvTimeoutError::Timeout) => (),
                            _ => break,
                        }
                    }
                }
                unsafe { UnhookWinEvent(hook); }
            }
            let mut sequence = monitor.lock().unwrap_or_else(|error| error.into_inner());
            if !matches!(sequence.phase, Phase::Revoked(_)) {
                sequence.phase = Phase::Revoked("foreground_observer_stopped");
            }
            drop(sequence);
            close();
        })?;
        let watch = Self { sequence, inspect, stop, worker: Mutex::new(Some(worker)) };
        started.recv_timeout(startup.saturating_duration_since(Instant::now()).min(PUMP_BUDGET))
            .map_err(|_| io::ErrorKind::TimedOut)?;
        Ok(watch)
    }

    fn phase(&self) -> Phase {
        self.sequence.lock().unwrap_or_else(|error| error.into_inner()).phase
    }

    pub(in crate::auto_paste::editor) fn before_panel(&self) -> bool { self.phase() == Phase::Original }

    pub(in crate::auto_paste::editor) fn begin_hide(&self, foreground: usize) -> Result<(), &'static str> {
        let mut sequence = self.sequence.lock().unwrap_or_else(|error| error.into_inner());
        match sequence.phase {
            Phase::Revoked(reason) => return Err(reason),
            Phase::Panel if foreground == sequence.panel => (),
            Phase::Panel => return Err("panel_foreground_mismatch"),
            _ => return Err("panel_foreground_not_observed"),
        }
        sequence.phase = Phase::Hiding;
        Ok(())
    }

    pub(in crate::auto_paste::editor) fn returned(&self) -> bool { self.phase() == Phase::Returned }

    pub(in crate::auto_paste::editor) fn rejection(&self) -> Option<&'static str> {
        match self.phase() {
            Phase::Revoked(reason) => Some(reason),
            _ => None,
        }
    }

    pub(super) fn drain_return(&self, deadline: Instant) -> bool {
        self.drain(deadline) && self.returned()
    }

    pub(in crate::auto_paste::editor) fn drain_panel(&self, deadline: Instant) -> bool {
        self.drain(deadline) && self.panel()
    }

    pub(in crate::auto_paste::editor) fn panel(&self) -> bool { self.phase() == Phase::Panel }

    pub(in crate::auto_paste::editor) fn drain(&self, deadline: Instant) -> bool {
        let (done, result) = mpsc::sync_channel(1);
        self.inspect.send(done).is_ok() &&
            result.recv_timeout(deadline.saturating_duration_since(Instant::now()).min(PUMP_BUDGET)).is_ok()
    }

    pub(in crate::auto_paste::editor) fn request_stop(&self) { self.stop.store(true, Ordering::Release); }

    pub(in crate::auto_paste::editor) fn stop_until(&self, deadline: Instant) -> bool {
        self.request_stop();
        let mut worker = self.worker.lock().unwrap_or_else(|error| error.into_inner());
        let Some(handle) = worker.as_ref() else { return true; };
        if handle.thread().id() == thread::current().id() { return false; }
        while !handle.is_finished() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() { return false; }
            thread::sleep(remaining.min(PUMP_INTERVAL));
        }
        worker.take().expect("owned foreground watch").join().is_ok()
    }
}

impl Drop for ForegroundWatch {
    fn drop(&mut self) { self.request_stop(); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hide_reports_missing_panel_observation_and_live_window_mismatch_separately() {
        let watch = ForegroundWatch::fixture(1, 2);
        assert_eq!(watch.begin_hide(2), Err("panel_foreground_not_observed"));
        watch.sequence.lock().unwrap().foreground(2);
        assert_eq!(watch.begin_hide(3), Err("panel_foreground_mismatch"));
        assert_eq!(watch.begin_hide(2), Ok(()));
        watch.sequence.lock().unwrap().foreground(3);
        assert_eq!(watch.rejection(), Some("unexpected_foreground"));
    }

    #[test]
    fn foreground_return_requires_a_single_panel_round_trip() {
        for (events, expected) in [
            (&[1, 2, 1][..], true),
            (&[2, 3, 1][..], false),
            (&[2, 1, 2, 1][..], false),
            (&[2, 1, 3, 1][..], false),
            (&[3, 1, 2, 1][..], false),
            (&[1][..], false),
        ] {
            let watch = ForegroundWatch::fixture(1, 2);
            for &hwnd in events {
                watch.sequence.lock().unwrap().foreground(hwnd);
                if hwnd == 2 { let _ = watch.begin_hide(hwnd); }
            }
            assert_eq!(watch.returned(), expected, "{events:?}");
        }
    }

    #[test]
    fn returning_without_explicit_hide_revokes_the_old_window_sequence() {
        let mut sequence = Sequence { original: 1, panel: 2, phase: Phase::Original };
        sequence.foreground(2);
        sequence.foreground(1);
        assert!(sequence.phase == Phase::Revoked("original_before_hide"));
        sequence.foreground(3);
        assert!(sequence.phase == Phase::Revoked("original_before_hide"));
    }

    #[test]
    fn foreground_watch_can_be_joined_by_the_owner_and_rejects_self_join() {
        let watch = Arc::new(ForegroundWatch::fixture(1, 2));
        let (start, ready) = mpsc::channel();
        let (reported, report) = mpsc::channel();
        let inside = watch.clone();
        *watch.worker.lock().unwrap() = Some(thread::spawn(move || {
            ready.recv_timeout(Duration::from_secs(1)).unwrap();
            reported.send(inside.stop_until(Instant::now() + Duration::from_secs(1))).unwrap();
        }));
        start.send(()).unwrap();
        assert!(!report.recv_timeout(Duration::from_secs(1)).unwrap());
        assert!(watch.stop_until(Instant::now() + Duration::from_secs(1)));
        assert!(watch.worker.lock().unwrap().is_none());
    }
}
