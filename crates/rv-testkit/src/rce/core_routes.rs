//! Core API HTTP handlers for the RCE stand-in.

use std::sync::{Arc, Mutex};

use axum::Json;
use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::state::{
    DEFAULT_CREATED_AT, DEFAULT_ORG_EMAIL, DEFAULT_STARTED_AT, DEFAULT_USER_EMAIL, DEFAULT_USER_ID,
    DEFAULT_USERNAME, MAX_PROJECT_RUNTIME, RunRecord, StandInState, StateEvent, add_extra,
};

type SharedState = Arc<Mutex<StandInState>>;

#[derive(Debug, Deserialize)]
pub(crate) struct UsageParams {
    start: Option<String>,
    end: Option<String>,
    interval: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ListDevicesParams {
    items: Option<usize>,
    page: Option<usize>,
    order: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ListFirmwareParams {
    items: Option<usize>,
    page: Option<usize>,
    device_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ListSnapshotsParams {
    items: Option<usize>,
    page: Option<usize>,
}

pub(crate) async fn user_me(State(state): State<SharedState>) -> Response {
    let guard = state.lock().expect("stand-in lock");
    (StatusCode::OK, Json(add_extra(guard.user_json()))).into_response()
}

pub(crate) async fn trial_status() -> Response {
    (
        StatusCode::OK,
        Json(add_extra(StandInState::trial_status_json())),
    )
        .into_response()
}

pub(crate) async fn usage_user(Query(params): Query<UsageParams>) -> Response {
    let (start, end, interval) = match require_usage_params(params) {
        Ok(values) => values,
        Err(resp) => return resp,
    };
    let body = json!({
        "start": start,
        "end": end,
        "interval": interval,
        "user_email": DEFAULT_USER_EMAIL,
        "buckets": [
            {
                "start": start,
                "stop": end,
                "value": 300,
            },
            {
                "start": start,
                "stop": end,
                "value": 120,
            },
        ],
    });
    (StatusCode::OK, Json(add_extra(body))).into_response()
}

pub(crate) async fn usage_owner(Query(params): Query<UsageParams>) -> Response {
    let (start, end, interval) = match require_usage_params(params) {
        Ok(values) => values,
        Err(resp) => return resp,
    };
    let body = json!({
        "start": start,
        "end": end,
        "interval": interval,
        "org_email": DEFAULT_ORG_EMAIL,
        "buckets": [
            {
                "start": start,
                "stop": end,
                "value": 420,
            },
            {
                "start": start,
                "stop": end,
                "value": 180,
            },
        ],
        "user_buckets": [
            {
                "start": start,
                "stop": end,
                "user_email": DEFAULT_USER_EMAIL,
                "value": 420,
            },
        ],
    });
    (StatusCode::OK, Json(add_extra(body))).into_response()
}

pub(crate) async fn list_devices(
    State(state): State<SharedState>,
    Query(params): Query<ListDevicesParams>,
) -> Response {
    let guard = state.lock().expect("stand-in lock");
    let host_port = &guard.host_port;
    let media = guard.media.as_ref().map(|slot| &slot.info);
    let mut items: Vec<Value> = guard
        .devices
        .iter()
        .map(|d| d.to_json(host_port, media))
        .collect();

    let order = params.order.as_deref().unwrap_or("desc");
    if order.eq_ignore_ascii_case("desc") {
        items.sort_by(|a, b| {
            let a_id = a.get("id").and_then(Value::as_i64).unwrap_or(0);
            let b_id = b.get("id").and_then(Value::as_i64).unwrap_or(0);
            b_id.cmp(&a_id)
        });
    } else if order.eq_ignore_ascii_case("asc") {
        items.sort_by(|a, b| {
            let a_id = a.get("id").and_then(Value::as_i64).unwrap_or(0);
            let b_id = b.get("id").and_then(Value::as_i64).unwrap_or(0);
            a_id.cmp(&b_id)
        });
    } else {
        return validation_error("query", "order", "Value must be `asc` or `desc`");
    }

    let page_items = paginate(items, params.items.unwrap_or(100), params.page.unwrap_or(0));
    (StatusCode::OK, Json(add_extra(Value::Array(page_items)))).into_response()
}

pub(crate) async fn create_device(State(state): State<SharedState>, body: Bytes) -> Response {
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&body) else {
        return validation_error("body", "root", "Body must be a JSON object");
    };

    let Some(name) = map
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return validation_error("body", "name", "Field required");
    };
    let Some(device_type) = map
        .get("device_type")
        .and_then(Value::as_str)
        .filter(|s| *s == "tv" || *s == "stb")
    else {
        return validation_error("body", "device_type", "Value must be `tv` or `stb`");
    };

    let note = match map.get("note") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return validation_error("body", "note", "Value must be a string or null"),
    };
    let properties = match map.get("properties") {
        None | Some(Value::Null) => None,
        Some(Value::Object(obj)) => Some(obj.clone()),
        Some(_) => {
            return validation_error("body", "properties", "Value must be an object or null");
        }
    };

