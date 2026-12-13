//! Only the ordinary main WebView can inspect or change device state. The
//! renderer never supplies a device key, pair identifier, path or message body.
use super::{join_failed, materials::authorize};
use crate::{
    contracts::{ContractError, ContractResult},
    host::{devices::Snapshot, HostRuntime},
    lan::Action,
};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use tauri::{State, WebviewWindow};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    revision: String,
    collection_id: String,
}

fn invalid() -> ContractError { ContractError::invalid_input("invalid device request") }

fn request<T: serde::de::DeserializeOwned>(ticket: &str, data: Value) -> ContractResult<T> {
    if ticket.len() != 32 || !ticket.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        || !data.is_object() {
        return Err(invalid());
    }
    serde_json::from_value(data).map_err(|_| invalid())
}

fn selection(ticket: &str, data: Value) -> ContractResult<Selection> {
    let s: Selection = request(ticket, data)?;
    if !s.revision.parse::<u64>().is_ok_and(|v| v.to_string() == s.revision)
        || !uuid::Uuid::parse_str(&s.collection_id).is_ok_and(|id| !id.is_nil() && id.to_string() == s.collection_id) {
        return Err(invalid());
    }
    Ok(s)
}

#[tauri::command]
pub(crate) async fn lan_status_v1(
    window: WebviewWindow, runtime: State<'_, Arc<HostRuntime>>,
) -> ContractResult<Snapshot> {
    authorize(&window)?;
    let host = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || host.device_status()).await.map_err(|_| join_failed())?
}

#[tauri::command]
pub(crate) async fn lan_control_v1(
    window: WebviewWindow, runtime: State<'_, Arc<HostRuntime>>, ticket: String, request: Value,
) -> ContractResult<Snapshot> {
    authorize(&window)?;
    let action: Action = self::request(&ticket, request)?;
    let host = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || host.control_device(&ticket, action))
        .await.map_err(|_| join_failed())?
}

#[tauri::command]
pub(crate) async fn lan_send_collection_v1(
    window: WebviewWindow, runtime: State<'_, Arc<HostRuntime>>, ticket: String, request: Value,
) -> ContractResult<()> {
    authorize(&window)?;
    let selection = selection(&ticket, request)?;
    let host = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        host.send_to_device(&ticket, selection.revision, selection.collection_id)
    }).await.map_err(|_| join_failed())?
}

#[test]
fn device_requests_accept_only_an_action_or_a_revision_bound_selection() {
    use serde_json::json;
    let ticket = "a".repeat(32);
    let id = uuid::Uuid::new_v4().to_string();
    assert!(selection(&ticket, json!({"revision":"0","collection_id":id})).is_ok());
    for value in [json!(["1", id]), json!({"revision":"01","collection_id":id}),
        json!({"revision":"1","collection_id":id,"items":[]}),
        json!({"revision":1,"collection_id":id}), json!({"revision":"1","collection_id":"name"})] {
        assert!(selection(&ticket, value).is_err());
    }
    assert!(request::<Action>(&ticket, json!({"type":"pause"})).is_ok());
    assert!(request::<Action>(&ticket, json!({"type":"resume","pair":"other"})).is_err());
    assert!(request::<Action>("", json!({"type":"revoke"})).is_err());
}
