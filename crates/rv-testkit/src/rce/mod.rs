//! Local HTTP stand-in for the RCE Core API and Instance API.

mod core_routes;
mod faults;
mod instance_routes;
mod state;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use faults::FaultOutcome;
use state::{
    DEFAULT_JANUS_ID, DEFAULT_JANUS_PIN, DEFAULT_JANUS_TOKEN, DEFAULT_TOKEN, DEFAULT_USER_ID,
    MediaInfo, MediaSlot, StandInState,
};

use crate::media::janus::JanusState;
use crate::media::{
    JanusStandInConfig, JanusStandInCounters, ReplayPacket, SyntheticSpec, TurnStandIn,
    TurnStandInConfig, synthetic_clip,
};

const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
const AUTO_ADVANCE_MIN_POLL: Duration = Duration::from_millis(5);
const AUTO_ADVANCE_MAX_POLL: Duration = Duration::from_millis(50);

/// A recorded HTTP request handled by [`RceStandIn`].
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    /// The HTTP method in upper case.
    pub method: String,
    /// The request path without the query string.
    pub path: String,
    /// The raw query string without `?`, when present.
    pub query: Option<String>,
    /// The `Authorization` header value, when present and valid UTF-8.
    pub authorization: Option<String>,
    /// The `X-Authorization` header value, when present and valid UTF-8.
    pub x_authorization: Option<String>,
    /// The raw request body bytes.
    pub body: Vec<u8>,
}

/// Media stand-in configuration for [`RceStandIn::enable_media`].
#[derive(Debug, Clone)]
pub struct MediaStandInConfig {
    /// The RTP payloads to send after a WebRTC session connects.
    pub clip: Vec<ReplayPacket>,
    /// Playback speed factor.
    pub speed: f64,
    /// Set to `true` to loop the clip after the last packet.
    pub repeat: bool,
    /// Set to `true` to advertise RTX for H.264.
    pub rtx: bool,
    /// Credentials and realm for the embedded [`TurnStandIn`].
    pub turn: TurnStandInConfig,
}

impl Default for MediaStandInConfig {
    fn default() -> Self {
        Self {
            clip: synthetic_clip(&SyntheticSpec::default()),
            speed: 1.0,
            repeat: false,
            rtx: true,
            turn: TurnStandInConfig::default(),
        }
    }
}

/// Handle returned by [`RceStandIn::enable_media`] for fault injection and inspection.
#[derive(Clone)]
pub struct MediaStandInHandle {
    turn: Arc<TurnStandIn>,
    janus: Arc<JanusState>,
}

impl MediaStandInHandle {
    /// Return a reference to the embedded [`TurnStandIn`].
    pub fn turn(&self) -> &TurnStandIn {
        &self.turn
    }

    /// Return every JSON message received by the embedded Janus handler, in arrival order.
    pub fn messages(&self) -> Vec<Value> {
        self.janus.messages()
    }

    /// Return a snapshot of the embedded Janus handler counters.
    pub fn sessions(&self) -> JanusStandInCounters {
        self.janus.counters()
    }

    /// Send a `hangup` event and stop the sender `after` duration past `webrtcup`.
    pub fn set_hangup_after(&self, after: Option<Duration>) {
        self.janus.set_hangup_after(after);
    }

    /// Wait `delay` before each `watch` offer event leaves the embedded Janus handler.
    pub fn set_offer_delay(&self, delay: Duration) {
        self.janus.set_offer_delay(delay);
    }
}

/// An in-process HTTP stand-in for RCE tests on `127.0.0.1`.
pub struct RceStandIn {
    base_url: String,
    state: Arc<Mutex<StandInState>>,
    handle: JoinHandle<()>,
    auto_advance: Mutex<Option<AutoAdvance>>,
}

struct AutoAdvance {
    delay_tx: watch::Sender<Option<Duration>>,
    handle: JoinHandle<()>,
}

impl RceStandIn {
    /// Start the stand-in on `127.0.0.1` with a free port and default made-up data.
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stand-in TCP port on loopback");
        let port = listener
            .local_addr()
            .expect("read bound loopback port")
            .port();
        let host_port = format!("127.0.0.1:{port}");
        let base_url = format!("http://{host_port}");
        let state = Arc::new(Mutex::new(StandInState::new(host_port)));