    let mut guard = state.lock().expect("stand-in lock");
    let id = guard.add_device(name, device_type, note, properties);
    let host_port = &guard.host_port;
    let media = guard.media.as_ref().map(|slot| &slot.info);
    let device = guard
        .devices
        .iter()
        .find(|d| d.id == id)
        .expect("inserted device exists")
        .to_json(host_port, media);
    (StatusCode::CREATED, Json(add_extra(device))).into_response()
}

pub(crate) async fn get_device(State(state): State<SharedState>, Path(id): Path<i64>) -> Response {
    let guard = state.lock().expect("stand-in lock");
    let host_port = &guard.host_port;
    let media = guard.media.as_ref().map(|slot| &slot.info);
    match guard.devices.iter().find(|d| d.id == id) {
        Some(device) => (
            StatusCode::OK,
            Json(add_extra(device.to_json(host_port, media))),
        )
            .into_response(),
        None => not_found_device(),
    }
}

pub(crate) async fn patch_device(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
    body: Bytes,
) -> Response {
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&body) else {
        return validation_error("body", "root", "Body must be a JSON object");
    };

    let mut guard = state.lock().expect("stand-in lock");
    let host_port = guard.host_port.clone();
    let media = guard.media_info();
    let Some(device) = guard.devices.iter_mut().find(|d| d.id == id) else {
        return not_found_device();
    };

    if let Some(value) = map.get("name") {
        match value.as_str() {
            Some(name) if !name.is_empty() => device.name = name.to_owned(),
            _ => return validation_error("body", "name", "Value must be a non-empty string"),
        }
    }
    if let Some(value) = map.get("note") {
        match value {
            Value::Null => device.note = None,
            Value::String(s) => device.note = Some(s.clone()),
            _ => return validation_error("body", "note", "Value must be a string or null"),
        }
    }
    if let Some(value) = map.get("properties") {
        match value {
            Value::Null => device.properties = None,
            Value::Object(obj) => device.properties = Some(obj.clone()),
            _ => return validation_error("body", "properties", "Value must be an object or null"),
        }
    }

    device.broadcast_state(&host_port, media.as_ref());
    (
        StatusCode::OK,
        Json(add_extra(device.to_json(&host_port, media.as_ref()))),
    )
        .into_response()
}

