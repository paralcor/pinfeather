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
}

impl Coordinator {
    pub(crate) fn admit_editor(&self, session: &str, request: &str, clip: &str) -> Option<EditorOperation> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.editor_uncertain || !matches!(state.target, Some(BoundTarget::Editor)) {
            return None;
        }
        let (cancel, id) = self.begin_attempt(&mut state, session, request, clip)?;
        Some(EditorOperation { id, session: session.into(), clip: clip.into(), cancel })
    }

    pub(crate) fn run_editor(
        &self,
        operation: EditorOperation,
        editor: &dyn EditorTarget,
        read_text: impl FnOnce(&str, &Arc<Cancellation>) -> Option<String>,
        hide: impl FnOnce(&Cancellation) -> bool,
    ) -> Snapshot {
        let EditorOperation { id, session, clip, cancel } = operation;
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

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if result == EditorResult::Unknown {
            state.editor_uncertain = true;
            if matches!(state.target, Some(BoundTarget::Editor)) && state.snapshot.eligible {
                state.snapshot.eligible = false;
                state.bump();
            }
        }
        if state.snapshot.operation_id.as_deref() == Some(id.as_str()) {
            state.cancel.take();
            state.snapshot.phase = "terminal".into();
            state.snapshot.editor_result = Some(result);
            state.bump();
        }
        state.snapshot.clone()
    }
}