        let app = Router::new()
            .route("/api/v1/user/me", get(core_routes::user_me))
            .route("/api/v1/usage/trial-status", get(core_routes::trial_status))
            .route("/api/v1/usage/user", get(core_routes::usage_user))
            .route("/api/v1/usage/owner", get(core_routes::usage_owner))
            .route(
                "/api/v1/devices",
                get(core_routes::list_devices).post(core_routes::create_device),
            )
            .route(
                "/api/v1/devices/{id}",
                get(core_routes::get_device).patch(core_routes::patch_device),
            )
            .route(
                "/api/v1/devices/{id}/start",
                post(core_routes::start_device),
            )
            .route("/api/v1/devices/{id}/stop", post(core_routes::stop_device))
            .route("/api/v1/devices/{id}/runs", get(core_routes::list_runs))
            .route("/api/v1/devices/{id}/ws", get(core_routes::device_state_ws))
            .route(
                "/api/v1/devices/{id}/snapshots",
                get(core_routes::list_snapshots).post(core_routes::create_snapshot),
            )
            .route(
                "/api/v1/devices/{id}/snapshots/{sid}",
                get(core_routes::get_snapshot)
                    .patch(core_routes::patch_snapshot)
                    .delete(core_routes::delete_snapshot),
            )
            .route("/api/v1/firmwareVersions", get(core_routes::list_firmware))
            .route(
                "/instance/{uuid}/api/v0/utils/readyz",
                get(instance_routes::readyz),
            )
            .route(
                "/instance/{uuid}/api/v0/input/ready",
                get(instance_routes::input_ready),
            )
            .route(
                "/instance/{uuid}/api/v0/input/keypress/{key}",
                post(instance_routes::key_press),
            )
            .route(
                "/instance/{uuid}/api/v0/input/keydown/{key}",
                post(instance_routes::key_down),
            )
            .route(
                "/instance/{uuid}/api/v0/input/keyup/{key}",
                post(instance_routes::key_up),
            )
            .route(
                "/instance/{uuid}/api/v0/ports/8060/http/{*path}",
                get(instance_routes::ecp).post(instance_routes::ecp),
            )
            .route(
                "/instance/{uuid}/api/v0/xi/developer-settings-combo",
                post(instance_routes::developer_settings_combo),
            )
            .route(
                "/instance/{uuid}/api/v0/ports/80/http/plugin_install",
                post(instance_routes::sideload_guide),
            )
            .route(
                "/instance/{uuid}/sideload/plugin_install",
                post(instance_routes::sideload_alt),
            )
            .route(
                "/instance/{uuid}/api/v0/ports/{port}",
                get(instance_routes::port_ws),
            )
            .route(
                "/instance/{uuid}/api/v0/device-logs/firmware",
                get(instance_routes::firmware_log_ws),
            )
            .route("/instance/{uuid}/janus", get(instance_routes::janus_ws))
            .layer(middleware::from_fn_with_state(
                Arc::clone(&state),
                intercept_request,
            ))
            .with_state(Arc::clone(&state));

        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        Self {
            base_url,
            state,
            handle,
            auto_advance: Mutex::new(None),
        }
    }

    /// Return the base URL of the stand-in (`http://127.0.0.1:<port>`).
    pub fn base_url(&self) -> String {
        self.base_url.clone()
    }

    /// Return the made-up bearer token that the stand-in accepts.
    pub fn token(&self) -> &str {
        DEFAULT_TOKEN
    }

    /// Start an embedded TURN stand-in and enable `/instance/{uuid}/janus` on this stand-in.
    ///
    /// Running device records then report the TURN URLs, credentials, and Janus settings.
    pub async fn enable_media(&self, config: MediaStandInConfig) -> MediaStandInHandle {
        let turn = Arc::new(TurnStandIn::start(config.turn).await);
        let info = MediaInfo {
            turn_udp_url: turn.udp_url(),
            turn_tls_url: turn.tls_url(),
            turn_username: turn.username().to_owned(),
            turn_password: turn.password().to_owned(),
            janus_token: DEFAULT_JANUS_TOKEN.to_owned(),
            janus_pin: DEFAULT_JANUS_PIN.to_owned(),
            janus_id: DEFAULT_JANUS_ID,
        };
        let janus = JanusState::new(JanusStandInConfig {
            api_secret: info.janus_token.clone(),
            pin: Some(info.janus_pin.clone()),
            mountpoint: info.janus_id,
            bearer: DEFAULT_TOKEN.to_owned(),
            clip: config.clip,
            speed: config.speed,
            repeat: config.repeat,
            rtx: config.rtx,
        });
        let handle = MediaStandInHandle {
            turn: Arc::clone(&turn),
            janus: Arc::clone(&janus),
        };
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.media = Some(MediaSlot {
            info,
            _turn: turn,
            janus,
        });
        handle
    }

    /// Accept another bearer token in `Authorization` and `X-Authorization`.
    pub fn accept_token(&self, token: &str) {
        let mut guard = self.state.lock().expect("stand-in lock");
        if !guard
            .accepted_tokens
            .iter()
            .any(|existing| existing == token)
        {
            guard.accepted_tokens.push(token.to_owned());
        }
    }

    /// Return the made-up user UUID of `GET /api/v1/user/me`.
    pub fn user_id(&self) -> String {
        DEFAULT_USER_ID.to_owned()
    }

    /// Add a device with a base snapshot and a live snapshot.
    ///
    /// The initial status is `shutdown`.
    pub fn add_device(&self, name: &str, device_type: &str) -> i64 {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.add_device(name, device_type, None, None)
    }

    /// Move a `pending` device to `running`, or a device in stop to `shutdown`.
    ///
    /// Returns the new status string.
    pub fn advance(&self, device_id: i64) -> String {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.advance(device_id)
    }

    /// End the active run of a device as if `max_runtime` reached its limit.
    ///
    /// A device with no active run does not change.
    pub fn end_run(&self, device_id: i64) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.end_run(device_id);
    }

    /// Put a run of a different user on the device with status `running`.
    pub fn start_foreign_run(&self, device_id: i64, creator_id: &str, creator_username: &str) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.start_foreign_run(device_id, creator_id, creator_username);
    }

    /// Return the current status string of a device.
    pub fn device_status(&self, device_id: i64) -> String {
        let guard = self.state.lock().expect("stand-in lock");
        guard
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .expect("device exists")
            .status
            .clone()
    }

    /// Add a ready named snapshot to a device and return its ID.
    pub fn add_snapshot(&self, device_id: i64, name: &str) -> i64 {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard
            .add_snapshot(device_id, name.to_owned(), None, None, None)
            .expect("device exists")
            .id
    }

    /// Set the `ready` flag of a snapshot on a device.
    pub fn set_snapshot_ready(&self, device_id: i64, snapshot_id: i64, ready: bool) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.set_snapshot_ready(device_id, snapshot_id, ready);
    }

    /// Send the current device JSON with this exact `state_version` to each state socket.
    pub fn push_state(&self, device_id: i64, state_version: i64) {
        let guard = self.state.lock().expect("stand-in lock");
        guard.push_state(device_id, state_version);
    }

    /// Close each state WebSocket of a device with code 1000.
    pub fn close_state_sockets(&self, device_id: i64) {
        let guard = self.state.lock().expect("stand-in lock");
        guard.close_state_sockets(device_id);
    }

    /// Close each open console port WebSocket of a device with code 1000.
    pub fn close_port_sockets(&self, device_id: i64) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.close_port_sockets(device_id);
    }

    /// Send a binary log line to each firmware log WebSocket of a device.
    pub fn push_firmware_log(&self, device_id: i64, line: &str) {
        let guard = self.state.lock().expect("stand-in lock");
        guard.push_firmware_log(device_id, line);
    }

    /// Send one binary frame to each open socket of `port` on a device.
    pub fn push_port_data(&self, device_id: i64, port: u16, bytes: &[u8]) {
        let guard = self.state.lock().expect("stand-in lock");
        guard.push_port_data(device_id, port, bytes);
    }

    /// Set whether `readyz` and `input/ready` report ready for a device instance.
    pub fn set_instance_ready(&self, device_id: i64, ready: bool) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.set_instance_ready(device_id, ready);
    }

    /// Set whether ECP requests return `403` for a device instance.
    pub fn set_ecp_refused(&self, device_id: i64, refused: bool) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.set_ecp_refused(device_id, refused);
    }

    /// Set whether `GET query/apps` returns `403` while other ECP routes stay permitted.
    pub fn set_ecp_limited(&self, device_id: i64, limited: bool) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.set_ecp_limited(device_id, limited);
    }

    /// Set whether the running device JSON omits the Janus media fields for a device.
    pub fn set_media_fields_absent(&self, device_id: i64, absent: bool) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.set_media_fields_absent(device_id, absent);
    }

    /// Override `janus_websocket_url` in the running device JSON for a device.
    pub fn set_janus_websocket_url(&self, device_id: i64, url: Option<String>) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.set_janus_websocket_url(device_id, url);
    }

    /// Return the recorded `(kind, raw_segment)` key events of a device.
    pub fn keys(&self, device_id: i64) -> Vec<(String, String)> {
        let guard = self.state.lock().expect("stand-in lock");
        guard.keys(device_id)
    }

    /// Return the recorded `launch/<app>` paths (with raw query when present) of a device.
    pub fn ecp_launches(&self, device_id: i64) -> Vec<String> {
        let guard = self.state.lock().expect("stand-in lock");
        guard.ecp_launches(device_id)
    }

    /// Return the active instance UUID of a device that runs, when present.
    pub fn instance_uuid(&self, device_id: i64) -> Option<String> {
        let guard = self.state.lock().expect("stand-in lock");
        guard.instance_uuid(device_id)
    }

    /// Set the developer installer password for a device.
    pub fn set_dev_password(&self, device_id: i64, password: &str) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.set_dev_password(device_id, password);
    }

    /// Set or clear the binary frame pushed to `port` after a successful sideload install.
    pub fn set_sideload_marker(&self, device_id: i64, port: u16, bytes: Option<&[u8]>) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.set_sideload_marker(device_id, port, bytes);
    }

    /// Return the IDs of all devices currently in the stand-in.
    pub fn device_ids(&self) -> Vec<i64> {
        let guard = self.state.lock().expect("stand-in lock");
        guard.device_ids()
    }

    /// Return `true` when `device_id` is `pending` or has a stop in progress.
    pub fn device_in_transition(&self, device_id: i64) -> bool {
        let guard = self.state.lock().expect("stand-in lock");
        guard.device_in_transition(device_id)
    }

    /// Move each device in a transition after `after`, and set the instance ready at `running`.
    ///
    /// Pass `None` to pause automatic transitions. One background task starts on the first call.
    pub fn set_auto_advance(&self, after: Option<Duration>) {
        let mut guard = self.auto_advance.lock().expect("auto-advance lock");
        if let Some(runner) = guard.as_ref() {
            let _ = runner.delay_tx.send(after);
            return;
        }
        let (delay_tx, delay_rx) = watch::channel(after);
        let state = Arc::clone(&self.state);
        let handle = tokio::spawn(run_auto_advance(state, delay_rx));
        *guard = Some(AutoAdvance { delay_tx, handle });
    }

    /// Hide `running_device` while a device is `pending` in all HTTP and WebSocket answers.
    pub fn set_start_run_hidden(&self, hidden: bool) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.set_start_run_hidden(hidden);
    }

    /// Move a `pending` device back to `shutdown` with no active run and broadcast state.
    pub fn fail_pending_start(&self, device_id: i64) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.fail_pending_start(device_id);
    }

    /// Enable or disable the primary guide sideload route.
    pub fn set_guide_sideload_route(&self, enabled: bool) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.guide_sideload_route = enabled;
    }

    /// Return the zip bytes of the installed developer app, when present.
    pub fn installed_app(&self, device_id: i64) -> Option<Vec<u8>> {
        let guard = self.state.lock().expect("stand-in lock");
        guard.installed_app(device_id)
    }

    /// Answer the next `times` matching requests with `status` and JSON `body`.
    pub fn fail_next(&self, method: &str, path: &str, status: u16, body: Value, times: u32) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.faults.add_fail(method, path, status, body, times);
    }

    /// Wait `delay` before the stand-in serves the next `times` matching requests.
    pub fn delay_next(&self, method: &str, path: &str, delay: Duration, times: u32) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.faults.add_delay(method, path, delay, times);
    }

    /// Answer the next `times` matching requests with `307` and `Location`.
    pub fn redirect_next(&self, method: &str, path: &str, location: &str, times: u32) {
        let mut guard = self.state.lock().expect("stand-in lock");
        guard.faults.add_redirect(method, path, location, times);
    }

    /// Return a copy of all recorded requests in arrival order.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        let guard = self.state.lock().expect("stand-in lock");
        guard.requests.clone()
    }

    /// Return the number of recorded requests that match `method` and `path`.
    pub fn request_count(&self, method: &str, path: &str) -> usize {
        let guard = self.state.lock().expect("stand-in lock");
        guard
            .requests
            .iter()
            .filter(|req| req.method.eq_ignore_ascii_case(method) && req.path == path)
            .count()
    }
}

