//! Instance API HTTP handlers for the RCE stand-in.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::body::Body;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequest, Multipart, Path, Query, Request, State};
use axum::http::header::{self, HeaderName};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use md5::{Digest as _, Md5};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::broadcast;

use super::state::{StandInState, add_extra};

type SharedState = Arc<Mutex<StandInState>>;

const ENVOY_HEADER: HeaderName = HeaderName::from_static("x-envoy-upstream-service-time");
const SIDELOAD_NONCE: &str = "made-up-sideload-nonce-0001";

struct StandInApp {
    id: &'static str,
    kind: &'static str,
    version: &'static str,
    name: &'static str,
}

const STANDIN_APPS: &[StandInApp] = &[
    StandInApp {
        id: "dev",
        kind: "appl",
        version: "1.0.0",
        name: "Test App",
    },
    StandInApp {
        id: "11",
        kind: "appl",
        version: "2.0.1",
        name: "Channel Eleven",
    },
    StandInApp {
        id: "tvinput.hdmi1",
        kind: "tvin",
        version: "1.0.0",
        name: "HDMI 1",
    },
];

fn with_envoy(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(ENVOY_HEADER, HeaderValue::from_static("1"));
    response
}

fn gateway_not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "detail": "Not Found" })),
    )
        .into_response()
}

pub(crate) async fn readyz(State(state): State<SharedState>, Path(uuid): Path<String>) -> Response {
    let guard = state.lock().expect("stand-in lock");
    let Some(device) = guard.find_running_by_uuid(&uuid) else {
        return gateway_not_found();
    };
    if device.instance_ready {
        with_envoy((StatusCode::OK, "OK").into_response())
    } else {
        with_envoy((StatusCode::SERVICE_UNAVAILABLE, "Not ready").into_response())
    }
}

pub(crate) async fn input_ready(
    State(state): State<SharedState>,
    Path(uuid): Path<String>,
) -> Response {
    let guard = state.lock().expect("stand-in lock");
    let Some(device) = guard.find_running_by_uuid(&uuid) else {
        return gateway_not_found();
    };
    with_envoy(
        (
            StatusCode::OK,
            Json(add_extra(json!({ "ready": device.instance_ready }))),
        )
            .into_response(),
    )
}

pub(crate) async fn key_press(
    State(state): State<SharedState>,
    Path((uuid, _key)): Path<(String, String)>,
    uri: Uri,
) -> Response {
    record_key(state, &uuid, "keypress", &uri)
}

pub(crate) async fn key_down(
    State(state): State<SharedState>,
    Path((uuid, _key)): Path<(String, String)>,
    uri: Uri,
) -> Response {
    record_key(state, &uuid, "keydown", &uri)
}

pub(crate) async fn key_up(
    State(state): State<SharedState>,
    Path((uuid, _key)): Path<(String, String)>,
    uri: Uri,
) -> Response {
    record_key(state, &uuid, "keyup", &uri)
}

fn record_key(state: SharedState, uuid: &str, kind: &str, uri: &Uri) -> Response {
    let mut guard = state.lock().expect("stand-in lock");
    let Some(device) = guard.find_running_by_uuid_mut(uuid) else {
        return gateway_not_found();
    };
    if !device.instance_ready {
        return with_envoy((StatusCode::SERVICE_UNAVAILABLE, "Input not ready").into_response());
    }
    let raw_segment = uri.path().rsplit('/').next().unwrap_or("");
    device
        .key_log
        .push((kind.to_owned(), raw_segment.to_owned()));
    with_envoy(
        (
            StatusCode::OK,
            Json(add_extra(json!({
                "response": "key-press",
                "response_id": "1",
                "status_code": 200,
                "status_message": "OK",
            }))),
        )
            .into_response(),
    )
}

