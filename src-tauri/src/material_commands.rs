//! Restricted to the main product window. No reader command takes a path or
//! raw clipboard data from the renderer.
use super::{authorize_main, join_failed};
use crate::{
    contracts::{
        parse_positive_id_str, positive_id_as_i64, ContractError, ContractResult, ErrorCode,
    },
    host::{
        materials::{AppendedMaterial, Delivery, Output},
        HostRuntime,
    },
    measurement::Measurement,
    store::library::{Library, LibraryRequest},
};
use serde_json::Value;
use std::sync::Arc;
use tauri::{Manager, State, WebviewWindow};

pub(super) fn authorize(window: &WebviewWindow) -> ContractResult<()> {
    authorize_main(window)?;
    regular_mode(window)
}

fn regular_mode(window: &WebviewWindow) -> ContractResult<()> {
    if window
        .try_state::<Measurement>()
        .is_none_or(|m| m.0.is_some())
    {
        return Err(ContractError::new(
            ErrorCode::PermissionUnknown,
            "regular desktop mode required",
        ));
    }
    Ok(())
}
fn parse<T: serde::de::DeserializeOwned>(request: Value) -> ContractResult<T> {
    let invalid = || ContractError::invalid_input("invalid material request");
    if !request.is_object() {
        return Err(invalid());
    }
    serde_json::from_value(request).map_err(|_| invalid())
}

#[derive(serde::Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
enum Destination {
    #[serde(rename = "set")]
    Set { revision: String, collection_id: String },
    #[serde(rename = "clear")]
    Clear { revision: String },
}

#[tauri::command]
pub(crate) async fn choose_collection_v1(
    window: WebviewWindow,
    runtime: State<'_, Arc<HostRuntime>>,
    request: Value,
) -> ContractResult<()> {
    authorize(&window)?;
    let (revision, id) = match parse::<Destination>(request)? {
        Destination::Set { revision, collection_id } => (revision, Some(collection_id)),
        Destination::Clear { revision } => (revision, None),
    };
    let rt = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || rt.choose_collection(&revision, id))
        .await
        .map_err(|_| join_failed())?
}

#[tauri::command]
pub(crate) fn current_collection_v1(
    window: WebviewWindow,
    runtime: State<'_, Arc<HostRuntime>>,
) -> ContractResult<Option<String>> {
    authorize(&window)?;
    runtime.current_collection()
}

#[derive(serde::Serialize)]
pub(crate) struct PanelAppend {
    session_id: String,
    request_id: String,
    name: Option<String>,
    material: Option<AppendedMaterial>,
}

impl PanelAppend {
    fn receipt(session_id: String, request_id: String, saved: Option<(String, AppendedMaterial)>) -> Self {
        let (name, material) = saved.unzip();
        Self { session_id, request_id, name, material }
    }
}

#[tauri::command]
pub(crate) async fn append_panel_collection_v1(
    window: WebviewWindow,
    panel: State<'_, Arc<crate::manual_panel::PanelHost>>,
    runtime: State<'_, Arc<HostRuntime>>,
    request: Value,
) -> ContractResult<PanelAppend> {
    super::authorize_panel(&window)?;
    regular_mode(&window)?;
    let (session_id, request) = crate::contracts::parse_panel_copy(&request)?;
    let panel = panel.inner().clone();
    let rt = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let saved = rt.append_to_current(&panel.sessions, &session_id, request.clip_id)?;
        Ok(PanelAppend::receipt(session_id, request.request_id, saved))
    })
    .await
    .map_err(|_| join_failed())?
}

#[tauri::command]
pub(crate) async fn dynamic_template_v1(
    window: WebviewWindow,
    runtime: State<'_, Arc<HostRuntime>>,
    request: Value,
) -> ContractResult<crate::host::dynamic::Response> {
    authorize(&window)?;
    let rt = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || rt.dynamic(parse(request)?))
        .await
        .map_err(|_| join_failed())?
}

