//! The history manager is restricted to the regular application window.
use super::{join_failed, materials::authorize};
use crate::{
    contracts::{
        parse_list_clips_request, ContractError, ContractResult, ListClipsRequest, ListClipsResult,
    },
    host::{daily, HostRuntime},
    store::search::Filters,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use tauri::{State, WebviewWindow};

fn invalid() -> ContractError {
    ContractError::invalid_input("invalid history tools request")
}

fn parse_tools(request: Value) -> ContractResult<daily::Request> {
    if !request.is_object() || request.get("policy").is_some_and(|v| !v.is_object()) {
        return Err(invalid());
    }
    serde_json::from_value(request).map_err(|_| invalid())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    page: Value,
    filters: Filters,
    cursor_filters: Option<Filters>,
}
#[derive(Serialize)]
pub(crate) struct SearchResult {
    page: ListClipsResult,
    filters: Filters,
}

fn parse_search(request: Value) -> ContractResult<(ListClipsRequest, Filters)> {
    if !request.get("filters").is_some_and(Value::is_object)
        || request
            .get("cursor_filters")
            .is_some_and(|v| !v.is_null() && !v.is_object())
    {
        return Err(invalid());
    }
    let Search {
        page,
        filters,
        cursor_filters,
    } = serde_json::from_value(request).map_err(|_| invalid())?;
    let page = parse_list_clips_request(&page)?;
    if page.cursor.as_ref().map(|_| &filters) != cursor_filters.as_ref() {
        return Err(invalid());
    }
    filters.validate()?;
    Ok((page, filters))
}

#[tauri::command]
pub(crate) async fn history_tools_v1(
    window: WebviewWindow,
    runtime: State<'_, Arc<HostRuntime>>,
    request: Value,
) -> ContractResult<daily::Response> {
    authorize(&window)?;
    let rt = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || rt.daily(parse_tools(request)?))
        .await
        .map_err(|_| join_failed())?
}

#[tauri::command]
pub(crate) async fn search_history_v1(
    window: WebviewWindow,
    runtime: State<'_, Arc<HostRuntime>>,
    request: Value,
) -> ContractResult<SearchResult> {
    authorize(&window)?;
    let rt = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (request, filters) = parse_search(request)?;
        let page = rt.search(request, filters.clone())?;
        Ok(SearchResult { page, filters })
    })
    .await
    .map_err(|_| join_failed())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_cursor_without_its_original_filters_does_not_page_a_different_query() {
        let filters = json!(Filters::default());
        let mut req = json!({"page":{"request_id":"1","query":"x"},"filters":filters});
        assert!(parse_search(req.clone()).is_ok());
        req["page"]["cursor"] = json!({"normalized_query":"x","last_id":"3","last_captured_at_ms":5,
            "upper_id":"7","favorites_only":false});
        assert!(parse_search(req.clone()).is_err());
        req["cursor_filters"] = filters;
        assert!(parse_search(req.clone()).is_ok());
        req["filters"]["source"] = json!("notes");
        assert!(parse_search(req.clone()).is_err());
        req["filters"]["source"] = json!("");
        req["filters"]["sql"] = json!("SELECT 1");
        assert!(parse_search(req).is_err());
    }

    #[test]
    fn management_requires_typed_fields_and_no_ambient_authority() {
        for input in [
            json!({"op":"load","raw":true}),
            json!({"op":"apply","policy":{}}),
            json!({"op":"preview","policy":[true,1,1,1]}),
            json!({"op":"remove_tag","name":"a","expected_count":1}),
            json!({"op":"double_copy","enabled":1}),
            json!({"op":"replace_tags","tags":[],"clip_id":"1"}),
            json!({"op":"tags","path":"elsewhere"}),
            json!(["load"]),
        ] {
            assert!(parse_tools(input.clone()).is_err(), "{input}");
        }
    }
}
