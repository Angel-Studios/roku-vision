//! Local Janus WebSocket stand-in with a `str0m` RTP sender for tests.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::crypto::from_feature_flags;
use str0m::format::{Codec, FormatParams};
use str0m::media::{Direction, Frequency, MediaKind, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::rtp::{RtpWrite, SeqNo};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinHandle};

use super::synthetic::{ReplayKind, ReplayPacket};

const JANUS_SUBPROTOCOL: &str = "janus-protocol";
const STREAMING_PLUGIN: &str = "janus.plugin.streaming";
const PT_OPUS: u8 = 97;
const PT_H264: u8 = 126;
const PT_H264_RTX: u8 = 127;
const H264_PROFILE_LEVEL_ID: u32 = 0x42e028;
const VIDEO_FRAME_TICKS: u32 = 3_000;
const AUDIO_FRAME_TICKS: u32 = 960;
const REPEAT_GAP: Duration = Duration::from_millis(34);
const RTX_CACHE_PACKETS: usize = 2048;
const RTX_CACHE_AGE: Duration = Duration::from_secs(5);
const UDP_BUF_BYTES: usize = 65_536;

/// Configuration for [`JanusStandIn`].
#[derive(Debug, Clone)]
pub struct JanusStandInConfig {
    /// The expected `apisecret` value on each request except `info`.
    pub api_secret: String,
    /// Optional `pin` required by `watch`.
    pub pin: Option<String>,
    /// The mountpoint identifier accepted by `watch`.
    pub mountpoint: u64,
    /// The expected bearer token in `Authorization`.
    pub bearer: String,
    /// The RTP payloads to send after the WebRTC session connects.
    pub clip: Vec<ReplayPacket>,
    /// Playback speed factor (`1.0` is real time, `4.0` is four times faster).
    pub speed: f64,
    /// Set to `true` to loop the clip after the last packet.
    pub repeat: bool,
    /// Set to `true` to advertise RTX (payload type 127) for H.264.
    pub rtx: bool,
}

/// Counters collected by [`JanusStandIn`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JanusStandInCounters {
    /// Number of `create` requests that succeeded.
    pub created: u32,
    /// Number of `destroy` requests that succeeded.
    pub destroyed: u32,
    /// Number of `attach` requests that succeeded.
    pub attached: u32,
    /// Number of `watch` requests received.
    pub watches: u32,
    /// Number of `start` requests received.
    pub starts: u32,
    /// Number of `keepalive` requests received.
    pub keepalives: u32,
    /// Number of `trickle` requests received.
    pub trickles: u32,
}

struct SharedInner {
    config: JanusStandInConfig,
    clip: Arc<[ReplayPacket]>,
    hangup_after: Option<Duration>,
    offer_delay: Duration,
    next_session_id: u64,
    next_handle_id: u64,
    messages: Vec<Value>,
    counters: JanusStandInCounters,
    next_task_id: u64,
    tasks: HashMap<u64, AbortHandle>,
}

pub(crate) struct JanusState {
    inner: Mutex<SharedInner>,
}

impl JanusState {
    pub(crate) fn new(config: JanusStandInConfig) -> Arc<Self> {
        let clip: Arc<[ReplayPacket]> = config.clip.clone().into();
        Arc::new(Self {
            inner: Mutex::new(SharedInner {
                config,
                clip,
                hangup_after: None,
                offer_delay: Duration::ZERO,
                next_session_id: 1,
                next_handle_id: 100,
                messages: Vec::new(),
                counters: JanusStandInCounters::default(),
                next_task_id: 1,
                tasks: HashMap::new(),
            }),
        })
    }

    pub(crate) fn set_hangup_after(&self, after: Option<Duration>) {
        self.inner.lock().expect("Janus state lock").hangup_after = after;
    }

    pub(crate) fn set_offer_delay(&self, delay: Duration) {
        self.inner.lock().expect("Janus state lock").offer_delay = delay;
    }

    pub(crate) fn messages(&self) -> Vec<Value> {
        self.inner
            .lock()
            .expect("Janus state lock")
            .messages
            .clone()
    }

    pub(crate) fn counters(&self) -> JanusStandInCounters {
        self.inner.lock().expect("Janus state lock").counters
    }