pub(crate) async fn start_device(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
    body: Bytes,
) -> Response {
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&body) else {
        return validation_error("body", "root", "Body must be a JSON object");
    };
    let Some(snapshot_id) = map.get("snapshot_id").and_then(Value::as_i64) else {
        return validation_error("body", "snapshot_id", "Field required");
    };
    let Some(firmware_id) = map
        .get("firmware_version_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return validation_error("body", "firmware_version_id", "Field required");
    };
    let Some(max_runtime) = map.get("max_runtime").and_then(Value::as_i64) else {
        return validation_error("body", "max_runtime", "Field required");
    };
    if max_runtime <= 0 {
        return validation_error("body", "max_runtime", "Value must be positive");
    }

    let mut guard = state.lock().expect("stand-in lock");
    let Some(dev_idx) = guard.devices.iter().position(|d| d.id == id) else {
        return not_found_device();
    };
    if guard.devices[dev_idx].status != "shutdown" || guard.devices[dev_idx].stop_in_progress {
        return coded_error(StatusCode::CONFLICT, "device_busy", "Device is busy");
    }
    let Some(fw) = guard.firmware.iter().find(|f| f.id == firmware_id).cloned() else {
        return coded_error(
            StatusCode::BAD_REQUEST,
            "invalid_firmware",
            "Unknown firmware version",
        );
    };
    if max_runtime > MAX_PROJECT_RUNTIME {
        return coded_error(
            StatusCode::BAD_REQUEST,
            "max_runtime_exceeded",
            "max_runtime exceeds project limit",
        );
    }
    let Some(snapshot) = guard.devices[dev_idx]
        .snapshots
        .iter()
        .find(|s| s.id == snapshot_id)
        .cloned()
    else {
        return not_found_snapshot();
    };
    if !snapshot.ready {
        return coded_error(
            StatusCode::CONFLICT,
            "snapshot_not_ready",
            "Snapshot is not ready",
        );
    }

    let (run_id, instance_uuid) = guard.alloc_run_id();
    let host_port = guard.host_port.clone();
    let media = guard.media_info();
    let device = &mut guard.devices[dev_idx];
    let run = RunRecord {
        instance_id: run_id,
        instance_uuid,
        creator_id: DEFAULT_USER_ID.to_owned(),
        creator_username: DEFAULT_USERNAME.to_owned(),
        created_at: DEFAULT_CREATED_AT.to_owned(),
        started_at: Some(DEFAULT_STARTED_AT.to_owned()),
        running_at: None,
        ended_at: None,
        max_runtime,
        runtime: 0,
        snapshot_id: snapshot.id,
        snapshot_name: snapshot.name.clone(),
        firmware_version_id: fw.id.to_owned(),
        firmware_version_display_name: Some(fw.display_name.to_owned()),
        status: "pending".to_owned(),
    };
    device.status = "pending".to_owned();
    device.stop_in_progress = false;
    device.instance_ready = false;
    device.key_log.clear();
    device.active_app = None;
    device.ecp_launches.clear();
    device.port_txs.clear();
    device.firmware_version_id = fw.id.to_owned();
    device.firmware_version_display_name = fw.display_name.to_owned();
    device.current_run = Some(run);
    device.broadcast_state(&host_port, media.as_ref());

    (
        StatusCode::ACCEPTED,
        Json(add_extra(device.to_json(&host_port, media.as_ref()))),
    )
        .into_response()
}

pub(crate) async fn stop_device(State(state): State<SharedState>, Path(id): Path<i64>) -> Response {
    let mut guard = state.lock().expect("stand-in lock");
    let host_port = guard.host_port.clone();
    let media = guard.media_info();
    let Some(device) = guard.devices.iter_mut().find(|d| d.id == id) else {
        return not_found_device();
    };
    if device.stop_in_progress {
        return coded_error(
            StatusCode::CONFLICT,
            "stop_in_progress",
            "Stop is already in progress",
        );
    }
    if device.status == "running" || device.status == "pending" {
        device.status = "running".to_owned();
        device.stop_in_progress = true;
        device.broadcast_state(&host_port, media.as_ref());
    }
    (
        StatusCode::ACCEPTED,
        Json(add_extra(device.to_json(&host_port, media.as_ref()))),
    )
        .into_response()
}

pub(crate) async fn list_runs(State(state): State<SharedState>, Path(id): Path<i64>) -> Response {
    let guard = state.lock().expect("stand-in lock");
    let Some(device) = guard.devices.iter().find(|d| d.id == id) else {
        return not_found_device();
    };
    let mut items =
        Vec::with_capacity(device.runs.len() + usize::from(device.current_run.is_some()));
    if !device.start_run_hidden
        && let Some(current) = &device.current_run
    {
        items.push(current.to_history_json());
    }
    items.extend(device.runs.iter().map(|r| r.to_history_json()));
    (StatusCode::OK, Json(add_extra(Value::Array(items)))).into_response()
}

