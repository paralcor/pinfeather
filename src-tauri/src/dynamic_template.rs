//! Explicit, single-use template previews. Only the main window receives a
//! preview ticket. This state is never serialized into the material library.
use super::*;
use crate::{
    clipboard::{
        capture::{CaptureResult, Owner},
        protocol::{ValidatedSnapshot, WorkerMessage},
    },
    render::{self, Params},
    store::library::LibraryRequest,
};
use serde::{Deserialize, Serialize};

#[cfg(test)]
#[path = "dynamic_template_tests.rs"]
mod tests;

#[derive(Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Preview {
        revision: String,
        collection_id: String,
        template_id: String,
        params: Params,
        read_clipboard: bool,
    },
    Copy {
        ticket: String,
    },
    Export {
        ticket: String,
    },
    Discard {
        ticket: String,
    },
}

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum Response {
    Preview {
        text: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        images: Vec<render::rich::ImageSlot>,
        ticket: String,
    },
    Finished { path: Option<String> },
}

struct Frozen {
    ticket: String,
    document: render::rich::Document,
    expires: Instant,
    revision: String,
    policy_epoch: Option<i64>,
}

struct ReadOnce {
    request: WorkerMessage,
    baseline: u32,
    deadline: Instant,
    reply: SyncSender<ContractResult<String>>,
}

#[derive(Default)]
pub(crate) struct State {
    frozen: Mutex<Option<Frozen>>,
    read: Mutex<Option<ReadOnce>>,
}

fn changed() -> ContractError {
    ContractError::new(
        ErrorCode::TargetChanged,
        "template preview expired or changed",
    )
}
fn denied() -> ContractError {
    ContractError::new(
        ErrorCode::PermissionUnknown,
        "current clipboard text is not eligible",
    )
}
fn replaced() -> ContractError {
    ContractError::new(
        ErrorCode::ClipboardChanged,
        "clipboard changed during preview",
    )
}
fn busy() -> ContractError {
    ContractError::new(ErrorCode::Busy, "template preview is busy")
}

impl State {
    pub(super) fn expire(&self, now: Instant) {
        if let Ok(mut current) = self.frozen.try_lock() {
            if current.as_ref().is_some_and(|p| p.expires <= now) {
                *current = None;
            }
        }
    }

    pub(super) fn clear(&self) {
        self.frozen.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    fn take(&self, ticket: &str) -> ContractResult<Frozen> {
        let mut current = self.frozen.lock().unwrap_or_else(|e| e.into_inner());
        if current.as_ref().is_none_or(|p| p.ticket != ticket) {
            return Err(changed());
        }
        current.take().ok_or_else(changed)
    }
}

fn current_sequence() -> u32 {
    unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() }
}

fn local_time() -> (String, String) {
    let mut t = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    unsafe {
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
    }
    (
        format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay),
        format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond),
    )
}

pub(super) fn check_state(s: &CaptureState, epoch: i64) -> ContractResult<()> {
    if s.stopping
        || s.settings_blocked
        || s.settings_saving
        || !s.settings_known
        || !s.storage_ready
        || s.storage_failed
        || s.epoch != epoch
    {
        return Err(denied());
    }
    Ok(())
}

// Inspect only owner metadata before dispatch. The worker then requires the
// exact same owner and sequence while it holds the clipboard open.
fn read_authorized(
    state: &Mutex<CaptureState>,
    request: &WorkerMessage,
    baseline: u32,
    owner: &Owner,
    sequence: impl Fn() -> u32,
    read: impl FnOnce() -> ContractResult<ValidatedSnapshot>,
) -> ContractResult<String> {
    {
        let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
        check_state(&s, request.policy_epoch)?;
        if !owner.known() || !s.owner_allowed(owner.process.as_deref()) {
            return Err(denied());
        }
        if baseline == 0 || sequence() != baseline {
            return Err(replaced());
        }
    }
    let snapshot = read()?;
    if snapshot.message() != *request {
        return Err(denied());
    }
    if snapshot.response.result != CaptureResult::Captured {
        // Worker failure responses intentionally omit owner and data.
        use crate::clipboard::capture::CaptureReason::*;
        return Err(match snapshot.response.reason {
            Some(Busy) => busy(),
            Some(ZeroSequence | SequenceChanged) => replaced(),
            Some(Deadline) => ContractError::new(ErrorCode::Timeout, "template read timed out"),
            _ => denied(),
        });
    }
    if snapshot.response.owner != *owner {
        return Err(denied());
    }
    let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
    extract(&mut s, request, baseline, sequence(), snapshot)
}