    pub(crate) fn abort_all_tasks(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            for (_, handle) in guard.tasks.drain() {
                handle.abort();
            }
        }
    }

    fn register_task(&self, handle: AbortHandle) -> u64 {
        let mut guard = self.inner.lock().expect("Janus state lock");
        let id = guard.next_task_id;
        guard.next_task_id += 1;
        guard.tasks.insert(id, handle);
        id
    }

    fn unregister_task(&self, id: u64) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.tasks.remove(&id);
        }
    }
}

/// An in-process Janus WebSocket stand-in with a `str0m` RTP sender.
///
/// The listener and every sender task stop when the stand-in drops.
pub struct JanusStandIn {
    port: u16,
    state: Arc<JanusState>,
    handle: JoinHandle<()>,
}

impl JanusStandIn {
    /// Start the stand-in on `127.0.0.1` with a free port and route `/janus`.
    pub async fn start(config: JanusStandInConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind Janus stand-in TCP port");
        let port = listener
            .local_addr()
            .expect("read Janus stand-in port")
            .port();
        let state = JanusState::new(config);
        let app = Router::new()
            .route("/janus", get(ws_route))
            .with_state(Arc::clone(&state));
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            port,
            state,
            handle,
        }
    }

    /// Return the WebSocket URL (`ws://127.0.0.1:<port>/janus`).
    pub fn url(&self) -> String {
        format!("ws://127.0.0.1:{}/janus", self.port)
    }

    /// Return an axum [`Router`] with the Janus WebSocket handler at `/`.
    pub fn router(&self) -> Router {
        Router::new()
            .route("/", get(ws_route))
            .with_state(Arc::clone(&self.state))
    }

    /// Send a `hangup` event and stop the sender `after` duration past `webrtcup`.
    pub fn set_hangup_after(&self, after: Option<Duration>) {
        self.state.set_hangup_after(after);
    }

    /// Wait `delay` before each `watch` offer event leaves the server.
    pub fn set_offer_delay(&self, delay: Duration) {
        self.state.set_offer_delay(delay);
    }

    /// Return every JSON message received from clients, in arrival order.
    pub fn messages(&self) -> Vec<Value> {
        self.state.messages()
    }

    /// Return a snapshot of the stand-in counters.
    pub fn sessions(&self) -> JanusStandInCounters {
        self.state.counters()
    }
}

impl Drop for JanusStandIn {
    fn drop(&mut self) {
        self.handle.abort();
        self.state.abort_all_tasks();
    }
}

async fn ws_route(
    State(state): State<Arc<JanusState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    upgrade_ws(state, &headers, ws)
}

pub(crate) fn upgrade_ws(
    state: Arc<JanusState>,
    headers: &HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let expected_bearer = {
        let guard = state.inner.lock().expect("Janus state lock");
        format!("Bearer {}", guard.config.bearer)
    };
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    if provided != Some(expected_bearer.as_str()) {
        return (StatusCode::FORBIDDEN, "RBAC: access denied").into_response();
    }

    let has_subprotocol = headers
        .get_all(header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|list| list.split(','))
        .any(|item| item.trim() == JANUS_SUBPROTOCOL);
    if !has_subprotocol {
        return (
            StatusCode::BAD_REQUEST,
            "missing janus-protocol subprotocol",
        )
            .into_response();
    }

    ws.protocols([JANUS_SUBPROTOCOL])
        .on_upgrade(move |socket| serve_ws(socket, state))
}

struct PendingRtc {
    rtc: Rtc,
    pending: SdpPendingOffer,
    socket: UdpSocket,
    audio_mid: Mid,
    video_mid: Mid,
    early_candidates: Vec<Candidate>,
}

struct ActiveSender {
    task_id: u64,
    abort: AbortHandle,
    cand_tx: mpsc::UnboundedSender<Candidate>,
}

impl ActiveSender {
    fn stop(self, state: &JanusState) {
        self.abort.abort();
        state.unregister_task(self.task_id);
    }
}

struct HandleSlot {
    pending: Option<PendingRtc>,
    sender: Option<ActiveSender>,
    offer_task: Option<(u64, AbortHandle)>,
}

impl HandleSlot {
    fn new() -> Self {
        Self {
            pending: None,
            sender: None,
            offer_task: None,
        }
    }

    fn stop_all(&mut self, state: &JanusState) {
        self.pending = None;
        if let Some(sender) = self.sender.take() {
            sender.stop(state);
        }
        if let Some((task_id, abort)) = self.offer_task.take() {
            abort.abort();
            state.unregister_task(task_id);
        }
    }
}