pub(crate) async fn list_snapshots(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
    Query(params): Query<ListSnapshotsParams>,
) -> Response {
    let guard = state.lock().expect("stand-in lock");
    let Some(device) = guard.devices.iter().find(|d| d.id == id) else {
        return not_found_device();
    };
    let mut snaps = device.snapshots.clone();
    snaps.sort_by_key(|s| (s.sort_rank(), s.id));
    let items: Vec<Value> = snaps.into_iter().map(|s| s.to_json()).collect();
    let page_items = paginate(items, params.items.unwrap_or(100), params.page.unwrap_or(0));
    (StatusCode::OK, Json(add_extra(Value::Array(page_items)))).into_response()
}

pub(crate) async fn create_snapshot(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
    body: Bytes,
) -> Response {
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&body) else {
        return validation_error("body", "root", "Body must be a JSON object");
    };
    let Some(name) = map
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return validation_error("body", "name", "Field required");
    };
    let note = match map.get("note") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return validation_error("body", "note", "Value must be a string or null"),
    };
    let parent_id = match map.get("parent_id") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) if n.as_i64().is_some() => n.as_i64(),
        Some(_) => {
            return validation_error("body", "parent_id", "Value must be an integer or null");
        }
    };
    let properties = match map.get("properties") {
        None | Some(Value::Null) => None,
        Some(Value::Object(obj)) => Some(obj.clone()),
        Some(_) => {
            return validation_error("body", "properties", "Value must be an object or null");
        }
    };

    let mut guard = state.lock().expect("stand-in lock");
    let Some(device) = guard.devices.iter().find(|d| d.id == id) else {
        return not_found_device();
    };
    if device.status == "pending" {
        return coded_error(
            StatusCode::BAD_REQUEST,
            "device_pending",
            "Device is pending",
        );
    }
    let snapshot = guard
        .add_snapshot(id, name.to_owned(), note, parent_id, properties)
        .expect("device exists");
    (StatusCode::CREATED, Json(add_extra(snapshot.to_json()))).into_response()
}

pub(crate) async fn get_snapshot(
    State(state): State<SharedState>,
    Path((id, sid)): Path<(i64, i64)>,
) -> Response {
    let guard = state.lock().expect("stand-in lock");
    let Some(device) = guard.devices.iter().find(|d| d.id == id) else {
        return not_found_device();
    };
    match device.snapshots.iter().find(|s| s.id == sid) {
        Some(snap) => (StatusCode::OK, Json(add_extra(snap.to_json()))).into_response(),
        None => not_found_snapshot(),
    }
}

pub(crate) async fn patch_snapshot(
    State(state): State<SharedState>,
    Path((id, sid)): Path<(i64, i64)>,
    body: Bytes,
) -> Response {
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&body) else {
        return validation_error("body", "root", "Body must be a JSON object");
    };

    let mut guard = state.lock().expect("stand-in lock");
    let Some(device) = guard.devices.iter_mut().find(|d| d.id == id) else {
        return not_found_device();
    };
    let Some(snap) = device.snapshots.iter_mut().find(|s| s.id == sid) else {
        return not_found_snapshot();
    };
    if snap.live {
        return coded_error(
            StatusCode::BAD_REQUEST,
            "live_snapshot",
            "The live snapshot cannot change",
        );
    }

    if let Some(value) = map.get("name") {
        match value.as_str() {
            Some(name) if !name.is_empty() => snap.name = Some(name.to_owned()),
            _ => return validation_error("body", "name", "Value must be a non-empty string"),
        }
    }
    if let Some(value) = map.get("note") {
        match value {
            Value::Null => snap.note = None,
            Value::String(s) => snap.note = Some(s.clone()),
            _ => return validation_error("body", "note", "Value must be a string or null"),
        }
    }
    if let Some(value) = map.get("properties") {
        match value {
            Value::Null => snap.properties = None,
            Value::Object(obj) => snap.properties = Some(obj.clone()),
            _ => return validation_error("body", "properties", "Value must be an object or null"),
        }
    }

    (StatusCode::OK, Json(add_extra(snap.to_json()))).into_response()
}

