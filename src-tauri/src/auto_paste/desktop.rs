use super::*;

pub(super) const WRITE: u8 = 1;
pub(super) const COPY: u8 = 2;
const DISPATCHED: u8 = 3;
pub(super) const VERIFY: u8 = 4;

pub(crate) struct DesktopOperation {
    target: Option<Target>,
    cancel: Arc<Cancellation>,
    snapshot: Snapshot,
    baseline: Option<u32>,
    list: bool,
}

impl Coordinator {
    pub(super) fn editor_list_copy(
        &self, cancel: Arc<Cancellation>, snapshot: Snapshot, baseline: Option<u32>, ports: &dyn Ports,
    ) -> Snapshot {
        self.run_desktop(DesktopOperation { target: None, cancel, snapshot, baseline, list: true }, ports)
    }
    pub(crate) fn bind_desktop(&self, session: &str, observation: &Observation) -> bool {
        self.bind_target(session, observation.desktop_eligible().then(|| BoundTarget::Desktop(observation.target.clone()))).1
    }

    pub(crate) fn admit_desktop(&self, session: &str, request: &str, clip: &str, baseline: Option<u32>, list: bool, guard: Option<Arc<dyn TargetValidity>>) -> Option<DesktopOperation> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if list && state.snapshot.can_copy_after_failure() && !state.stopping
            && matches!(state.target, Some(BoundTarget::Copy | BoundTarget::Desktop(_)))
            && state.snapshot.session_id.as_deref() == Some(session) {
            // The old send capability is spent. Only a fresh list gesture
            // on the still-ready panel can request an independent copy.
            let previous = state.snapshot.request_id.clone()?;
            if previous == request || state.retired_requests.contains(request) { return None; }
            state.retired_requests.insert(previous);
            state.snapshot.operation_id = None;
            state.snapshot.editor_result = None;
            state.target = Some(BoundTarget::Copy);
            state.snapshot.phase = "bound".into();
        }
        let target = match &state.target {
            Some(BoundTarget::Desktop(target)) if guard.is_some() && state.snapshot.eligible && !state.disabled => Some(target.clone()),
            Some(BoundTarget::Desktop(_)) if list && state.disabled => None,
            Some(BoundTarget::Copy) if list && state.snapshot.enabled && state.snapshot.phase == "bound" => None,
            _ => return None,
        };
        let (cancel, _) = self.begin_attempt(&mut state, session, request, clip, list)?;
        if target.is_some() {
            let bound = cancel.bind_target(guard?);
            debug_assert!(bound);
            cancel.desktop_stage.store(VERIFY, Ordering::Release);
        }
        Some(DesktopOperation { target, cancel, snapshot: state.snapshot.clone(), baseline, list })
    }

    pub(crate) fn run_desktop(&self, attempt: DesktopOperation, ports: &dyn Ports) -> Snapshot {
        let mut result = attempt.snapshot.clone();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| attempt.execute(self, ports, &mut result)));
        let reason = match outcome {
            Ok(Ok(())) => None, Ok(Err(reason)) => Some(reason),
            Err(_) if result.input == InputFact::Unknown => Some("input_result_unknown"),
            Err(_) if result.clipboard == ClipboardFact::Unknown => Some("write_result_unknown"),
            Err(_) => Some("cancelled"),
        };
        attempt.cancel.desktop_stage.store(0, Ordering::Release);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(result.input, InputFact::Partial | InputFact::Unknown) {
            state.disabled = true;
            state.snapshot.eligible = false;
        }
        result.phase = "terminal".into();
        if let Some(reason) = reason { result.reason = Some(reason.into()); }
        if result.operation_id == state.snapshot.operation_id {
            state.cancel.take();
            state.snapshot = result.clone();
        }
        state.bump();
        result.revision.clone_from(&state.snapshot.revision);
        state.last_terminal = Some(result.clone());
        result
    }
}