pub(crate) async fn ecp(
    State(state): State<SharedState>,
    Path((uuid, path)): Path<(String, String)>,
    method: Method,
    uri: Uri,
) -> Response {
    let mut guard = state.lock().expect("stand-in lock");
    let Some(device) = guard.find_running_by_uuid_mut(&uuid) else {
        return gateway_not_found();
    };
    if device.ecp_refused || (device.ecp_limited && method == Method::GET && path == "query/apps") {
        return with_envoy(
            (
                StatusCode::FORBIDDEN,
                Json(json!({ "detail": "ECP access is not permitted" })),
            )
                .into_response(),
        );
    }

    let response = match (method, path.as_str()) {
        (Method::GET, "query/device-info") => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/xml")],
            "<device-info><model-name>Test Device</model-name></device-info>",
        )
            .into_response(),
        (Method::GET, "query/apps") => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/xml")],
            apps_xml(),
        )
            .into_response(),
        (Method::GET, "query/active-app") => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/xml")],
            active_app_xml(device.active_app.as_deref()),
        )
            .into_response(),
        (Method::POST, p)
            if p.strip_prefix("keypress/")
                .is_some_and(|key| !key.is_empty()) =>
        {
            let key = p.strip_prefix("keypress/").unwrap_or("");
            device
                .key_log
                .push((String::from("keypress"), key.to_owned()));
            StatusCode::OK.into_response()
        }
        (Method::POST, p) if p.strip_prefix("launch/").is_some_and(|app| !app.is_empty()) => {
            let app = p.strip_prefix("launch/").unwrap_or("");
            if STANDIN_APPS.iter().any(|entry| entry.id == app) {
                device.active_app = Some(app.to_owned());
                let record = match uri.query() {
                    Some(query) => format!("launch/{app}?{query}"),
                    None => format!("launch/{app}"),
                };
                device.ecp_launches.push(record);
                StatusCode::OK.into_response()
            } else {
                (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "detail": "Not Found" })),
                )
                    .into_response()
            }
        }
        _ => (
            StatusCode::NOT_FOUND,
            Json(json!({ "detail": "Not Found" })),
        )
            .into_response(),
    };
    with_envoy(response)
}

fn app_element_xml(app: &StandInApp) -> String {
    format!(
        "<app id=\"{}\" type=\"{}\" version=\"{}\">{}</app>",
        app.id, app.kind, app.version, app.name
    )
}

fn apps_xml() -> String {
    let mut xml = String::from("<apps>");
    for app in STANDIN_APPS {
        xml.push_str(&app_element_xml(app));
    }
    xml.push_str("</apps>");
    xml
}

fn active_app_xml(active_id: Option<&str>) -> String {
    if let Some(id) = active_id
        && let Some(app) = STANDIN_APPS.iter().find(|entry| entry.id == id)
    {
        return format!("<active-app>{}</active-app>", app_element_xml(app));
    }
    String::from("<active-app><app>Roku</app></active-app>")
}

pub(crate) async fn developer_settings_combo(
    State(state): State<SharedState>,
    Path(uuid): Path<String>,
) -> Response {
    let guard = state.lock().expect("stand-in lock");
    let Some(device) = guard.find_running_by_uuid(&uuid) else {
        return gateway_not_found();
    };
    if !device.instance_ready {
        return with_envoy((StatusCode::SERVICE_UNAVAILABLE, "Input not ready").into_response());
    }
    with_envoy((StatusCode::OK, Json(add_extra(json!({})))).into_response())
}

pub(crate) async fn sideload_guide(
    State(state): State<SharedState>,
    Path(uuid): Path<String>,
    req: Request,
) -> Response {
    let (running, enabled) = {
        let guard = state.lock().expect("stand-in lock");
        (
            guard.find_running_by_uuid(&uuid).is_some(),
            guard.guide_sideload_route,
        )
    };
    if !running {
        return gateway_not_found();
    }
    if !enabled {
        return with_envoy(gateway_not_found());
    }
    handle_sideload(state, &uuid, req).await
}

pub(crate) async fn sideload_alt(
    State(state): State<SharedState>,
    Path(uuid): Path<String>,
    req: Request,
) -> Response {
    handle_sideload(state, &uuid, req).await
}

