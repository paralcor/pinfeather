use super::{BoundTarget, Cancellation, Coordinator, Snapshot};
use std::{panic::{catch_unwind, AssertUnwindSafe}, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditorResult {
    #[cfg_attr(not(test), allow(dead_code))]
    Committed,
    Refused,
    Unknown,
}

#[allow(dead_code)] // The production browser connector will supply a qualified port.
pub(crate) mod transport;

#[allow(dead_code)] // The native host entry point will own this handshake.
pub(crate) mod broker;
pub(crate) mod native;
pub(crate) mod pairing;
pub(crate) mod launcher;
mod startup;

// The transport is qualified separately. These fields stay inside the host
// until there is a trusted editor binding.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct EditorCommit<'a> {
    pub operation_id: &'a str,
    pub session: &'a str,
    pub text: &'a str,
    pub cancellation: &'a Cancellation,
}

pub(crate) struct EditorReply {
    pub operation_id: String,
    pub result: EditorResult,
}

pub(crate) trait EditorTarget: Send + Sync {
    fn begin_hide(&self, _cancel: &Cancellation) -> bool { true }
    fn revoke(&self) {}
    fn stop_until(&self, _deadline: std::time::Instant) -> bool { self.revoke(); true }
    fn restore(&self, cancel: &Cancellation) -> bool;
    // The editor must recheck cancellation, original selection and IME at the
    // edit boundary. An absent or uncorrelated reply carries no write fact.
    fn commit(&self, request: EditorCommit<'_>) -> Option<EditorReply>;
}

pub(crate) struct EditorOperation {
    id: String,
    session: String,
    clip: String,
    cancel: Arc<Cancellation>,
    admitted: Snapshot,
}

impl EditorOperation {
    pub(crate) fn admitted_snapshot(&self) -> &Snapshot { &self.admitted }
}

impl Coordinator {
    pub(crate) fn admit_editor(&self, session: &str, request: &str, clip: &str) -> Option<EditorOperation> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.uncertain_editor_receipt.is_some() || !matches!(state.target, Some(BoundTarget::Editor)) {
            return None;
        }
        let (cancel, id) = self.begin_attempt(&mut state, session, request, clip, false)?;
        Some(EditorOperation { id, session: session.into(), clip: clip.into(), cancel, admitted: state.snapshot.clone() })
    }

    pub(crate) fn run_native_editor(
        &self,
        operation: EditorOperation,
        editor: &dyn EditorTarget,
        read: impl FnOnce(&str, &Arc<Cancellation>) -> Option<String>,
        hide: impl FnOnce(&Arc<Cancellation>) -> bool,
        list_ports: Option<&dyn super::Ports>,
    ) -> Snapshot {
        // Only a known payload mismatch before hiding or dispatch permits a
        // separate Enter copy. No fallback on read failure or unknown replies.
        let baseline = list_ports.and_then(|ports| ports.sequence());
        let text = catch_unwind(AssertUnwindSafe(|| {
            if !operation.cancel.valid() { return None; }
            read(&operation.clip, &operation.cancel)
        })).ok().flatten();
        if text.as_deref().is_some_and(|text| !native::valid_payload(text)) && operation.cancel.valid() {
            // Retire only this operation's editor route. A later independent
            // Enter may copy while the panel is still ready; never redispatch.
            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.snapshot.operation_id == operation.admitted.operation_id
                    && matches!(state.target, Some(BoundTarget::Editor)) {
                    state.target = Some(BoundTarget::Copy);
                }
            }
            if let Some(ports) = list_ports {
                return self.editor_list_copy(operation.cancel, operation.admitted, baseline, ports);
            }
        }
        self.run_editor(operation, editor, |_, _| text.filter(|text| native::valid_payload(text)), hide)
    }

    pub(crate) fn run_editor(
        &self,
        operation: EditorOperation,
        editor: &dyn EditorTarget,
        read_text: impl FnOnce(&str, &Arc<Cancellation>) -> Option<String>,
        hide: impl FnOnce(&Arc<Cancellation>) -> bool,
    ) -> Snapshot {
        let EditorOperation { id, session, clip, cancel, mut admitted } = operation;
        let mut dispatched = false;
        let result = catch_unwind(AssertUnwindSafe(|| {
            if !cancel.valid() {
                return EditorResult::Refused;
            }
            let Some(text) = read_text(&clip, &cancel) else { return EditorResult::Refused; };
            if !cancel.valid() || !hide(&cancel) || !cancel.valid() || !editor.restore(&cancel) {
                return EditorResult::Refused;
            }
            {
                let _gate = self.send_gate.lock().unwrap_or_else(|e| e.into_inner());
                if !cancel.valid() {
                    return EditorResult::Refused;
                }
                dispatched = true;
            }
            editor.commit(EditorCommit { operation_id: &id, session: &session, text: &text, cancellation: &cancel })
                .filter(|reply| reply.operation_id == id)
                .map_or(EditorResult::Unknown, |reply| reply.result)
        })).unwrap_or(if dispatched { EditorResult::Unknown } else { EditorResult::Refused });

        admitted.phase = "terminal".into();
        if !dispatched && cancel.cleaning_failed() {
            admitted.reason = Some("cleaning_failed".into());
        } else {
            admitted.editor_result = Some(result);
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let current = state.snapshot.operation_id.as_deref() == Some(id.as_str());
        let lock_editor = result == EditorResult::Unknown && state.uncertain_editor_receipt.is_none();
        if current {
            state.cancel.take();
            state.snapshot = admitted.clone();
        }
        if lock_editor && matches!(state.target, Some(BoundTarget::Editor)) {
            state.snapshot.eligible = false;
        }
        if current || lock_editor {
            state.bump();
        }
        admitted.revision = state.snapshot.revision.clone();
        if current || lock_editor { state.last_terminal = Some(admitted.clone()); }
        if lock_editor {
            state.uncertain_editor_receipt = Some(admitted.clone());
        }
        admitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_editor_completion_keeps_its_ids_and_locks_out_the_new_editor() {
        let coordinator = Coordinator::new(true);
        assert!(coordinator.bind_editor("old"));
        let operation = coordinator.admit_editor("old", "old-request", "old-clip").unwrap();
        let id = operation.id.clone();
        struct ReplaceDuringCommit<'a>(&'a Coordinator);
        impl EditorTarget for ReplaceDuringCommit<'_> {
            fn restore(&self, _: &Cancellation) -> bool { true }
            fn commit(&self, _: EditorCommit<'_>) -> Option<EditorReply> {
                assert!(self.0.bind_editor("new"));
                None
            }
        }
        let result = coordinator.run_editor(operation, &ReplaceDuringCommit(&coordinator),
            |_, _| Some("body".into()), |_| true);
        assert_eq!(result.session_id.as_deref(), Some("old"));
        assert_eq!(result.request_id.as_deref(), Some("old-request"));
        assert_eq!(result.clip_id.as_deref(), Some("old-clip"));
        assert_eq!(result.operation_id.as_deref(), Some(id.as_str()));
        assert_eq!(result.phase, "terminal");
        assert_eq!(result.editor_result, Some(EditorResult::Unknown));
        let live = coordinator.snapshot();
        assert_eq!(live.session_id.as_deref(), Some("new"));
        assert!(!live.eligible);
        assert!(!coordinator.bind_editor("later"));
        assert_eq!(serde_json::to_value(coordinator.snapshot()).unwrap(), serde_json::to_value(live).unwrap());
    }
}