struct SessionSlot {
    handles: HashMap<u64, HandleSlot>,
}

impl SessionSlot {
    fn new() -> Self {
        Self {
            handles: HashMap::new(),
        }
    }

    fn stop_all(&mut self, state: &JanusState) {
        for (_, mut handle) in self.handles.drain() {
            handle.stop_all(state);
        }
    }
}

async fn serve_ws(mut socket: WebSocket, state: Arc<JanusState>) {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let mut sessions: HashMap<u64, SessionSlot> = HashMap::new();

    loop {
        tokio::select! {
            outgoing = out_rx.recv() => {
                let Some(text) = outgoing else {
                    break;
                };
                if socket.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(value) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        {
                            let mut guard = state.inner.lock().expect("Janus state lock");
                            guard.messages.push(value.clone());
                        }
                        handle_message(&value, &state, &mut sessions, &out_tx).await;
                    }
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

    for (_, mut session) in sessions.drain() {
        session.stop_all(&state);
    }
}

fn send_json(tx: &mpsc::UnboundedSender<String>, value: &Value) {
    let text = serde_json::to_string(value).expect("serialize Janus JSON");
    let _ = tx.send(text);
}

fn send_error(tx: &mpsc::UnboundedSender<String>, transaction: &Value, code: i64, reason: &str) {
    send_json(
        tx,
        &json!({
            "janus": "error",
            "transaction": transaction,
            "error": {
                "code": code,
                "reason": reason,
            }
        }),
    );
}

async fn handle_message(
    msg: &Value,
    state: &Arc<JanusState>,
    sessions: &mut HashMap<u64, SessionSlot>,
    out_tx: &mpsc::UnboundedSender<String>,
) {
    let Some(kind) = msg.get("janus").and_then(Value::as_str) else {
        return;
    };
    let transaction = msg.get("transaction").cloned().unwrap_or(Value::Null);

    if kind == "info" {
        send_json(
            out_tx,
            &json!({
                "janus": "server_info",
                "transaction": transaction,
                "name": "Janus WebRTC Server",
                "version": 1203,
                "version_string": "1.2.3",
                "api_secret": true,
                "auth_token": false,
            }),
        );
        return;
    }

    let secret_ok = {
        let guard = state.inner.lock().expect("Janus state lock");
        msg.get("apisecret").and_then(Value::as_str) == Some(guard.config.api_secret.as_str())
    };
    if !secret_ok {
        send_error(
            out_tx,
            &transaction,
            403,
            "Unauthorized request (wrong or missing secret/token)",
        );
        return;
    }

    match kind {
        "create" => {
            let session_id = {
                let mut guard = state.inner.lock().expect("Janus state lock");
                let id = guard.next_session_id;
                guard.next_session_id += 1;
                guard.counters.created += 1;
                id
            };
            sessions.insert(session_id, SessionSlot::new());
            send_json(
                out_tx,
                &json!({
                    "janus": "success",
                    "transaction": transaction,
                    "data": { "id": session_id },
                }),
            );
        }
        "attach" => {
            let Some(session_id) = msg.get("session_id").and_then(Value::as_u64) else {
                send_error(out_tx, &transaction, 456, "Missing session_id");
                return;
            };
            let Some(session) = sessions.get_mut(&session_id) else {
                send_error(out_tx, &transaction, 458, "No such session");
                return;
            };
            let plugin = msg.get("plugin").and_then(Value::as_str);
            if plugin != Some(STREAMING_PLUGIN) {
                send_error(out_tx, &transaction, 460, "No such plugin");
                return;
            }
            let handle_id = {
                let mut guard = state.inner.lock().expect("Janus state lock");
                let id = guard.next_handle_id;
                guard.next_handle_id += 1;
                guard.counters.attached += 1;
                id
            };
            session.handles.insert(handle_id, HandleSlot::new());
            send_json(
                out_tx,
                &json!({
                    "janus": "success",
                    "session_id": session_id,
                    "transaction": transaction,
                    "data": { "id": handle_id },
                }),
            );
        }
        "message" => {
            handle_plugin_message(msg, &transaction, state, sessions, out_tx).await;
        }
        "trickle" => {
            let Some(session_id) = msg.get("session_id").and_then(Value::as_u64) else {
                send_error(out_tx, &transaction, 456, "Missing session_id");
                return;
            };
            let Some(handle_id) = msg.get("handle_id").and_then(Value::as_u64) else {
                send_error(out_tx, &transaction, 456, "Missing handle_id");
                return;
            };
            let Some(handle) = sessions
                .get_mut(&session_id)
                .and_then(|s| s.handles.get_mut(&handle_id))
            else {
                send_error(out_tx, &transaction, 459, "No such handle");
                return;
            };
            state
                .inner
                .lock()
                .expect("Janus state lock")
                .counters
                .trickles += 1;

            if let Some(cand_obj) = msg.get("candidate").and_then(Value::as_object)
                && !cand_obj
                    .get("completed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                && let Some(line) = cand_obj
                    .get("candidate")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            {
                let trimmed = line.strip_prefix("a=").unwrap_or(line);
                if let Ok(candidate) = Candidate::from_sdp_string(trimmed) {
                    if let Some(sender) = &handle.sender {
                        let _ = sender.cand_tx.send(candidate);
                    } else if let Some(pending) = &mut handle.pending {
                        pending.early_candidates.push(candidate);
                    }
                }
            }

            send_json(
                out_tx,
                &json!({
                    "janus": "ack",
                    "session_id": session_id,
                    "transaction": transaction,
                }),
            );
        }
        "keepalive" => {
            let Some(session_id) = msg.get("session_id").and_then(Value::as_u64) else {
                send_error(out_tx, &transaction, 456, "Missing session_id");
                return;
            };
            if !sessions.contains_key(&session_id) {
                send_error(out_tx, &transaction, 458, "No such session");
                return;
            }
            state
                .inner
                .lock()
                .expect("Janus state lock")
                .counters
                .keepalives += 1;
            send_json(
                out_tx,
                &json!({
                    "janus": "ack",
                    "session_id": session_id,
                    "transaction": transaction,
                }),
            );
        }
        "detach" => {
            let Some(session_id) = msg.get("session_id").and_then(Value::as_u64) else {
                send_error(out_tx, &transaction, 456, "Missing session_id");
                return;
            };
            let Some(handle_id) = msg.get("handle_id").and_then(Value::as_u64) else {
                send_error(out_tx, &transaction, 456, "Missing handle_id");
                return;
            };
            let removed = sessions
                .get_mut(&session_id)
                .and_then(|s| s.handles.remove(&handle_id));
            let Some(mut handle) = removed else {
                send_error(out_tx, &transaction, 459, "No such handle");
                return;
            };
            handle.stop_all(state);
            send_json(
                out_tx,
                &json!({
                    "janus": "success",
                    "session_id": session_id,
                    "transaction": transaction,
                }),
            );
        }
        "destroy" => {
            let Some(session_id) = msg.get("session_id").and_then(Value::as_u64) else {
                send_error(out_tx, &transaction, 456, "Missing session_id");
                return;
            };
            let Some(mut session) = sessions.remove(&session_id) else {
                send_error(out_tx, &transaction, 458, "No such session");
                return;
            };
            session.stop_all(state);
            state
                .inner
                .lock()
                .expect("Janus state lock")
                .counters
                .destroyed += 1;
            send_json(
                out_tx,
                &json!({
                    "janus": "success",
                    "session_id": session_id,
                    "transaction": transaction,
                }),
            );
        }
        _ => send_error(out_tx, &transaction, 453, "Unknown request"),
    }
}

async fn handle_plugin_message(
    msg: &Value,
    transaction: &Value,
    state: &Arc<JanusState>,
    sessions: &mut HashMap<u64, SessionSlot>,
    out_tx: &mpsc::UnboundedSender<String>,
) {
    let Some(session_id) = msg.get("session_id").and_then(Value::as_u64) else {
        send_error(out_tx, transaction, 456, "Missing session_id");
        return;
    };
    let Some(handle_id) = msg.get("handle_id").and_then(Value::as_u64) else {
        send_error(out_tx, transaction, 456, "Missing handle_id");
        return;
    };
    let Some(body) = msg.get("body") else {
        send_error(out_tx, transaction, 456, "Missing body");
        return;
    };
    let Some(request) = body.get("request").and_then(Value::as_str) else {
        send_error(out_tx, transaction, 456, "Missing body.request");
        return;
    };
    let Some(handle) = sessions
        .get_mut(&session_id)
        .and_then(|s| s.handles.get_mut(&handle_id))
    else {
        send_error(out_tx, transaction, 459, "No such handle");
        return;
    };

    match request {
        "watch" => {
            let (mountpoint, expected_pin, rtx, offer_delay) = {
                let mut guard = state.inner.lock().expect("Janus state lock");
                guard.counters.watches += 1;
                (
                    guard.config.mountpoint,
                    guard.config.pin.clone(),
                    guard.config.rtx,
                    guard.offer_delay,
                )
            };
            send_json(
                out_tx,
                &json!({
                    "janus": "ack",
                    "session_id": session_id,
                    "transaction": transaction,
                }),
            );

            let requested_id = body.get("id").and_then(Value::as_u64);
            if requested_id != Some(mountpoint) {
                let id_text = requested_id
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "missing".to_owned());
                send_plugin_event(
                    out_tx,
                    session_id,
                    handle_id,
                    transaction,
                    json!({
                        "streaming": "event",
                        "error_code": 455,
                        "error": format!("No such mountpoint/stream {id_text}"),
                    }),
                    None,
                );
                return;
            }

            let provided_pin = body.get("pin").and_then(Value::as_str);
            if let Some(pin) = expected_pin.as_deref()
                && provided_pin != Some(pin)
            {
                send_plugin_event(
                    out_tx,
                    session_id,
                    handle_id,
                    transaction,
                    json!({
                        "streaming": "event",
                        "error_code": 457,
                        "error": "Unauthorized (wrong pin)",
                    }),
                    None,
                );
                return;
            }

            handle.stop_all(state);
            let (pending_rtc, offer_sdp) = build_offer(rtx).await;
            handle.pending = Some(pending_rtc);

            let event = build_plugin_event_value(
                session_id,
                handle_id,
                transaction,
                json!({
                    "streaming": "event",
                    "result": { "status": "preparing" },
                }),
                Some(json!({
                    "type": "offer",
                    "sdp": offer_sdp,
                })),
            );
            if offer_delay.is_zero() {
                send_json(out_tx, &event);
            } else {
                let tx = out_tx.clone();
                let delay_state = Arc::clone(state);
                let join = tokio::spawn(async move {
                    tokio::time::sleep(offer_delay).await;
                    send_json(&tx, &event);
                });
                let abort = join.abort_handle();
                let task_id = delay_state.register_task(abort.clone());
                handle.offer_task = Some((task_id, abort));
            }
        }
        "start" => {
            state
                .inner
                .lock()
                .expect("Janus state lock")
                .counters
                .starts += 1;
            send_json(
                out_tx,
                &json!({
                    "janus": "ack",
                    "session_id": session_id,
                    "transaction": transaction,
                }),
            );

            let Some(mut pending_rtc) = handle.pending.take() else {
                send_plugin_event(
                    out_tx,
                    session_id,
                    handle_id,
                    transaction,
                    json!({
                        "streaming": "event",
                        "error_code": 455,
                        "error": "No pending watch offer",
                    }),
                    None,
                );
                return;
            };
            let Some(raw_sdp) = msg
                .get("jsep")
                .and_then(|j| j.get("sdp"))
                .and_then(Value::as_str)
            else {
                send_error(out_tx, transaction, 456, "Missing jsep.sdp");
                return;
            };
            let normalized = normalize_sdp_crlf(raw_sdp);
            let Ok(answer) = SdpAnswer::from_sdp_string(&normalized) else {
                send_error(out_tx, transaction, 464, "Invalid SDP answer");
                return;
            };
            if pending_rtc
                .rtc
                .sdp_api()
                .accept_answer(pending_rtc.pending, answer)
                .is_err()
            {
                send_error(out_tx, transaction, 464, "Failed to accept SDP answer");
                return;
            }
            for candidate in pending_rtc.early_candidates {
                pending_rtc.rtc.add_remote_candidate(candidate);
            }

            if let Some(prev) = handle.sender.take() {
                prev.stop(state);
            }

            send_plugin_event(
                out_tx,
                session_id,
                handle_id,
                transaction,
                json!({
                    "streaming": "event",
                    "result": { "status": "starting" },
                }),
                None,
            );

            let (cand_tx, cand_rx) = mpsc::unbounded_channel();
            let sender_state = Arc::clone(state);
            let tx = out_tx.clone();
            let join = tokio::spawn(async move {
                run_sender(
                    pending_rtc.rtc,
                    pending_rtc.socket,
                    pending_rtc.audio_mid,
                    pending_rtc.video_mid,
                    session_id,
                    handle_id,
                    sender_state,
                    cand_rx,
                    tx,
                )
                .await;
            });
            let abort = join.abort_handle();
            let task_id = state.register_task(abort.clone());
            handle.sender = Some(ActiveSender {
                task_id,
                abort,
                cand_tx,
            });
        }
        "stop" => {
            send_json(
                out_tx,
                &json!({
                    "janus": "ack",
                    "session_id": session_id,
                    "transaction": transaction,
                }),
            );
            handle.stop_all(state);
            send_plugin_event(
                out_tx,
                session_id,
                handle_id,
                transaction,
                json!({
                    "streaming": "event",
                    "result": { "status": "stopping" },
                }),
                None,
            );
        }
        _ => send_error(out_tx, transaction, 453, "Unknown plugin request"),
    }
}

fn build_plugin_event_value(
    session_id: u64,
    handle_id: u64,
    transaction: &Value,
    data: Value,
    jsep: Option<Value>,
) -> Value {
    let mut obj = json!({
        "janus": "event",
        "session_id": session_id,
        "sender": handle_id,
        "transaction": transaction,
        "plugindata": {
            "plugin": STREAMING_PLUGIN,
            "data": data,
        },
    });
    if let Some(jsep) = jsep
        && let Some(map) = obj.as_object_mut()
    {
        map.insert("jsep".to_owned(), jsep);
    }
    obj
}

fn send_plugin_event(
    out_tx: &mpsc::UnboundedSender<String>,
    session_id: u64,
    handle_id: u64,
    transaction: &Value,
    data: Value,
    jsep: Option<Value>,
) {
    let value = build_plugin_event_value(session_id, handle_id, transaction, data, jsep);
    send_json(out_tx, &value);
}

fn normalize_sdp_crlf(sdp: &str) -> String {
    let unix = sdp.replace("\r\n", "\n");
    let mut out = unix.replace('\n', "\r\n");
    if !out.ends_with("\r\n") {
        out.push_str("\r\n");
    }
    out
}

async fn build_offer(rtx: bool) -> (PendingRtc, String) {
    let socket = UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind sender UDP port");
    let local_addr = socket.local_addr().expect("read sender UDP port");

    let provider = Arc::new(from_feature_flags());
    let mut config = RtcConfig::new()
        .set_crypto_provider(provider)
        .set_rtp_mode(true)
        .clear_codecs();
    config.codec_config().add_config(
        Pt::from(PT_OPUS),
        None,
        Codec::Opus,
        Frequency::FORTY_EIGHT_KHZ,
        Some(2),
        FormatParams {
            min_p_time: Some(10),
            use_inband_fec: Some(true),
            ..Default::default()
        },
    );
    let rtx_pt = rtx.then(|| Pt::from(PT_H264_RTX));
    config
        .codec_config()
        .add_h264(Pt::from(PT_H264), rtx_pt, true, H264_PROFILE_LEVEL_ID);

    let mut rtc = config.build(Instant::now());
    let candidate = Candidate::host(local_addr, "udp").expect("host candidate");
    rtc.add_local_candidate(candidate);

    // str0m 0.26 assigns mid values inside SdpApi::add_media and does not accept custom mids.
    let mut changes = rtc.sdp_api();
    let audio_mid = changes.add_media(
        MediaKind::Audio,
        Direction::SendOnly,
        Some("made-up-stream".to_owned()),
        Some("made-up-track-audio".to_owned()),
        None,
    );
    let video_mid = changes.add_media(
        MediaKind::Video,
        Direction::SendOnly,
        Some("made-up-stream".to_owned()),
        Some("made-up-track-video".to_owned()),
        None,
    );
    let (offer, pending) = changes.apply().expect("apply SDP offer changes");
    let offer_sdp = offer.to_sdp_string();

    (
        PendingRtc {
            rtc,
            pending,
            socket,
            audio_mid,
            video_mid,
            early_candidates: Vec::new(),
        },
        offer_sdp,
    )
}

#[derive(Default)]
struct SeqTracker {
    prev_u16: u16,
    prev_ext: u64,
    initialized: bool,
    seen_in_loop: bool,
}

impl SeqTracker {
    fn begin_loop(&mut self) {
        self.seen_in_loop = false;
    }

    fn next(&mut self, seq: u16) -> SeqNo {
        if !self.initialized {
            self.initialized = true;
            self.seen_in_loop = true;
            self.prev_u16 = seq;
            self.prev_ext = u64::from(seq);
            return SeqNo::from(self.prev_ext);
        }
        if !self.seen_in_loop {
            self.seen_in_loop = true;
            self.prev_u16 = seq;
            self.prev_ext += 1;
            return SeqNo::from(self.prev_ext);
        }
        let delta = seq.wrapping_sub(self.prev_u16);
        self.prev_u16 = seq;
        self.prev_ext += u64::from(delta);
        SeqNo::from(self.prev_ext)
    }
}

struct ReplaySpan {
    loop_duration: Duration,
    video_ts_span: u32,
    audio_ts_span: u32,
}

fn compute_span(clip: &[ReplayPacket]) -> ReplaySpan {
    let last_offset = clip.last().map(|p| p.offset).unwrap_or_default();
    let loop_duration = last_offset + REPEAT_GAP;

    let first_video = clip.iter().find(|p| p.kind == ReplayKind::Video);
    let last_video = clip.iter().rev().find(|p| p.kind == ReplayKind::Video);
    let video_ts_span = match (first_video, last_video) {
        (Some(f), Some(l)) => l
            .timestamp
            .wrapping_sub(f.timestamp)
            .wrapping_add(VIDEO_FRAME_TICKS),
        _ => VIDEO_FRAME_TICKS,
    };

    let first_audio = clip.iter().find(|p| p.kind == ReplayKind::Audio);
    let last_audio = clip.iter().rev().find(|p| p.kind == ReplayKind::Audio);
    let audio_ts_span = match (first_audio, last_audio) {
        (Some(f), Some(l)) => l
            .timestamp
            .wrapping_sub(f.timestamp)
            .wrapping_add(AUDIO_FRAME_TICKS),
        _ => AUDIO_FRAME_TICKS,
    };

    ReplaySpan {
        loop_duration,
        video_ts_span,
        audio_ts_span,
    }
}

fn scale_duration(duration: Duration, speed: f64) -> Duration {
    Duration::from_secs_f64(duration.as_secs_f64() / speed)
}

#[allow(clippy::too_many_arguments)]
async fn run_sender(
    mut rtc: Rtc,
    socket: UdpSocket,
    audio_mid: Mid,
    video_mid: Mid,
    session_id: u64,
    handle_id: u64,
    state: Arc<JanusState>,
    mut cand_rx: mpsc::UnboundedReceiver<Candidate>,
    out_tx: mpsc::UnboundedSender<String>,
) {
    let local_addr: SocketAddr = socket.local_addr().expect("read sender UDP port");
    let (clip, speed, repeat) = {
        let guard = state.inner.lock().expect("Janus state lock");
        let speed = if guard.config.speed > 0.0 && guard.config.speed.is_finite() {
            guard.config.speed
        } else {
            1.0
        };
        (Arc::clone(&guard.clip), speed, guard.config.repeat)
    };
    let span = compute_span(&clip);

    let mut connected = false;
    let mut rtx_configured = false;
    let mut replay_start: Option<Instant> = None;
    let mut hangup_at: Option<Instant> = None;
    let mut clip_index: usize = 0;
    let mut loop_index: u32 = 0;
    let mut replay_done = clip.is_empty();
    let mut video_seq = SeqTracker::default();
    let mut audio_seq = SeqTracker::default();
    let mut udp_buf = vec![0u8; UDP_BUF_BYTES];

    loop {
        if connected && !replay_done {
            let now = Instant::now();
            let start = replay_start.expect("replay start set on connect");
            while !replay_done {
                let pkt = &clip[clip_index];
                let base_offset = span
                    .loop_duration
                    .checked_mul(loop_index)
                    .unwrap_or(Duration::MAX);
                let send_at = start + scale_duration(base_offset + pkt.offset, speed);
                if send_at > now {
                    break;
                }

                match pkt.kind {
                    ReplayKind::Video => {
                        let seq_no = video_seq.next(pkt.seq);
                        let ts = pkt
                            .timestamp
                            .wrapping_add(span.video_ts_span.wrapping_mul(loop_index));
                        if let Some(tx) = rtc.direct_api().stream_tx_by_mid(video_mid, None) {
                            if !rtx_configured {
                                tx.set_rtx_cache(RTX_CACHE_PACKETS, RTX_CACHE_AGE, None);
                                rtx_configured = true;
                            }
                            tx.write_rtp(
                                RtpWrite::new(
                                    Pt::from(PT_H264),
                                    seq_no,
                                    ts,
                                    now,
                                    pkt.payload.as_slice(),
                                )
                                .marker(pkt.marker)
                                .nackable(true),
                            );
                        }
                    }
                    ReplayKind::Audio => {
                        let seq_no = audio_seq.next(pkt.seq);
                        let ts = pkt
                            .timestamp
                            .wrapping_add(span.audio_ts_span.wrapping_mul(loop_index));
                        if let Some(tx) = rtc.direct_api().stream_tx_by_mid(audio_mid, None) {
                            tx.write_rtp(
                                RtpWrite::new(
                                    Pt::from(PT_OPUS),
                                    seq_no,
                                    ts,
                                    now,
                                    pkt.payload.as_slice(),
                                )
                                .marker(pkt.marker),
                            );
                        }
                    }
                }

                clip_index += 1;
                if clip_index == clip.len() {
                    if repeat {
                        clip_index = 0;
                        loop_index = loop_index.wrapping_add(1);
                        video_seq.begin_loop();
                        audio_seq.begin_loop();
                    } else {
                        replay_done = true;
                    }
                }
            }
        }

        let rtc_timeout = loop {
            match rtc.poll_output() {
                Ok(Output::Timeout(at)) => break at,
                Ok(Output::Transmit(transmit)) => {
                    let _ = socket
                        .send_to(&transmit.contents, transmit.destination)
                        .await;
                }
                Ok(Output::Event(Event::Connected)) => {
                    if !connected {
                        let now = Instant::now();
                        connected = true;
                        replay_start = Some(now);
                        send_json(
                            &out_tx,
                            &json!({
                                "janus": "webrtcup",
                                "session_id": session_id,
                                "sender": handle_id,
                            }),
                        );
                        let delay = state.inner.lock().expect("Janus state lock").hangup_after;
                        if let Some(delay) = delay {
                            hangup_at = Some(now + delay);
                        }
                        if let Some(tx) = rtc.direct_api().stream_tx_by_mid(video_mid, None)
                            && !rtx_configured
                        {
                            tx.set_rtx_cache(RTX_CACHE_PACKETS, RTX_CACHE_AGE, None);
                            rtx_configured = true;
                        }
                        break now;
                    }
                }
                Ok(Output::Event(Event::IceConnectionStateChange(
                    IceConnectionState::Disconnected,
                ))) => return,
                Ok(Output::Event(_)) => {}
                Err(_) => return,
            }
        };

        let now = Instant::now();
        if let Some(at) = hangup_at
            && now >= at
        {
            send_json(
                &out_tx,
                &json!({
                    "janus": "hangup",
                    "session_id": session_id,
                    "sender": handle_id,
                    "reason": "stand-in hangup",
                }),
            );
            return;
        }

        let mut next_wake = rtc_timeout;
        if let Some(at) = hangup_at
            && at < next_wake
        {
            next_wake = at;
        }
        if connected && !replay_done {
            let start = replay_start.expect("replay start set on connect");
            let pkt = &clip[clip_index];
            let base_offset = span
                .loop_duration
                .checked_mul(loop_index)
                .unwrap_or(Duration::MAX);
            let send_at = start + scale_duration(base_offset + pkt.offset, speed);
            if send_at < next_wake {
                next_wake = send_at;
            }
        }

        let wait = next_wake.saturating_duration_since(now);
        if wait.is_zero() {
            if rtc.handle_input(Input::Timeout(Instant::now())).is_err() {
                return;
            }
            continue;
        }

        tokio::select! {
            _ = tokio::time::sleep(wait) => {
                if rtc.handle_input(Input::Timeout(Instant::now())).is_err() {
                    return;
                }
            }
            recv = socket.recv_from(&mut udp_buf) => {
                let Ok((len, source)) = recv else {
                    return;
                };
                if let Ok(contents) = udp_buf[..len].try_into() {
                    let input = Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: Protocol::Udp,
                            source,
                            destination: local_addr,
                            contents,
                        },
                    );
                    if rtc.handle_input(input).is_err() {
                        return;
                    }
                }
            }
            cand = cand_rx.recv() => {
                if let Some(candidate) = cand {
                    rtc.add_remote_candidate(candidate);
                }
            }
        }
    }
}
