//! Material operations serialize snapshot selection and effects. SQLite access
//! remains on the existing storage thread, and copies use the origin registry.
use super::*;
use crate::{
    export::Format,
    render::{self, Params},
    store::library::{Library, LibraryRequest},
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Preview,
    Copy,
    Export,
    Share,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Delivery {
    pub op: Action,
    pub revision: String,
    pub collection_id: String,
    pub template_id: Option<String>,
    pub params: Params,
}
#[derive(Serialize)]
pub(crate) struct Output {
    pub text: String,
    pub path: Option<String>,
    pub token: Option<String>,
}
impl HostRuntime {
    fn queue_materials(&self, request: LibraryRequest) -> ContractResult<Receiver<ContractResult<Library>>> {
        if self.shared.closing.closing() {
            return Err(busy());
        }
        let (tx, rx) = mpsc::sync_channel(1);
        self.queries
            .try_send(Query::Library(
                request,
                Instant::now() + Duration::from_secs(5),
                tx,
            ))
            .map_err(|_| busy())?;
        self.shared.wake.notify_all();
        Ok(rx)
    }
    fn wait_materials(rx: Receiver<ContractResult<Library>>) -> ContractResult<Library> {
        rx.recv_timeout(Duration::from_secs(10)).map_err(|_| {
            ContractError::new(
                ErrorCode::Timeout,
                "library outcome unknown; reload before retrying",
            )
        })?
    }
    pub(super) fn read_materials(&self, request: LibraryRequest) -> ContractResult<Library> {
        Self::wait_materials(self.queue_materials(request)?)
    }

    pub(crate) fn choose_collection(&self, revision: &str, id: Option<String>) -> ContractResult<()> {
        let mut current = self.material_gate.try_lock().map_err(|_| busy())?;
        let library = self.read_materials(LibraryRequest::Load)?;
        if library.revision != revision || id.as_ref().is_some_and(|id| !library.collections.iter().any(|c| c.id == *id)) {
            return Err(ContractError::new(ErrorCode::TargetChanged, "reload library before selecting"));
        }
        *current = id;
        Ok(())
    }

    pub(crate) fn current_collection(&self) -> ContractResult<Option<String>> {
        Ok(self.material_gate.try_lock().map_err(|_| busy())?.clone())
    }

    pub(crate) fn append_to_current(
        &self,
        panel: &crate::manual_panel::PanelSessions,
        session: &str,
        clip_id: String,
    ) -> ContractResult<Option<String>> {
        panel.admit(session, || ())?;
        let mut current = self.material_gate.try_lock().map_err(|_| busy())?;
        let Some(id) = current.as_ref() else { return Ok(None); };
        let library = self.read_materials(LibraryRequest::Load)?;
        let Some(collection) = library.collections.iter().find(|c| c.id == *id) else {
            *current = None;
            return Ok(None);
        };
        let request = LibraryRequest::Append {
            revision: library.revision,
            collection_id: id.clone(),
            clip_ids: vec![clip_id],
        };
        // Session replacement and admission are atomic. Never hold the panel lock
        // while waiting for SQLite, and never return the collection to the panel.
        let reply = panel.admit(session, || {
            self.shared.dynamic.clear();
            self.sharing.revoke();
            self.queue_materials(request)
        })??;
        Self::wait_materials(reply)?;
        Ok(Some(collection.name.clone()))
    }

    pub(crate) fn materials(&self, request: LibraryRequest) -> ContractResult<Library> {
        let mut current = self.material_gate.try_lock().map_err(|_| busy())?;
        // Invalidate before enqueue, even if the commit receipt is lost.
        if !matches!(request, LibraryRequest::Load) {
            self.shared.dynamic.clear();
            self.sharing.revoke()
        }
        let library = self.read_materials(request)?;
        if current.as_ref().is_some_and(|id| !library.collections.iter().any(|c| c.id == *id)) {
            *current = None;
        }
        Ok(library)
    }
    pub(crate) fn revoke_share(&self) {
        let _guard = self.material_gate.lock().unwrap_or_else(|e| e.into_inner());
        self.sharing.revoke();
    }
    pub(crate) fn share_status(&self) -> Option<String> {
        self.sharing.name()
    }

    pub(crate) fn deliver(&self, request: Delivery) -> ContractResult<Output> {
        let _guard = self.material_gate.try_lock().map_err(|_| busy())?;
        if request.op == Action::Share
            && (request.template_id.is_some() || !request.params.is_empty())
        {
            return Err(ContractError::invalid_input(
                "only unmodified collections can be shared",
            ));
        }
        let library = self.read_materials(LibraryRequest::Load)?;
        let changed = || {
            ContractError::new(
                ErrorCode::TargetChanged,
                "reload the collection before delivery",
            )
        };
        if library.revision != request.revision {
            return Err(changed());
        }
        let collection = library
            .collections
            .iter()
            .find(|c| c.id == request.collection_id)
            .ok_or_else(changed)?;
        let template = request
            .template_id
            .as_ref()
            .map(|id| {
                library
                    .templates
                    .iter()
                    .find(|t| t.id == *id)
                    .map(|t| t.body.as_str())
                    .ok_or_else(changed)
            })
            .transpose()?;
        let text = render::render(
            collection.items.iter().map(|i| i.text.as_str()),
            template,
            &request.params,
        )?;
        if self.shared.closing.closing() {
            return Err(busy());
        }
        let mut result = Output {
            text,
            path: None,
            token: None,
        };
        match request.op {
            Action::Preview => (),
            Action::Copy => self.copy_before(&result.text, None, None)?,
            Action::Export => {
                result.path = Some(crate::export::export(
                    Path::new(&self.data_dir),
                    Format::Markdown,
                    result.text.as_bytes(),
                )?)
            }
            Action::Share => {
                result.token = Some(self.sharing.publish(
                    &collection.id,
                    &collection.name,
                    &result.text,
                )?)
            }
        }
        Ok(result)
    }

    pub(super) fn copy_before(
        &self,
        text: &str,
        expires: Option<Instant>,
        policy_epoch: Option<i64>,
    ) -> ContractResult<()> {
        let bytes: Vec<u8> = text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        if bytes.len() > MAX_TEXT_FORMAT_BYTES {
            return Err(ContractError::new(
                ErrorCode::CapacityExceeded,
                "clipboard text too large",
            ));
        }
        let budget = Instant::now() + COPY_BUDGET;
        let deadline = expires.map_or(budget, |at| at.min(budget));
        let rx = self
            .queue_copy(
                CopySource::Material {
                    data: bytes,
                    policy_epoch,
                },
                deadline,
            )
            .map_err(|e| e.error)?;
        wait_for_copy(rx, COPY_BUDGET).map_err(|failure| copy_error(failure, deadline, expires))?;
        Ok(())
    }

    pub(crate) fn export_png(&self, id: i64) -> ContractResult<String> {
        let _guard = self.material_gate.try_lock().map_err(|_| busy())?;
        let bytes = self.get_png_bytes(id, None)?;
        if self.shared.closing.closing() {
            return Err(busy());
        }
        crate::export::export(Path::new(&self.data_dir), Format::Png, &bytes)
    }
}

fn copy_error(failure: CopyFailure, deadline: Instant, expires: Option<Instant>) -> ContractError {
    if failure.may_have_written {
        ContractError::new(ErrorCode::Timeout, "copy outcome unknown")
    } else if failure.error.code == ErrorCode::Timeout
        && Some(deadline) == expires
        && Instant::now() >= deadline
    {
        ContractError::new(ErrorCode::TargetChanged, "preview expired before copy")
    } else {
        failure.error
    }
}

#[test]
fn an_ordinary_material_copy_timeout_is_not_a_stale_preview() {
    let now = Instant::now();
    let timeout = || CopyFailure::from(ContractError::new(ErrorCode::Timeout, "expired"));
    assert_eq!(copy_error(timeout(), now, None).code, ErrorCode::Timeout);
    assert_eq!(
        copy_error(timeout(), now, Some(now + COPY_BUDGET)).code,
        ErrorCode::Timeout
    );
    assert_eq!(
        copy_error(timeout(), now, Some(now)).code,
        ErrorCode::TargetChanged
    );
    let mut unknown = timeout();
    unknown.may_have_written = true;
    assert_eq!(copy_error(unknown, now, Some(now)).code, ErrorCode::Timeout);
}

fn busy() -> ContractError {
    ContractError::new(ErrorCode::Busy, "material operation unavailable")
}

pub(super) fn on_storage(
    shared: &SharedRuntime,
    store: &mut Option<Store>,
    request: LibraryRequest,
    deadline: Instant,
) -> ContractResult<Library> {
    if Instant::now() >= deadline || shared.closing.closing() {
        return Err(busy());
    }
    if shared
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .storage_failed
    {
        return Err(unavailable());
    }
    store.as_mut().ok_or_else(unavailable)?.library(request)
}
#[cfg(all(test, feature = "test-fixtures"))]
mod tests {
    use super::*;
    use crate::store::library::{Collection, Item, Template};
    pub(super) fn seed(rt: &HostRuntime) -> (Delivery, Library) {
        let make_id = || uuid::Uuid::new_v4().to_string();
        let mut library = rt.materials(LibraryRequest::Load).unwrap();
        let id = make_id();
        library.collections.push(Collection {
            id: id.clone(),
            name: "示例".into(),
            items: vec![Item {
                id: make_id(),
                text: "输入 {{主题}}".into(),
            }],
        });
        library.templates.push(Template {
            id: make_id(),
            name: "摘要".into(),
            body: "# {{主题}}\n{{材料}}".into(),
        });
        let saved = rt.materials(LibraryRequest::Save { library }).unwrap();
        (
            Delivery {
                op: Action::Preview,
                revision: saved.revision.clone(),
                collection_id: id,
                template_id: None,
                params: Params::new(),
            },
            saved,
        )
    }

    #[test]
    #[ignore = "requires release CLI, Node and MCP Inspector in an isolated test directory"]
    fn real_preview_client() {
        let rt = HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap();
        let (mut request, _) = seed(&rt);
        request.op = Action::Share;
        let id = request.collection_id.clone();
        let token = rt.deliver(request).unwrap().token.unwrap();
        for mode in ["active", "revoked"] {
            if mode == "revoked" {
                rt.revoke_share();
            }
            let result =
                std::process::Command::new(std::env::var_os("PINFEATHER_TEST_NODE").unwrap())
                    .arg(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../tools/verify-preview-client.mjs"
                    ))
                    .args([mode, &id])
                    .env("PINFEATHER_TOKEN", &token)
                    .status()
                    .unwrap();
            assert!(result.success());
        }
        rt.shutdown(Duration::from_secs(3)).unwrap();
    }

    #[test]
    fn saved_snapshot_matches_preview_export_and_lifetime() {
        let path = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap())
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&path).unwrap();
        let rt =
            HostRuntime::for_test_file(path.join("history.sqlite3"), Arc::new(|_, _| {})).unwrap();
        let (request, lib) = seed(&rt);
        let mut templated = request.clone();
        templated.template_id = Some(lib.templates[0].id.clone());
        templated.params.insert("主题".into(), "标题".into());
        let result = rt.deliver(templated.clone()).unwrap();
        assert_eq!(result.text, "# 标题\n输入 {{主题}}");
        assert!(result.token.is_none() && result.path.is_none());
        templated.op = Action::Export;
        let filename = rt.deliver(templated.clone()).unwrap().path.unwrap();
        assert_eq!(std::fs::read_to_string(filename).unwrap(), result.text);
        templated.op = Action::Share;
        assert!(rt.deliver(templated).is_err());
        let share = Delivery {
            op: Action::Share,
            ..request.clone()
        };
        assert!(rt.deliver(share.clone()).unwrap().token.is_some());
        assert_eq!(rt.share_status().as_deref(), Some("示例"));
        let next = rt.materials(LibraryRequest::Save { library: lib }).unwrap();
        assert_eq!(rt.share_status(), None);
        assert!(matches!(rt.deliver(share.clone()),Err(e) if e.code==ErrorCode::TargetChanged));
        rt.deliver(Delivery {
            revision: next.revision,
            ..share
        })
        .unwrap();
        rt.begin_shutdown(Instant::now() + Duration::from_secs(3));
        assert_eq!(rt.share_status(), None);
        assert!(rt.materials(LibraryRequest::Load).is_err());
        rt.shutdown(Duration::from_secs(3)).unwrap();
    }
}