impl DesktopOperation {
    fn check_request(&self) -> Result<(), &'static str> {
        self.cancel.check_validity().map_err(|failure| match failure {
            ValidityFailure::CancelRequested => "cancelled",
            ValidityFailure::DeadlineElapsed => "timeout",
            ValidityFailure::TargetInvalid => "target_changed",
        })
    }

    fn execute(&self, coordinator: &Coordinator, ports: &dyn Ports, result: &mut Snapshot) -> Result<(), &'static str> {
        let baseline = self.baseline.filter(|seq| *seq != 0).ok_or("permission_unknown")?;
        let mut writer = ports.writer().ok_or("busy")?;
        let session = self.snapshot.session_id.as_deref().unwrap();
        let mut hidden = false;
        let mut prewrite = || {
            let target = self.target.as_ref().ok_or("target_changed")?;
            self.check_request()?;
            if !ports.hide(session, &self.cancel) {
                self.check_request()?;
                return Err("cancelled");
            }
            hidden = true;
            if !ports.restore(target, &self.cancel) { self.check_request()?; return Err("target_changed"); }
            if !ports.released(&self.cancel) {
                self.check_request()?;
                return Err("timeout");
            }
            self.check_observation(ports, target)?;
            Ok(target)
        };
        let target = match prewrite() {
            Ok(target) => target,
            Err("target_changed") if self.list => return self.copy(ports, writer.as_mut(), baseline, hidden, result),
            Err(reason) => return Err(reason),
        };
        self.cancel.desktop_stage.store(WRITE, Ordering::Release);
        let receipt = match self.write(writer.as_mut(), baseline, result) {
            Ok(receipt) => receipt,
            Err("cleaning_failed") => return Err("cleaning_failed"),
            Err(_) if self.list && result.clipboard == ClipboardFact::NotWritten &&
                self.cancel.check_validity() == Err(ValidityFailure::TargetInvalid) =>
                return self.copy(ports, writer.as_mut(), baseline, hidden, result),
            Err(reason) => return Err(reason),
        };
        Self::verify(writer.as_mut(), &receipt, result)?;
        self.check_observation(ports, target)?;
        Self::verify(writer.as_mut(), &receipt, result)?;
        if !ports.ready_to_send(target, &self.cancel) { self.check_request()?; return Err("target_changed"); }
        let _send = coordinator.send_gate.lock().unwrap_or_else(|e| e.into_inner());
        let final_sequence = ports.sequence().ok_or_else(|| { result.clipboard = ClipboardFact::Unknown; "clipboard_check_unknown" })?;
        if final_sequence != receipt.sequence {
            result.clipboard = ClipboardFact::Changed;
            return Err("clipboard_changed");
        }
        self.check_request()?;
        if self.cancel.desktop_stage.compare_exchange(WRITE, DISPATCHED, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return Err("cancelled");
        }
        if self.cancel.target.get().and_then(|target| target.desktop_ime_epoch()) != Some(1) {
            return Err("target_changed");
        }
        result.input = InputFact::Unknown;
        result.input = match ports.send() {
            0 => InputFact::Zero, 1..=3 => InputFact::Partial, 4 => InputFact::Complete, _ => InputFact::Unknown,
        };
        Ok(())
    }

    fn check_observation(&self, ports: &dyn Ports, target: &Target) -> Result<(), &'static str> {
        self.check_request()?;
        let observation = ports.observe(target, &self.cancel);
        self.check_request()?;
        if observation.is_some_and(|current| current.desktop_eligible() && &current.target == target) {
            Ok(())
        } else { Err("target_changed") }
    }

    fn write(&self, writer: &mut dyn PasteWrite, baseline: u32, result: &mut Snapshot) -> Result<Receipt, &'static str> {
        result.clipboard = ClipboardFact::Unknown;
        match writer.write(self.snapshot.clip_id.as_deref().unwrap(), baseline, self.cancel.clone()) {
            Ok(receipt) => { result.clipboard = ClipboardFact::Written; Ok(receipt) }
            Err(fact) => {
                let reason = match fact {
                    ClipboardFact::NotWritten if self.cancel.cleaning_failed() => "cleaning_failed",
                    ClipboardFact::Changed => "clipboard_changed",
                    ClipboardFact::Unknown => "write_result_unknown",
                    _ => "write_not_executed",
                };
                result.clipboard = fact;
                Err(reason)
            }
        }
    }

    fn verify(writer: &mut dyn PasteWrite, receipt: &Receipt, result: &mut Snapshot) -> Result<(), &'static str> {
        match writer.matches(receipt) {
            ReceiptCheck::Match => Ok(()),
            ReceiptCheck::Changed => { result.clipboard = ClipboardFact::Changed; Err("clipboard_changed") }
            ReceiptCheck::Unknown => { result.clipboard = ClipboardFact::Unknown; Err("clipboard_check_unknown") }
        }
    }

    fn copy(&self, ports: &dyn Ports, writer: &mut dyn PasteWrite, baseline: u32, hidden: bool, result: &mut Snapshot) -> Result<(), &'static str> {
        // Enter retains permission to copy only while the original request is live.
        self.cancel.desktop_stage.store(COPY, Ordering::Release);
        self.check_request()?;
        if ports.sequence().ok_or("permission_unknown")? != baseline { result.clipboard = ClipboardFact::Changed; return Err("clipboard_changed"); }
        let receipt = self.write(writer, baseline, result)?;
        Self::verify(writer, &receipt, result)?;
        if !hidden { ports.hide_copied(self.snapshot.session_id.as_deref().unwrap(), &self.cancel); }
        result.reason = Some("copied".into());
        Ok(())
    }
}