impl Drop for RceStandIn {
    fn drop(&mut self) {
        self.handle.abort();
        if let Ok(mut guard) = self.auto_advance.lock()
            && let Some(runner) = guard.take()
        {
            runner.handle.abort();
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.media = None;
        }
    }
}

async fn run_auto_advance(
    state: Arc<Mutex<StandInState>>,
    mut delay_rx: watch::Receiver<Option<Duration>>,
) {
    let mut seen: BTreeMap<i64, Instant> = BTreeMap::new();
    loop {
        let Some(delay) = *delay_rx.borrow_and_update() else {
            seen.clear();
            if delay_rx.changed().await.is_err() {
                break;
            }
            continue;
        };

        let now = Instant::now();
        {
            let Ok(mut guard) = state.lock() else {
                break;
            };
            let ids = guard.device_ids();
            for id in ids {
                if guard.device_in_transition(id) {
                    let started = *seen.entry(id).or_insert(now);
                    if now.saturating_duration_since(started) >= delay {
                        let status = guard.advance(id);
                        if status == "running" {
                            guard.set_instance_ready(id, true);
                        }
                        seen.remove(&id);
                    }
                } else {
                    seen.remove(&id);
                }
            }
        }

        let poll = (delay / 4).clamp(AUTO_ADVANCE_MIN_POLL, AUTO_ADVANCE_MAX_POLL);
        tokio::select! {
            () = tokio::time::sleep(poll) => {}
            changed = delay_rx.changed() => {
                if changed.is_err() {
                    break;
                }
            }
        }
    }
}

