use std::{sync::{atomic::{AtomicU8, Ordering}, OnceLock}, time::Instant};

const MAX_ELAPSED_MS: u64 = 2_073_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stage { ArmAccepted, HotkeyRegistered, HotkeyCaptureAccepted, CaptureFinished, PanelShowRequested, PanelShowFinished, Terminal }

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Outcome { Accepted, Registered, Captured, Shown, ObservedNoSend, Refused, Cancelled, Timeout, CaptureFailed, HotkeyFailed, GuiFailed, ProtocolError, CleanupFailed, Unknown }
impl Outcome {
    pub(super) fn terminal(value: &str) -> Self {
        match value {
            "observed_no_send" => Self::ObservedNoSend, "refused" => Self::Refused,
            "cancelled" => Self::Cancelled, "timeout" => Self::Timeout,
            "capture_failed" => Self::CaptureFailed, "hotkey_failed" => Self::HotkeyFailed,
            "gui_failed" => Self::GuiFailed, "protocol_error" => Self::ProtocolError,
            "cleanup_failed" => Self::CleanupFailed, _ => Self::Unknown,
        }
    }
}

pub(super) struct Trace { started: Instant, armed: OnceLock<Instant>, emitted: AtomicU8 }
impl Trace {
    pub(super) fn new() -> Self { Self { started: Instant::now(), armed: OnceLock::new(), emitted: AtomicU8::new(0) } }
    pub(super) fn arm_accepted(&self) { let now=Instant::now();let _=self.armed.set(now);self.record_at(Stage::ArmAccepted, Outcome::Accepted, now, |line| { use std::io::Write;std::io::stderr().lock().write_all(line) }); }
    pub(super) fn record(&self, stage: Stage, outcome: Outcome) { self.record_at(stage, outcome, Instant::now(), |line| { use std::io::Write;std::io::stderr().lock().write_all(line) }); }
    fn record_at(&self, stage: Stage, outcome: Outcome, now: Instant, write: impl FnOnce(&[u8]) -> std::io::Result<()>) {
        let bit=1u8 << stage as u8;
        if self.emitted.fetch_or(bit,Ordering::Relaxed)&bit!=0{return;}
        let elapsed=|start:Instant| now.saturating_duration_since(start).as_millis().min(MAX_ELAPSED_MS as u128) as u64;
        let value=serde_json::json!({"schema":1,"kind":"session_check_lifecycle","stage":stage,"outcome":outcome,"elapsed_ms":elapsed(self.started),"active_elapsed_ms":self.armed.get().map(|start|elapsed(*start))});
        if let Ok(mut bytes)=serde_json::to_vec(&value) {
            if bytes.len()>=256{return;}
            bytes.push(b'\n');let _=write(&bytes);
        }
    }
}