// Check the format, owner, exclusions and sequence again at the point of use.
// A private or unsupported clipboard cannot fall back to a previous history item.
fn extract(
    s: &mut CaptureState,
    request: &WorkerMessage,
    baseline: u32,
    current: u32,
    snapshot: ValidatedSnapshot,
) -> ContractResult<String> {
    check_state(s, request.policy_epoch)?;
    let r = &snapshot.response;
    if snapshot.contains_grant || snapshot.internal_origin.is_some() || r.cloud_marker_anomaly {
        return Err(denied());
    }
    if baseline == 0
        || baseline != current
        || baseline != r.sequence_before
        || baseline != r.sequence_locked
        || baseline != r.sequence_after
    {
        return Err(replaced());
    }
    let process = r.owner.process.as_deref().ok_or_else(denied)?;
    if normalize_windows_exe_path(process).is_err() || !s.owner_allowed(Some(process)) {
        return Err(denied());
    }
    let text = snapshot
        .payloads
        .into_iter()
        .find(|p| p.format_name == "CF_UNICODETEXT")
        .ok_or_else(denied)?;
    let words: Vec<u16> = text
        .data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| u16::from_le_bytes(*p))
        .take_while(|word| *word != 0)
        .collect();
    let body = String::from_utf16(&words).map_err(|_| denied())?;
    if body.trim().is_empty() {
        return Err(denied());
    }
    Ok(body)
}

impl SharedRuntime {
    // Capture is serialized by the original worker owner. This read has no
    // capture ticket, queue insertion, history event or Double Copy effect.
    pub(super) fn poll_template(&self, pipeline: &mut CapturePipeline) -> bool {
        let Some(read) = self
            .dynamic
            .read
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        else {
            return false;
        };
        let result = (|| {
            if self.closing.closing() || Instant::now() >= read.deadline {
                return Err(busy());
            }
            let owner = crate::clipboard::windows::WindowsClipboard::current_owner();
            read_authorized(
                &self.state,
                &read.request,
                read.baseline,
                &owner,
                current_sequence,
                || {
                    if Instant::now() >= read.deadline || self.closing.closing() {
                        return Err(busy());
                    }
                    let snapshot = pipeline.template_snapshot(
                        &read.request,
                        read.baseline,
                        &owner,
                        read.deadline,
                    )?;
                    if Instant::now() >= read.deadline || self.closing.closing() {
                        return Err(busy());
                    }
                    Ok(snapshot)
                },
            )
        })();
        let _ = read.reply.send(result);
        true
    }
}

impl HostRuntime {
    fn read_for_template(&self, baseline: u32) -> ContractResult<String> {
        if !self.production || baseline == 0 || self.shared.closing.closing() {
            return Err(denied());
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let (reply, rx) = mpsc::sync_channel(1);
        let epoch = {
            let s = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            check_state(&s, s.epoch)?;
            if !s.listener_ready || s.worker_service == "failed" {
                return Err(denied());
            }
            s.epoch
        };
        let request = WorkerMessage {
            version: 1,
            capture_id: uuid::Uuid::new_v4().simple().to_string(),
            policy_epoch: epoch,
        };
        {
            let mut pending = self
                .shared
                .dynamic
                .read
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if pending.is_some() {
                return Err(busy());
            }
            *pending = Some(ReadOnce {
                request,
                baseline,
                deadline,
                reply,
            });
        }
        self.shared.wake.notify_all();
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| {
                self.shared
                    .dynamic
                    .read
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                ContractError::new(ErrorCode::Timeout, "template read timed out")
            })?
    }

