//! Material operations serialize snapshot selection and effects. SQLite access
//! remains on the existing storage thread, and copies use the origin registry.
use super::*;
use crate::{
    export::Format,
    render::{rich::{self, Document, ImageSlot}, Params},
    store::library::{Library, LibraryRequest},
};
use serde::{Deserialize, Serialize};

pub(super) type Images = std::collections::HashMap<String, Vec<u8>>;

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
    pub share_generation: Option<String>,
}
#[derive(Serialize)]
pub(crate) struct Output {
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageSlot>,
    pub path: Option<String>,
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share_generation: Option<String>,
}
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AppendedMaterial {
    Text,
    Png,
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
    ) -> ContractResult<Option<(String, AppendedMaterial)>> {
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
            self.shared.sharing.revoke();
            self.queue_materials(request)
        })??;
        let saved = Self::wait_materials(reply)?;
        // Report the actual item from this commit, never infer the chosen
        // representation from the history format labels or a later read.
        let appended = saved.collections.iter().find(|c| c.id == *id)
            .and_then(|c| c.items.get(collection.items.len())).ok_or_else(unavailable)?;
        let material = if appended.png.is_some() { AppendedMaterial::Png } else { AppendedMaterial::Text };
        Ok(Some((collection.name.clone(), material)))
    }

    pub(crate) fn materials(&self, request: LibraryRequest) -> ContractResult<Library> {
        let mut current = self.material_gate.try_lock().map_err(|_| busy())?;
        // Invalidate before enqueue, even if the commit receipt is lost.
        if !matches!(request, LibraryRequest::Load) {
            self.shared.dynamic.clear();
            self.shared.sharing.revoke()
        }
        let library = self.read_materials(request)?;
        if current.as_ref().is_some_and(|id| !library.collections.iter().any(|c| c.id == *id)) {
            *current = None;
        }
        Ok(library)
    }
    pub(crate) fn revoke_share(&self) {
        let _guard = self.material_gate.lock().unwrap_or_else(|e| e.into_inner());
        self.shared.sharing.revoke();
    }
    pub(crate) fn share_status(&self) -> Option<String> {
        self.shared.sharing.name()
    }

    pub(crate) fn prepare_delivery(self: &Arc<Self>)
        -> impl FnOnce(Delivery) -> ContractResult<Output> + Send + 'static {
        // Capture admission before spawn_blocking. A timed-out LAN import
        // revokes access independently of the stored library revision.
        let generation = self.shared.sharing.generation();
        let runtime = self.clone();
        move |request| runtime.deliver_at(request, generation)
    }

    #[cfg(test)]
    pub(crate) fn deliver(&self, request: Delivery) -> ContractResult<Output> {
        self.deliver_at(request, self.shared.sharing.generation())
    }

    fn deliver_at(&self, request: Delivery, generation: u64) -> ContractResult<Output> {
        let _guard = self.material_gate.try_lock().map_err(|_| busy())?;
        let plain = request.template_id.is_none() && request.params.is_empty();
        if request.op == Action::Share {
            if !plain || request.share_generation.is_none() {
                return Err(ContractError::invalid_input("preview an unmodified collection before sharing"));
            }
            // A confirmation can reach the host *after* the import timed out.
            // Revision alone cannot distinguish that old preview from a new one.
            if request.share_generation.as_deref() != Some(generation.to_string().as_str()) {
                return Err(ContractError::new(ErrorCode::TargetChanged, "preview expired before sharing"));
            }
        } else if request.share_generation.is_some() {
            return Err(ContractError::invalid_input("unexpected share generation"));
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
        if request.op == Action::Share && collection.items.iter().any(|item| item.png.is_some()) {
            return Err(ContractError::invalid_input("only text collections can be shared"));
        }
        let document = rich::document(&collection.items, template, &request.params, None)?;
        let html = if matches!(request.op, Action::Copy | Action::Export) {
            self.material_html(&request.revision, &document, request.op == Action::Copy)?
        } else {
            None
        };
        if self.shared.closing.closing() {
            return Err(busy());
        }
        let mut result = Output {
            text: document.text,
            images: document.images,
            path: None,
            token: None,
            share_generation: None,
        };
        match request.op {
            Action::Preview => {
                if plain && result.images.is_empty() {
                    result.share_generation = Some(generation.to_string());
                }
            }
            Action::Copy => self.copy_material(&result.text, html, None, None)?,
            Action::Export => {
                result.path = Some(self.export_material(&result.text, html.as_deref())?)
            }
            Action::Share => {
                result.token = Some(self.shared.sharing.publish_at(
                    generation,
                    &collection.id,
                    &collection.name,
                    &result.text,
                )?)
            }
        }
        Ok(result)
    }

    fn material_images(&self, revision: &str, ids: Vec<String>) -> ContractResult<Images> {
        if self.shared.closing.closing() {
            return Err(busy());
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let timeout = Duration::from_secs(5);
        self.queries
            .try_send(Query::MaterialImages(revision.into(), ids, Instant::now() + timeout, tx))
            .map_err(|_| busy())?;
        self.shared.wake.notify_all();
        rx.recv_timeout(timeout)
            .map_err(|_| ContractError::new(ErrorCode::Timeout, "image query timed out"))?
    }

    pub(crate) fn material_thumbnail(&self, revision: &str, id: &str) -> ContractResult<crate::png_clip::Thumbnail> {
        // Only one decoding thumbnail at once. Revision and item ID are
        // checked in the SQLite snapshot, independently of sharing and tickets.
        let _guard = self.thumbnail_gate.try_lock().map_err(|_| busy())?;
        let images = self.material_images(revision, vec![id.into()])?;
        crate::png_clip::thumbnail(images.get(id).ok_or_else(unavailable)?)
    }

    pub(super) fn material_html(&self, revision: &str, doc: &Document, copy: bool) -> ContractResult<Option<Vec<u8>>> {
        if doc.images.is_empty() {
            return Ok(None);
        }
        let ids = doc.images.iter().map(|image| image.item_id.clone()).collect();
        let data = self.material_images(revision, ids)?;
        // Decode outside SQLite's owner thread. The output is built from host
        // metadata only and cannot include renderer-provided HTML or URLs.
        doc.render_html(&data, copy, || self.shared.closing.closing()).map(Some)
    }

    pub(super) fn export_material(&self, text: &str, html: Option<&[u8]>) -> ContractResult<String> {
        let (format, bytes) = match html {
            Some(bytes) => (Format::Html, bytes),
            None => (Format::Markdown, text.as_bytes()),
        };
        crate::export::export(Path::new(&self.data_dir), format, bytes)
    }

    pub(super) fn copy_before(
        &self,
        text: &str,
        expires: Option<Instant>,
        policy_epoch: Option<i64>,
    ) -> ContractResult<()> {
        self.copy_material(text, None, expires, policy_epoch)
    }

    pub(super) fn copy_material(
        &self,
        text: &str,
        html: Option<Vec<u8>>,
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
                    html,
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
    storage(shared, store, deadline)?.library_while(request, &|| {
        if Instant::now() >= deadline || shared.closing.closing() { return Err(busy()); }
        Ok(())
    })
}

pub(super) fn storage<'a>(
    shared: &SharedRuntime,
    store: &'a mut Option<Store>,
    deadline: Instant,
) -> ContractResult<&'a mut Store> {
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
    store.as_mut().ok_or_else(unavailable)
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
                png: None,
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
                share_generation: None,
            },
            saved,
        )
    }

    #[test]
    #[ignore = "requires release CLI, Node and MCP Inspector in an isolated test directory"]
    fn real_preview_client() {
        let rt = HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap();
        let (mut request, _) = seed(&rt);
        request.share_generation = rt.deliver(request.clone()).unwrap().share_generation;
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
    fn secure_media_thumbnail_wait_allows_revoking_an_existing_grant() {
        let mut rt = HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap();
        let (mut request, _) = seed(&rt);
        request.share_generation = rt.deliver(request.clone()).unwrap().share_generation;
        request.op = Action::Share;
        rt.deliver(request).unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        let original = std::mem::replace(&mut rt.queries, tx);
        std::thread::scope(|scope| {
            let job = scope.spawn(|| rt.material_thumbnail("2", "image"));
            let Query::MaterialImages(_, _, _, reply) = rx.recv_timeout(Duration::from_secs(2)).unwrap()
                else { panic!() };
            assert!(rt.material_gate.try_lock().is_ok(), "thumbnail blocked revocation");
            rt.revoke_share();
            assert!(rt.share_status().is_none());
            assert!(rt.material_thumbnail("2", "another").is_err());
            reply.send(Ok(Images::from([("image".into(), crate::png_clip::sample_png(2, 2))]))).unwrap();
            job.join().unwrap().unwrap();
        });
        rt.queries = original;
        rt.shutdown(Duration::from_secs(3)).unwrap();
    }

    #[test]
    fn secure_media_close_during_backup_can_publish_and_cancel_before_output() {
        use crate::store::{Payload, Snapshot, SourceConfidence};
        let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap())
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&root).unwrap();
        let rt = Arc::new(HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap());
        rt.shared.state.lock().unwrap().user_enabled = false;
        let mut db = Store::open_in_memory().unwrap();
        let source = db.insert(&Snapshot {
            capture_id: uuid::Uuid::new_v4().to_string(), captured_at_ms: 1,
            source_process: None, source_confidence: SourceConfidence::Unknown, omitted_formats: vec![],
            payloads: vec![Payload { format_name: "PNG".into(), data: crate::png_clip::sample_png(2, 2) }],
        }).unwrap().clip_id.to_string();
        let collection_id = uuid::Uuid::new_v4().to_string();
        let mut library = db.library(LibraryRequest::Load).unwrap();
        library.collections.push(Collection { id: collection_id.clone(), name: "合成图".into(), items: vec![] });
        let revision = db.library(LibraryRequest::Save { library }).unwrap().revision;
        db.library(LibraryRequest::Append { revision, collection_id, clip_ids: vec![source] }).unwrap();
        let closing = rt.clone();
        crate::store::library::BEFORE_DECODE.set(Some(Box::new(move || {
            assert!(closing.shared.state.try_lock().is_ok(), "backup blocked the shutdown state lock");
            assert!(closing.shared.gate.try_lock().is_ok(), "backup held the capture gate");
            closing.begin_shutdown(Instant::now() + Duration::from_secs(3));
        })));
        let result = manage_on_storage(&rt.shared, &mut Some(db), HistoryManagement::Backup {},
            &root, Instant::now() + Duration::from_secs(5));
        assert!(rt.shared.closing.closing());
        assert!(matches!(result, Err(e) if e.code == ErrorCode::Busy));
        assert!(std::fs::read_dir(root.join("backups")).unwrap().next().is_none());
        rt.shutdown(Duration::from_secs(3)).unwrap();
    }

    #[test]
    fn mixed_materials_saved_static_and_dynamic_html_export_without_exposing_bytes() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        use crate::store::{Payload, Snapshot, SourceConfidence};
        let path = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap())
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&path).unwrap();
        let history = path.join("history.sqlite3");
        let mut db = Store::open(&history).unwrap();
        let png = crate::png_clip::private_animation(2);
        let id = db.insert(&Snapshot {
            capture_id: uuid::Uuid::new_v4().to_string(),
            captured_at_ms: 1, source_process: None,
            source_confidence: SourceConfidence::Unknown,
            omitted_formats: vec![],
            payloads: vec![Payload { format_name: "PNG".into(), data: png.clone() }],
        }).unwrap().clip_id.to_string();
        drop(db);
        let rt = HostRuntime::for_test_file(history, Arc::new(|_, _| {})).unwrap();
        let (mut request, mut library) = seed(&rt);
        let dynamic = uuid::Uuid::new_v4().to_string();
        library.templates.push(Template {
            id: dynamic.clone(), name: "图文日期".into(), body: "{{@date}} {{材料}}".into(),
        });
        let library = rt.materials(LibraryRequest::Save { library }).unwrap();
        let saved = rt.materials(LibraryRequest::Append {
            revision: library.revision, collection_id: request.collection_id.clone(), clip_ids: vec![id],
        }).unwrap();
        let image = &saved.collections[0].items[1];
        let thumbnail = rt.material_thumbnail(&saved.revision, &image.id).unwrap();
        assert_eq!(serde_json::to_value(thumbnail).unwrap()["source_width"], 4);
        assert!(rt.material_thumbnail(&request.revision, &image.id).is_err());
        request.revision = saved.revision;
        request.template_id = Some(saved.templates[0].id.clone());
        request.params.insert("主题".into(), "😀<b> [图片 1]".into());
        let preview = rt.deliver(request.clone()).unwrap();
        let value = serde_json::to_value(&preview).unwrap();
        let bytes = STANDARD.encode(&png);
        assert!(!value.to_string().contains(&bytes));
        assert_eq!(value["images"][0]["offset"], preview.text.trim_end_matches("[图片 1]").encode_utf16().count());
        request.op = Action::Export;
        let filename = rt.deliver(request.clone()).unwrap().path.unwrap();
        assert!(filename.ends_with(".html"));
        let html = std::fs::read_to_string(&filename).unwrap();
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("😀&lt;b&gt; [图片 1]"));
        crate::png_clip::check_delivered_animation(&html, 1);
        assert!(!html.contains("<b>"));
        let preview = dynamic::Request::Preview {
            revision: request.revision, collection_id: request.collection_id,
            template_id: dynamic, params: Params::new(), read_clipboard: false,
        };
        let dynamic::Response::Preview { text, ticket, images } = rt.dynamic(preview).unwrap() else { panic!() };
        assert_eq!(images.len(), 1);
        let dynamic::Response::Finished { path: Some(file) } =
            rt.dynamic(dynamic::Request::Export { ticket: ticket.clone() }).unwrap() else { panic!() };
        assert!(file.ends_with(".html"));
        let html = std::fs::read_to_string(file).unwrap();
        assert!(html.contains(&text[..10]));
        crate::png_clip::check_delivered_animation(&html, 1);
        assert!(rt.dynamic(dynamic::Request::Export { ticket }).is_err());
        rt.shutdown(Duration::from_secs(3)).unwrap();
    }

    #[test]
    fn only_a_current_plain_preview_can_be_used_for_a_share_after_revocation() {
        let rt = HostRuntime::for_test_memory(Arc::new(|_, _| {})).unwrap();
        let (preview, lib) = seed(&rt);
        let result = rt.deliver(preview.clone()).unwrap();
        let stamp = result.share_generation.clone().unwrap();
        assert_eq!(serde_json::to_value(&result).unwrap()["share_generation"], stamp);
        let mut share = Delivery { op: Action::Share, ..preview.clone() };
        assert!(rt.deliver(share.clone()).is_err());
        share.share_generation = Some(format!("0{stamp}"));
        assert!(rt.deliver(share.clone()).is_err());
        share.share_generation = Some(stamp);
        assert!(rt.deliver(Delivery { op: Action::Copy, ..share.clone() }).is_err());
        let token = rt.deliver(share.clone()).unwrap().token.unwrap();
        rt.revoke_share();
        assert!(crate::sharing::tests::open(&token).is_err());
        assert!(matches!(rt.deliver(share.clone()), Err(e) if e.code == ErrorCode::TargetChanged));
        assert_eq!(rt.share_status(), None);
        let mut template = preview.clone();
        template.template_id = Some(lib.templates[0].id.clone());
        template.params.insert("主题".into(), "title".into());
        let rendered = rt.deliver(template).unwrap();
        assert!(serde_json::to_value(&rendered).unwrap().get("share_generation").is_none());
        share.share_generation = rt.deliver(preview).unwrap().share_generation;
        assert!(rt.deliver(share).unwrap().token.is_some());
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
            share_generation: rt.deliver(request.clone()).unwrap().share_generation,
            ..request.clone()
        };
        assert!(rt.deliver(share.clone()).unwrap().token.is_some());
        assert_eq!(rt.share_status().as_deref(), Some("示例"));
        let next = rt.materials(LibraryRequest::Save { library: lib }).unwrap();
        assert_eq!(rt.share_status(), None);
        assert!(matches!(rt.deliver(share.clone()),Err(e) if e.code==ErrorCode::TargetChanged));
        let fresh = Delivery { revision: next.revision, ..request };
        let preview = rt.deliver(fresh.clone()).unwrap();
        assert_ne!(share.share_generation, preview.share_generation);
        rt.deliver(Delivery {
            op: Action::Share, share_generation: preview.share_generation, ..fresh
        }).unwrap();
        rt.begin_shutdown(Instant::now() + Duration::from_secs(3));
        assert_eq!(rt.share_status(), None);
        assert!(rt.materials(LibraryRequest::Load).is_err());
        rt.shutdown(Duration::from_secs(3)).unwrap();
    }
}