// Keep the captured native owner in the caller through all original cleanup steps.
pub(super) fn prepare_panel<T>(target: Option<&T>, prepare: impl FnOnce(&T) -> bool, show: impl FnOnce() -> bool, mut record: impl FnMut(Stage, Outcome)) -> Result<(), &'static str> {
    let Some(target)=target else { record(Stage::CaptureFinished,Outcome::CaptureFailed);return Err("capture_failed"); };
    if !prepare(target) { record(Stage::CaptureFinished,Outcome::CaptureFailed);return Err("capture_failed"); }
    record(Stage::CaptureFinished,Outcome::Captured);
    record(Stage::PanelShowRequested,Outcome::Accepted);
    if !show() { record(Stage::PanelShowFinished,Outcome::GuiFailed);return Err("gui_failed"); }
    record(Stage::PanelShowFinished,Outcome::Shown);Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::{Cell,RefCell},time::Duration};
    #[test]
    fn lifecycle_capture_rejection_never_prepares_or_shows_panel() {
        let calls=Cell::new(0);let events=RefCell::new(Vec::new());
        let result=prepare_panel(None::<&()>, |_| {calls.set(calls.get()+1);true}, || {calls.set(calls.get()+1);true}, |s,o| events.borrow_mut().push((s,o)));
        assert_eq!(result,Err("capture_failed"));assert_eq!(calls.get(),0);
        assert_eq!(*events.borrow(),vec![(Stage::CaptureFinished,Outcome::CaptureFailed)]);
    }
    #[test]
    fn lifecycle_prepare_rejection_retains_owner_and_never_shows_panel() {
        let owner=std::sync::Arc::new(());let shown=Cell::new(false);
        assert_eq!(prepare_panel(Some(&owner), |_| false, || {shown.set(true);true}, |_,_|{}),Err("capture_failed"));
        assert!(!shown.get());assert_eq!(std::sync::Arc::strong_count(&owner),1);
    }
    #[test]
    fn lifecycle_panel_success_and_gui_failure_preserve_result_and_event_order() {
        for show_ok in [false,true] {
            let events=RefCell::new(Vec::new());let calls=RefCell::new(Vec::new());
            let result=prepare_panel(Some(&()), |_| {calls.borrow_mut().push("prepare");true}, || {calls.borrow_mut().push("show");show_ok}, |s,o|events.borrow_mut().push((s,o)));
            assert_eq!(result,if show_ok {Ok(())}else{Err("gui_failed")});assert_eq!(*calls.borrow(),vec!["prepare","show"]);
            assert_eq!(*events.borrow(),vec![(Stage::CaptureFinished,Outcome::Captured),(Stage::PanelShowRequested,Outcome::Accepted),(Stage::PanelShowFinished,if show_ok {Outcome::Shown}else{Outcome::GuiFailed})]);
        }
    }
    #[test]
    fn lifecycle_trace_is_bounded_deduplicated_and_uses_monotonic_origins() {
        let trace=Trace::new();let lines=RefCell::new(Vec::new());let start=trace.started;
        trace.record_at(Stage::HotkeyRegistered,Outcome::Registered,start+Duration::from_millis(7),|b|{lines.borrow_mut().push(b.to_vec());Ok(())});
        trace.armed.set(start+Duration::from_millis(20)).unwrap();
        let stages=[Stage::ArmAccepted,Stage::HotkeyCaptureAccepted,Stage::CaptureFinished,Stage::PanelShowRequested,Stage::PanelShowFinished,Stage::Terminal];
        for stage in stages { for _ in 0..3 {trace.record_at(stage,Outcome::Accepted,start+Duration::from_secs(3_000),|b|{lines.borrow_mut().push(b.to_vec());Ok(())});} }
        assert_eq!(lines.borrow().len(),7);
        for (index,line) in lines.borrow().iter().enumerate() {
            assert!(line.len()<=256);assert_eq!(line.last(),Some(&b'\n'));
            let value:serde_json::Value=serde_json::from_slice(line).unwrap();assert_eq!(value.as_object().unwrap().len(),6);
            assert_eq!(value["schema"],1);assert_eq!(value["kind"],"session_check_lifecycle");
            assert_eq!(value["elapsed_ms"],if index==0 {7}else{MAX_ELAPSED_MS});
            if index==0 {assert!(value["active_elapsed_ms"].is_null());}else{assert_eq!(value["active_elapsed_ms"],MAX_ELAPSED_MS);}
            assert!(!std::str::from_utf8(line).unwrap().contains("generation"));
        }
    }
    #[test]
    fn lifecycle_log_io_failure_does_not_change_capture_or_gui_result() {
        for target in [None,Some(&())] { for shown in [false,true] {
            let trace=Trace::new();let writes=Cell::new(0);
            let result=prepare_panel(target, |_|true, ||shown, |s,o|trace.record_at(s,o,trace.started,|_|{writes.set(writes.get()+1);Err(std::io::ErrorKind::Other.into())}));
            assert_eq!(result,if target.is_none(){Err("capture_failed")}else if shown{Ok(())}else{Err("gui_failed")});
            assert_eq!(writes.get(),if target.is_none(){1}else{3});
        } }
    }
    #[test]
    fn lifecycle_terminal_outcomes_keep_failure_classes_and_discard_unknown_text() {
        let cases=[("capture_failed",Outcome::CaptureFailed),("hotkey_failed",Outcome::HotkeyFailed),("gui_failed",Outcome::GuiFailed),("timeout",Outcome::Timeout),("refused",Outcome::Refused),("cancelled",Outcome::Cancelled),("protocol_error",Outcome::ProtocolError),("cleanup_failed",Outcome::CleanupFailed),("observed_no_send",Outcome::ObservedNoSend),("private-title",Outcome::Unknown)];
        for (input,expected) in cases {
            assert_eq!(Outcome::terminal(input),expected);let trace=Trace::new();let bytes=RefCell::new(Vec::new());
            trace.record_at(Stage::Terminal,expected,trace.started,|b|{bytes.borrow_mut().extend_from_slice(b);Ok(())});
            let text=String::from_utf8(bytes.into_inner()).unwrap();assert!(!text.contains("private-title"));assert!(!text.is_empty());
        }
    }
    #[test]
    fn lifecycle_arm_origin_cannot_be_renewed_and_elapsed_is_local() {
        let trace=Trace::new();trace.arm_accepted();let origin=*trace.armed.get().unwrap();trace.arm_accepted();
        assert_eq!(trace.armed.get(),Some(&origin));
        let bytes=RefCell::new(Vec::new());trace.record_at(Stage::HotkeyCaptureAccepted,Outcome::Accepted,origin+Duration::from_millis(123),|b|{bytes.borrow_mut().extend_from_slice(b);Ok(())});
        let value:serde_json::Value=serde_json::from_slice(&bytes.into_inner()).unwrap();
        assert_eq!(value["active_elapsed_ms"],123);assert!(value["elapsed_ms"].as_u64().unwrap()>=123);
    }
}