pub(crate) async fn delete_snapshot(
    State(state): State<SharedState>,
    Path((id, sid)): Path<(i64, i64)>,
) -> Response {
    let mut guard = state.lock().expect("stand-in lock");
    let Some(device) = guard.devices.iter_mut().find(|d| d.id == id) else {
        return not_found_device();
    };
    let Some(pos) = device.snapshots.iter().position(|s| s.id == sid) else {
        return not_found_snapshot();
    };
    if device.snapshots[pos].live || device.snapshots[pos].base {
        return coded_error(
            StatusCode::BAD_REQUEST,
            "protected_snapshot",
            "The base or live snapshot cannot be deleted",
        );
    }
    device.snapshots.remove(pos);
    StatusCode::NO_CONTENT.into_response()
}

pub(crate) async fn device_state_ws(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
    ws: WebSocketUpgrade,
) -> Response {
    let initial = {
        let guard = state.lock().expect("stand-in lock");
        let media = guard.media.as_ref().map(|slot| &slot.info);
        guard.devices.iter().find(|d| d.id == id).map(|device| {
            let msg = device.state_message_json(&guard.host_port, media, device.state_version);
            let rx = device.state_tx.subscribe();
            (msg, rx)
        })
    };

    ws.on_upgrade(move |socket| serve_device_state(socket, initial))
}

async fn serve_device_state(
    mut socket: WebSocket,
    initial: Option<(String, broadcast::Receiver<StateEvent>)>,
) {
    let Some((first_msg, mut rx)) = initial else {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: 1008,
                reason: "device not found".into(),
            })))
            .await;
        return;
    };

    if socket.send(Message::Text(first_msg.into())).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            event = rx.recv() => {
                match event {
                    Ok(StateEvent::Message(text)) => {
                        if socket.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Ok(StateEvent::Close) => {
                        let _ = socket
                            .send(Message::Close(Some(CloseFrame {
                                code: 1000,
                                reason: "closed".into(),
                            })))
                            .await;
                        break;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Ping(data))) => {
                        if socket.send(Message::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

pub(crate) async fn list_firmware(
    State(state): State<SharedState>,
    Query(params): Query<ListFirmwareParams>,
) -> Response {
    let guard = state.lock().expect("stand-in lock");
    let filter = params.device_type.as_deref().filter(|s| !s.is_empty());
    let items: Vec<Value> = guard
        .firmware
        .iter()
        .filter(|fw| filter.is_none_or(|dt| fw.device_type == dt))
        .map(|fw| fw.to_json())
        .collect();
    let page_items = paginate(items, params.items.unwrap_or(100), params.page.unwrap_or(0));
    (StatusCode::OK, Json(add_extra(Value::Array(page_items)))).into_response()
}

fn require_usage_params(params: UsageParams) -> Result<(String, String, String), Response> {
    let start = params
        .start
        .filter(|s| !s.is_empty())
        .ok_or_else(|| validation_error("query", "start", "Field required"))?;
    let end = params
        .end
        .filter(|s| !s.is_empty())
        .ok_or_else(|| validation_error("query", "end", "Field required"))?;
    let interval = params
        .interval
        .filter(|s| !s.is_empty())
        .ok_or_else(|| validation_error("query", "interval", "Field required"))?;
    Ok((start, end, interval))
}

fn paginate(items: Vec<Value>, limit: usize, page: usize) -> Vec<Value> {
    if limit == 0 {
        return if page == 0 { items } else { Vec::new() };
    }
    let start = page.saturating_mul(limit);
    items.into_iter().skip(start).take(limit).collect()
}

fn not_found_device() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "detail": "Device not found" })),
    )
        .into_response()
}

fn not_found_snapshot() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "detail": "Snapshot not found" })),
    )
        .into_response()
}

fn coded_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({ "detail": { "code": code, "message": message } })),
    )
        .into_response()
}

fn validation_error(location: &str, field: &str, msg: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({
            "detail": [
                {
                    "loc": [location, field],
                    "msg": msg,
                    "type": "value_error",
                }
            ]
        })),
    )
        .into_response()
}