#[tauri::command]
pub(crate) async fn clean_text_v1(
    window: WebviewWindow,
    runtime: State<'_, Arc<HostRuntime>>,
    request: Value,
) -> ContractResult<String> {
    authorize(&window)?;
    let rt = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || rt.clean(parse(request)?))
        .await
        .map_err(|_| join_failed())?
}

#[tauri::command]
pub(crate) async fn library_v1(
    window: WebviewWindow,
    runtime: State<'_, Arc<HostRuntime>>,
    request: Value,
) -> ContractResult<Library> {
    authorize(&window)?;
    let rt = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || rt.materials(parse::<LibraryRequest>(request)?))
        .await
        .map_err(|_| join_failed())?
}

#[tauri::command]
pub(crate) async fn deliver_v1(
    window: WebviewWindow,
    runtime: State<'_, Arc<HostRuntime>>,
    request: Value,
) -> ContractResult<Output> {
    authorize(&window)?;
    let deliver = runtime.inner().prepare_delivery();
    tauri::async_runtime::spawn_blocking(move || deliver(parse::<Delivery>(request)?))
        .await
        .map_err(|_| join_failed())?
}

#[tauri::command]
pub(crate) async fn material_thumbnail_v1(
    window: WebviewWindow,
    runtime: State<'_, Arc<HostRuntime>>,
    request: Value,
) -> ContractResult<crate::png_clip::Thumbnail> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Selection {
        revision: String,
        item_id: String,
    }
    authorize(&window)?;
    let selection: Selection = parse(request)?;
    let rt = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        rt.material_thumbnail(&selection.revision, &selection.item_id)
    })
        .await
        .map_err(|_| join_failed())?
}

#[tauri::command]
pub(crate) async fn export_png_v1(
    window: WebviewWindow,
    runtime: State<'_, Arc<HostRuntime>>,
    request: Value,
) -> ContractResult<String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Selection {
        clip_id: String,
    }
    authorize(&window)?;
    let id = positive_id_as_i64(&parse_positive_id_str(
        &parse::<Selection>(request)?.clip_id,
    )?);
    let rt = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || rt.export_png(id))
        .await
        .map_err(|_| join_failed())?
}

#[tauri::command]
pub(crate) async fn revoke_share_v1(
    window: WebviewWindow,
    runtime: State<'_, Arc<HostRuntime>>,
) -> ContractResult<()> {
    authorize(&window)?;
    let rt = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || rt.revoke_share())
        .await
        .map_err(|_| join_failed())
}

#[tauri::command]
pub(crate) async fn share_status_v1(
    window: WebviewWindow,
    runtime: State<'_, Arc<HostRuntime>>,
) -> ContractResult<Option<String>> {
    authorize(&window)?;
    Ok(runtime.share_status())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn followup_quick_receipt_always_serializes_material_and_name_together() {
        for (saved, name, material) in [
            (None, None, None),
            (Some(("项目".into(), AppendedMaterial::Text)), Some("项目"), Some("text")),
            (Some(("项目".into(), AppendedMaterial::Png)), Some("项目"), Some("png")),
        ] {
            let receipt = PanelAppend::receipt("s".into(), "r".into(), saved);
            assert_eq!(json!(receipt), json!({
                "session_id": "s", "request_id": "r", "name": name, "material": material
            }));
        }
    }

    #[test]
    fn no_arbitrary_write_or_path_from_webview() {
        let request = json!({"op":"export","collection_id":"c","revision":"1","template_id":null,"params":{}});
        assert!(parse::<Delivery>(request.clone()).is_ok());
        for extra in ["path", "text", "token", "html"] {
            let mut extra_request = request.clone();
            extra_request[extra] = json!("forbidden");
            assert!(parse::<Delivery>(extra_request).is_err());
        }
        assert!(parse::<Delivery>(json!(["share", "1", "c", null, {}])).is_err());
        assert!(parse::<LibraryRequest>(json!({"op":"load","path":"x"})).is_err());
    }
}