async fn intercept_request(
    State(state): State<Arc<Mutex<StandInState>>>,
    req: Request,
    next: Next,
) -> Response {
    let (parts, body) = req.into_parts();
    let method = parts.method.as_str().to_owned();
    let path = parts.uri.path().to_owned();
    let query = parts.uri.query().map(str::to_owned);
    let authorization = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let x_authorization = parts
        .headers
        .get("x-authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    let bytes = to_bytes(body, MAX_BODY_BYTES).await.unwrap_or_default();

    let (delay, outcome) = {
        let mut guard = state.lock().expect("stand-in lock");
        guard.requests.push(RecordedRequest {
            method: method.clone(),
            path: path.clone(),
            query,
            authorization: authorization.clone(),
            x_authorization: x_authorization.clone(),
            body: bytes.to_vec(),
        });
        guard.faults.take(&method, &path)
    };

    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }

    if let Some(outcome) = outcome {
        return match outcome {
            FaultOutcome::Fail { status, body } => {
                let code =
                    StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                (code, Json(body)).into_response()
            }
            FaultOutcome::Redirect { location } => {
                let mut resp = StatusCode::TEMPORARY_REDIRECT.into_response();
                if let Ok(value) = HeaderValue::from_str(&location) {
                    resp.headers_mut().insert(header::LOCATION, value);
                }
                resp
            }
        };
    }

    let is_janus = path.starts_with("/instance/") && path.ends_with("/janus");
    let skip_auth = is_janus && state.lock().expect("stand-in lock").media.is_some();
    if !skip_auth {
        let is_sideload = path.starts_with("/instance/")
            && (path.ends_with("/api/v0/ports/80/http/plugin_install")
                || path.ends_with("/sideload/plugin_install"));
        let provided_auth = if is_sideload {
            x_authorization.as_deref()
        } else {
            authorization.as_deref()
        };
        let authorized = {
            let guard = state.lock().expect("stand-in lock");
            guard.accepts_bearer(provided_auth)
        };
        if !authorized {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "detail": "Not authenticated" })),
            )
                .into_response();
        }
    }

    let rebuilt = Request::from_parts(parts, Body::from(bytes));
    next.run(rebuilt).await
}