async fn handle_sideload(state: SharedState, uuid: &str, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let raw_uri = parts
        .uri
        .path_and_query()
        .map_or_else(|| parts.uri.path(), |pq| pq.as_str())
        .to_owned();

    let password = {
        let guard = state.lock().expect("stand-in lock");
        let Some(device) = guard.find_running_by_uuid(uuid) else {
            return gateway_not_found();
        };
        device.dev_password.clone()
    };

    if !verify_digest(&parts.headers, &password, &raw_uri) {
        let challenge = format!(r#"Digest qop="auth", realm="rokudev", nonce="{SIDELOAD_NONCE}""#);
        return with_envoy(
            (
                StatusCode::UNAUTHORIZED,
                [(header::WWW_AUTHENTICATE, challenge)],
                "Unauthorized",
            )
                .into_response(),
        );
    }

    let rebuilt = Request::from_parts(parts, body);
    let Ok(mut multipart) = Multipart::from_request(rebuilt, &()).await else {
        return with_envoy((StatusCode::BAD_REQUEST, "Expected multipart form").into_response());
    };

    let mut action = String::new();
    let mut archive: Vec<u8> = Vec::new();
    while let Ok(Some(field)) = multipart.next_field().await {
        let name = field.name().unwrap_or("").to_owned();
        if name == "mysubmit" {
            action = field.text().await.unwrap_or_default();
        } else if name == "archive" {
            archive = field.bytes().await.unwrap_or_default().to_vec();
        }
    }

    let mut guard = state.lock().expect("stand-in lock");
    let Some(device) = guard.find_running_by_uuid_mut(uuid) else {
        return gateway_not_found();
    };

    let html = match action.as_str() {
        "Install" => {
            if !archive.starts_with(b"PK") {
                installer_html(
                    "error",
                    "Install Failure: Unzip failed. Invalid or corrupt zip archive.",
                )
            } else if device.installed_app.as_deref() == Some(archive.as_slice()) {
                installer_html("info", "Identical to previous version -- not replacing.")
            } else {
                device.installed_app = Some(archive);
                device.active_app = Some(String::from("dev"));
                if let Some((port, ref marker)) = device.sideload_marker
                    && let Some(tx) = device.port_txs.get(&port)
                {
                    let _ = tx.send(marker.clone());
                }
                installer_html("success", "Install Success.")
            }
        }
        "Delete" => {
            device.installed_app = None;
            device.active_app = None;
            installer_html("success", "Delete Succeeded.")
        }
        _ => {
            return with_envoy(
                (
                    StatusCode::BAD_REQUEST,
                    Body::from("Unknown installer action"),
                )
                    .into_response(),
            );
        }
    };

    with_envoy((StatusCode::OK, [(header::CONTENT_TYPE, "text/html")], html).into_response())
}

fn installer_html(kind: &str, text: &str) -> String {
    format!(
        "<html><body><script>Shell.create('Roku.Message').trigger('Set message type', '{kind}').trigger('Set message content', '{text}').trigger('Render', node);</script></body></html>"
    )
}

fn verify_digest(headers: &HeaderMap, password: &str, raw_uri: &str) -> bool {
    let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let trimmed = auth.trim();
    if trimmed.len() < 7 || !trimmed[..6].eq_ignore_ascii_case("digest") {
        return false;
    }
    let params = parse_digest_kv(trimmed[6..].trim());
    let Some(username) = params.get("username") else {
        return false;
    };
    let Some(realm) = params.get("realm") else {
        return false;
    };
    let Some(nonce) = params.get("nonce") else {
        return false;
    };
    let Some(uri) = params.get("uri") else {
        return false;
    };
    let Some(nc) = params.get("nc") else {
        return false;
    };
    let Some(cnonce) = params.get("cnonce") else {
        return false;
    };
    let Some(qop) = params.get("qop") else {
        return false;
    };
    let Some(response) = params.get("response") else {
        return false;
    };

    if username != "rokudev"
        || realm != "rokudev"
        || nonce != SIDELOAD_NONCE
        || uri != raw_uri
        || !qop.eq_ignore_ascii_case("auth")
        || nc.len() != 8
        || cnonce.is_empty()
    {
        return false;
    }

    let ha1 = md5_hex(&format!("{username}:{realm}:{password}"));
    let ha2 = md5_hex(&format!("POST:{raw_uri}"));
    let expected = md5_hex(&format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"));
    response.eq_ignore_ascii_case(&expected)
}

fn parse_digest_kv(input: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut chars = input.chars().peekable();
    loop {
        while chars
            .peek()
            .is_some_and(|c| c.is_ascii_whitespace() || *c == ',')
        {
            chars.next();
        }
        if chars.peek().is_none() {
            break;
        }
        let mut key = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' {
                chars.next();
                break;
            }
            key.push(c);
            chars.next();
        }
        let mut val = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    if let Some(esc) = chars.next() {
                        val.push(esc);
                    }
                } else if c == '"' {
                    break;
                } else {
                    val.push(c);
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ',' || c.is_ascii_whitespace() {
                    break;
                }
                val.push(c);
                chars.next();
            }
        }
        map.insert(key.trim().to_ascii_lowercase(), val);
    }
    map
}