    pub(crate) fn dynamic(&self, request: Request) -> ContractResult<Response> {
        let baseline = if self.production
            && matches!(
                request,
                Request::Preview {
                    read_clipboard: true,
                    ..
                }
            ) {
            current_sequence()
        } else {
            0
        };
        self.dynamic_with(request, || self.read_for_template(baseline))
    }

    pub(super) fn dynamic_with(
        &self,
        request: Request,
        read: impl FnOnce() -> ContractResult<String>,
    ) -> ContractResult<Response> {
        let dynamic = &self.shared.dynamic;
        if let Request::Discard { ticket } = &request {
            let _ = dynamic.take(ticket);
            return Ok(Response::Finished { path: None });
        }
        let _guard = self.material_gate.try_lock().map_err(|_| busy())?;
        if self.shared.closing.closing() {
            return Err(busy());
        }
        let copy = matches!(&request, Request::Copy { .. });
        match request {
            Request::Preview {
                revision,
                collection_id,
                template_id,
                params,
                read_clipboard,
            } => {
                dynamic.clear();
                let library = self.read_materials(LibraryRequest::Load)?;
                if library.revision != revision {
                    return Err(changed());
                }
                let collection = library
                    .collections
                    .iter()
                    .find(|c| c.id == collection_id)
                    .ok_or_else(changed)?;
                let body = &library
                    .templates
                    .iter()
                    .find(|t| t.id == template_id)
                    .ok_or_else(changed)?
                    .body;
                if render::dynamic_slots(body)? != Some(read_clipboard) {
                    return Err(denied());
                }
                let (date, time) = local_time();
                let render = |clipboard: Option<&str>| {
                    render::rich::document(
                        &collection.items,
                        Some(body),
                        &params,
                        Some(&render::Snapshot {
                            date: &date,
                            time: &time,
                            clipboard,
                        }),
                    )
                };
                // Validate all user fields and the fixed part of the output before reading anything.
                let mut document = render(read_clipboard.then_some("x"))?;
                let policy_epoch = if read_clipboard {
                    let epoch = self
                        .shared
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .epoch;
                    let input = read()?;
                    document = render(Some(&input))?;
                    check_state(
                        &self.shared.state.lock().unwrap_or_else(|e| e.into_inner()),
                        epoch,
                    )?;
                    Some(epoch)
                } else {
                    None
                };
                let ticket = uuid::Uuid::new_v4().to_string();
                let mut slot = dynamic.frozen.lock().unwrap_or_else(|e| e.into_inner());
                if self.shared.closing.closing() {
                    return Err(busy());
                }
                let result = Response::Preview {
                    ticket: ticket.clone(),
                    text: document.text.clone(),
                    images: document.images.clone(),
                };
                *slot = Some(Frozen {
                    ticket,
                    document,
                    revision,
                    policy_epoch,
                    expires: Instant::now() + Duration::from_secs(120),
                });
                Ok(result)
            }
            Request::Copy { ticket } | Request::Export { ticket } => {
                let frozen = dynamic.take(&ticket)?;
                if self.read_materials(LibraryRequest::Load)?.revision != frozen.revision
                    || self.shared.closing.closing()
                    || Instant::now() >= frozen.expires
                {
                    return Err(changed());
                }
                let html = self.material_html(&frozen.revision, &frozen.document, copy)?;
                // Fetching and validating PNG bytes can outlive the original ticket.
                if self.shared.closing.closing() || Instant::now() >= frozen.expires {
                    return Err(changed());
                }
                if let Some(epoch) = frozen.policy_epoch {
                    check_state(
                        &self.shared.state.lock().unwrap_or_else(|e| e.into_inner()),
                        epoch,
                    )?;
                }
                let path = if copy {
                    self.copy_material(&frozen.document.text, html, Some(frozen.expires), frozen.policy_epoch)?;
                    None
                } else {
                    Some(self.export_material(&frozen.document.text, html.as_deref())?)
                };
                Ok(Response::Finished { path })
            }
            Request::Discard { .. } => unreachable!(),
        }
    }
}