fn md5_hex(data: &str) -> String {
    let digest = Md5::digest(data.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[derive(Debug, Deserialize)]
pub(crate) struct FirmwareLogParams {
    from_start: Option<bool>,
}

pub(crate) async fn port_ws(
    State(state): State<SharedState>,
    Path((uuid, port)): Path<(String, u16)>,
    ws: WebSocketUpgrade,
) -> Response {
    match port {
        8081 => {
            let running = state
                .lock()
                .expect("stand-in lock")
                .find_running_by_uuid(&uuid)
                .is_some();
            if !running {
                return gateway_not_found();
            }
            with_envoy((StatusCode::BAD_GATEWAY, "Port is closed").into_response())
        }
        8080 | 8082 | 8085 | 8087 | 9999 | 49152..=65535 => {
            let rx = state
                .lock()
                .expect("stand-in lock")
                .subscribe_port(&uuid, port);
            let Some(rx) = rx else {
                return gateway_not_found();
            };
            ws.on_upgrade(move |socket| serve_port_ws(socket, port, rx))
        }
        _ => {
            let running = state
                .lock()
                .expect("stand-in lock")
                .find_running_by_uuid(&uuid)
                .is_some();
            if !running {
                return gateway_not_found();
            }
            with_envoy(
                (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "detail": "Port not available" })),
                )
                    .into_response(),
            )
        }
    }
}

async fn serve_port_ws(mut socket: WebSocket, port: u16, mut rx: broadcast::Receiver<Vec<u8>>) {
    if port == 8085
        && socket
            .send(Message::Binary(
                b"made-up console banner\r\n".to_vec().into(),
            ))
            .await
            .is_err()
    {
        return;
    }

    let echo = port == 8085 || port == 8080;
    loop {
        tokio::select! {
            event = rx.recv() => {
                match event {
                    Ok(bytes) => {
                        if socket.send(Message::Binary(bytes.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        let _ = socket
                            .send(Message::Close(Some(CloseFrame {
                                code: 1000,
                                reason: "".into(),
                            })))
                            .await;
                        break;
                    }
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Binary(data))) => {
                        if echo {
                            let mut reply = Vec::with_capacity(5 + data.len());
                            reply.extend_from_slice(b"echo:");
                            reply.extend_from_slice(&data);
                            if socket.send(Message::Binary(reply.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Some(Ok(Message::Text(_))) => {
                        let _ = socket
                            .send(Message::Close(Some(CloseFrame {
                                code: 1003,
                                reason: "binary only".into(),
                            })))
                            .await;
                        break;
                    }
                    Some(Ok(Message::Ping(data))) => {
                        if socket.send(Message::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(Message::Pong(_))) => {}
                }
            }
        }
    }
}

pub(crate) async fn firmware_log_ws(
    State(state): State<SharedState>,
    Path(uuid): Path<String>,
    Query(params): Query<FirmwareLogParams>,
    ws: WebSocketUpgrade,
) -> Response {
    let rx = {
        let guard = state.lock().expect("stand-in lock");
        guard
            .find_running_by_uuid(&uuid)
            .map(|d| d.firmware_log_tx.subscribe())
    };
    let Some(rx) = rx else {
        return gateway_not_found();
    };
    let from_start = params.from_start.unwrap_or(false);
    ws.on_upgrade(move |socket| serve_firmware_log_ws(socket, rx, from_start))
}

pub(crate) async fn janus_ws(
    State(state): State<SharedState>,
    Path(uuid): Path<String>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    let janus = {
        let guard = state.lock().expect("stand-in lock");
        if guard.find_running_by_uuid(&uuid).is_none() {
            return gateway_not_found();
        }
        guard.media.as_ref().map(|slot| Arc::clone(&slot.janus))
    };
    let Some(janus) = janus else {
        return gateway_not_found();
    };
    let ws = match ws {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };
    crate::media::janus::upgrade_ws(janus, &headers, ws)
}

async fn serve_firmware_log_ws(
    mut socket: WebSocket,
    mut rx: broadcast::Receiver<Vec<u8>>,
    from_start: bool,
) {
    if from_start
        && socket
            .send(Message::Binary(b"made-up log line 1\n".to_vec().into()))
            .await
            .is_err()
    {
        return;
    }
    if socket
        .send(Message::Binary(b"made-up log line 2\n".to_vec().into()))
        .await
        .is_err()
    {
        return;
    }

    loop {
        tokio::select! {
            event = rx.recv() => {
                match event {
                    Ok(bytes) => {
                        if socket.send(Message::Binary(bytes.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        let _ = socket
                            .send(Message::Close(Some(CloseFrame {
                                code: 1000,
                                reason: "".into(),
                            })))
                            .await;
                        break;
                    }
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
