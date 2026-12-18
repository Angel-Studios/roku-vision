//! Session MCP tools that call a local session host through `rv_api::ApiClient`.

use std::time::Duration;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{ErrorData, tool, tool_router};
use rv_api::{
    ApiClient, CloseRequest, HEALTH_LIMIT, InstanceDir, LiveInstance, WaitKind, WaitRequest,
};
use rv_engine::{
    AppView, CloseOutcome, DEFAULT_STABLE_QUIET, DEFAULT_STABLE_THRESHOLD, Error, ErrorKind,
    KeysOutcome, MAX_TEXT_CHARS, RunClassView, ScreenshotView, SessionState, SessionView,
    StateName, TextOutcome, WaitOutcome,
};
use serde::Serialize;
use tokio::time::{Instant, sleep};

use crate::hosts::{HostInfo, StartedHost, select_host};
use crate::launch::{LaunchSpec, spawn_host};
use crate::params::{
    AppLaunchParams, CloseStopParam, DEFAULT_WAIT_TIMEOUT_MS, EcpQueryParams, LogsReadParams,
    MAX_WAIT_TIMEOUT_MS, MIN_WAIT_TIMEOUT_MS, PressParams, ScreenshotParams, SessionCloseParams,
    SessionDeviceParams, SessionOpenParams, SideloadActionParam, SideloadParams, TypeTextParams,
    WaitStableParams,
};
use crate::result::{error_result, still_outcome, tool_outcome, usage_error};
use crate::server::McpServer;
use crate::warn;

const MIN_KEYS: usize = 1;
const MAX_KEYS: usize = 50;
const MIN_LOGS_LIMIT: usize = 1;
const MAX_LOGS_LIMIT: usize = 10_000;
const MIN_OPEN_TIMEOUT_SECS: u64 = 10;
const MAX_OPEN_TIMEOUT_SECS: u64 = 900;
const MIN_MAX_RUNTIME_MINUTES: u32 = 1;
const MAX_MAX_RUNTIME_MINUTES: u32 = 1440;
const SPAWN_POLL_INTERVAL: Duration = Duration::from_millis(200);
const CLOSE_POLL_INTERVAL: Duration = Duration::from_millis(250);
const CLOSE_WAIT_LIMIT: Duration = Duration::from_secs(30);

#[derive(Serialize)]
struct SessionOpenOutput {
    host: HostInfo,
    session: SessionView,
    reused: bool,
    notices: Vec<String>,
}

#[derive(Serialize)]
struct SessionStatusOutput {
    host: HostInfo,
    session: SessionView,
}

#[derive(Serialize)]
struct SessionCloseOutput {
    outcome: CloseOutcome,
    host_ended: bool,
}

#[derive(Serialize)]
struct ScreenshotOutput {
    still: ScreenshotView,
}

#[derive(Serialize)]
struct WaitStableOutput {
    stable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    wait: Option<WaitOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    still: Option<ScreenshotView>,
}

#[derive(Serialize)]
struct PressOutput {
    outcome: KeysOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    stable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wait: Option<WaitOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    still: Option<ScreenshotView>,
}

#[derive(Serialize)]
struct TypeTextOutput {
    outcome: TextOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    stable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wait: Option<WaitOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    still: Option<ScreenshotView>,
}

#[derive(Serialize)]
struct AppsListOutput {
    apps: Vec<AppView>,
}

fn max_delay_ms() -> u64 {
    u64::try_from(rv_engine::time::MAX_DELAY.as_millis()).unwrap_or(u64::MAX)
}

fn check_delay_ms(delay_ms: u64) -> Option<Result<CallToolResult, ErrorData>> {
    let max = max_delay_ms();
    if delay_ms > max {
        Some(usage_error(format!("delay_ms must be between 0 and {max}")))
    } else {
        None
    }
}

fn build_stable_wait(
    quiet_ms: Option<u64>,
    threshold: Option<f64>,
    timeout_ms: Option<u64>,
) -> rv_engine::Result<WaitRequest> {
    let quiet =
        quiet_ms.unwrap_or_else(|| u64::try_from(DEFAULT_STABLE_QUIET.as_millis()).unwrap_or(1000));
    if let Some(value) = threshold
        && (!value.is_finite() || !(0.0..=1.0).contains(&value))
    {
        return Err(Error::new(
            ErrorKind::Usage,
            "threshold must be between 0 and 1",
        ));
    }
    let timeout = timeout_ms.unwrap_or(DEFAULT_WAIT_TIMEOUT_MS);
    if !(MIN_WAIT_TIMEOUT_MS..=MAX_WAIT_TIMEOUT_MS).contains(&timeout) {
        return Err(Error::new(
            ErrorKind::Usage,
            format!("timeout_ms must be between {MIN_WAIT_TIMEOUT_MS} and {MAX_WAIT_TIMEOUT_MS}"),
        ));
    }
    Ok(WaitRequest {
        kind: WaitKind::Stable,
        state: None,
        quiet_ms: Some(quiet),
        threshold,
        timeout_ms: Some(timeout),
    })
}

async fn wait_stable_outcome(
    client: &ApiClient,
    request: &WaitRequest,
) -> rv_engine::Result<(bool, Option<WaitOutcome>)> {
    match client.wait(request).await {
        Ok(outcome) => Ok((true, Some(outcome))),
        Err(err) if err.kind() == ErrorKind::TimeLimit => Ok((false, None)),
        Err(err) => Err(err),
    }
}

async fn wait_host_ended(client: &ApiClient) -> bool {
    let deadline = Instant::now() + CLOSE_WAIT_LIMIT;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let probe = deadline.saturating_duration_since(now).min(HEALTH_LIMIT);
        if client.health(probe).await.is_err() {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        sleep(CLOSE_POLL_INTERVAL.min(deadline.saturating_duration_since(now))).await;
    }
}

impl McpServer {
    pub(crate) async fn select_host(
        &self,
        device: Option<&str>,
    ) -> rv_engine::Result<LiveInstance> {
        let opts = self.options();
        let dir = InstanceDir::new(&opts.state_dir);
        select_host(&dir, &opts.profile, device).await
    }
}

fn open_timeout_error(pid: u32, timeout_secs: u64) -> Error {
    Error::new(
        ErrorKind::TimeLimit,
        format!(
            "the session host (process {pid}) did not become ready in {timeout_secs} s; it still runs; call session_status, or session_close to stop it"
        ),
    )
}

#[tool_router(router = session_router, vis = "pub(crate)")]
impl McpServer {
    #[tool(
        name = "session_open",
        title = "Open session",
        description = "Open or reuse a session host for a device and wait until it is ready.",
        annotations(
            title = "Open session",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn session_open(
        &self,
        Parameters(params): Parameters<SessionOpenParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if !(MIN_OPEN_TIMEOUT_SECS..=MAX_OPEN_TIMEOUT_SECS).contains(&params.timeout_secs) {
            return usage_error(format!(
                "timeout_secs must be between {MIN_OPEN_TIMEOUT_SECS} and {MAX_OPEN_TIMEOUT_SECS}"
            ));
        }
        if let Some(minutes) = params.max_runtime_minutes
            && !(MIN_MAX_RUNTIME_MINUTES..=MAX_MAX_RUNTIME_MINUTES).contains(&minutes)
        {
            return usage_error(format!(
                "max_runtime_minutes must be between {MIN_MAX_RUNTIME_MINUTES} and {MAX_MAX_RUNTIME_MINUTES}"
            ));
        }
        let outcome = async {
            let _guard = self.open_lock().lock().await;
            let timeout_secs = params.timeout_secs;
            let has_start_option = params.snapshot.is_some()
                || params.firmware.is_some()
                || params.max_runtime_minutes.is_some()
                || params.allow_base
                || params.attach_only
                || params.keep_running
                || params.show_window
                || params.no_video;

            match self.select_host(Some(&params.device)).await {
                Ok(live) => {
                    let mut session = live.client.session().await?;
                    if session.class == Some(RunClassView::Foreign) && !params.allow_foreign {
                        return Err(Error::new(
                            ErrorKind::Refused,
                            format!(
                                "the session host of the device '{}' holds a run of a different user; give allow_foreign: true to use it",
                                live.file.device_name
                            ),
                        ));
                    }
                    if session.state != SessionState::Ready {
                        let wait_req = WaitRequest {
                            kind: WaitKind::State,
                            state: Some(StateName::Ready),
                            quiet_ms: None,
                            threshold: None,
                            timeout_ms: Some(timeout_secs.saturating_mul(1000)),
                        };
                        live.client.wait(&wait_req).await?;
                        session = live.client.session().await?;
                    }
                    let started = self.is_started_pid(live.file.pid).await;
                    let host = HostInfo::from_file(&live.file, Some(&session), started);
                    let mut notices = Vec::new();
                    if has_start_option {
                        notices.push(String::from(
                            "a session host already runs for the device; the start options have no effect",
                        ));
                    }
                    Ok(SessionOpenOutput {
                        host,
                        session,
                        reused: true,
                        notices,
                    })
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    let opts = self.options();
                    if params.show_window && !opts.launcher.window_available {
                        return Err(Error::new(
                            ErrorKind::Usage,
                            "this build has no window; call session_open with no show_window",
                        ));
                    }
                    let spec = LaunchSpec {
                        device: params.device,
                        snapshot: params.snapshot,
                        firmware: params.firmware,
                        max_runtime_minutes: params.max_runtime_minutes,
                        allow_base: params.allow_base,
                        allow_foreign: params.allow_foreign,
                        allow_protected: params.allow_protected,
                        attach_only: params.attach_only,
                        keep_running: params.keep_running,
                        show_window: params.show_window,
                        no_video: params.no_video,
                    };
                    let mut child = spawn_host(&opts.launcher, &spec).await?;
                    let pid = child.pid();
                    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
                    let dir = InstanceDir::new(&opts.state_dir);
                    let found = loop {
                        if let Some(status) = child.try_exit() {
                            return Err(child.failure(status).await);
                        }
                        let (live, notices) = rv_api::live_instances(&dir, &opts.profile).await?;
                        for notice in notices {
                            warn(&notice.message);
                        }
                        if let Some(inst) = live.into_iter().find(|inst| inst.file.pid == pid) {
                            break inst;
                        }
                        let now = Instant::now();
                        if now >= deadline {
                            self.add_started(StartedHost {
                                device_id: None,
                                pid,
                                window: params.show_window,
                                client: None,
                                child,
                            })
                            .await;
                            return Err(open_timeout_error(pid, timeout_secs));
                        }
                        sleep(SPAWN_POLL_INTERVAL.min(deadline.saturating_duration_since(now)))
                            .await;
                    };
                    self.add_started(StartedHost {
                        device_id: Some(found.file.device_id),
                        pid,
                        window: params.show_window,
                        client: Some(found.client.clone()),
                        child,
                    })
                    .await;
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if !remaining.is_zero() {
                        let remaining_ms = u64::try_from(remaining.as_millis()).unwrap_or(1).max(1);
                        let wait_req = WaitRequest {
                            kind: WaitKind::State,
                            state: Some(StateName::Ready),
                            quiet_ms: None,
                            threshold: None,
                            timeout_ms: Some(remaining_ms),
                        };
                        if let Err(err) = found.client.wait(&wait_req).await {
                            if err.kind() == ErrorKind::TimeLimit {
                                return Err(open_timeout_error(pid, timeout_secs));
                            }
                            return Err(err);
                        }
                    }
                    let session = found.client.session().await?;
                    if session.state != SessionState::Ready {
                        return Err(open_timeout_error(pid, timeout_secs));
                    }
                    let host = HostInfo::from_file(&found.file, Some(&session), true);
                    Ok(SessionOpenOutput {
                        host,
                        session,
                        reused: false,
                        notices: Vec::new(),
                    })
                }
                Err(err) => Err(err),
            }
        }
        .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "session_status",
        title = "Session status",
        description = "Read the host and session status. A session host must run (call session_open first). Omit device when one host runs.",
        annotations(
            title = "Session status",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn session_status(
        &self,
        Parameters(params): Parameters<SessionDeviceParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let outcome = async {
            let live = self.select_host(params.device.as_deref()).await?;
            let session = live.client.session().await?;
            let started = self.is_started_pid(live.file.pid).await;
            let host = HostInfo::from_file(&live.file, Some(&session), started);
            Ok(SessionStatusOutput { host, session })
        }
        .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "session_close",
        title = "Close session",
        description = "Close a session and wait up to 30 s for the host to stop. A session host must run (call session_open first). Omit device when one host runs.",
        annotations(
            title = "Close session",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn session_close(
        &self,
        Parameters(params): Parameters<SessionCloseParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if params.force && params.stop != CloseStopParam::Stop {
            return usage_error("force: true requires stop: \"stop\"");
        }
        let outcome = async {
            let live = self.select_host(params.device.as_deref()).await?;
            let request = CloseRequest {
                stop: params.stop.into(),
                force: params.force,
            };
            let close_outcome = live.client.close(&request).await?;
            let host_ended = match self.take_started_pid(live.file.pid).await {
                Some(mut entry) => entry.child.wait(CLOSE_WAIT_LIMIT).await,
                None => wait_host_ended(&live.client).await,
            };
            Ok(SessionCloseOutput {
                outcome: close_outcome,
                host_ended,
            })
        }
        .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "screenshot",
        title = "Take screenshot",
        description = "Capture a still from the live video stream. A session host must run (call session_open first). Omit device when one host runs.",
        annotations(
            title = "Take screenshot",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn screenshot(
        &self,
        Parameters(params): Parameters<ScreenshotParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let query = match params.still_params().into_query() {
            Ok(query) => query,
            Err(err) => return Ok(error_result(&err)),
        };
        let outcome = async {
            let live = self.select_host(params.device.as_deref()).await?;
            live.client.screenshot(&query).await
        }
        .await;
        match outcome {
            Ok((view, bytes)) => {
                let output = ScreenshotOutput {
                    still: view.clone(),
                };
                still_outcome(&output, &view, &bytes)
            }
            Err(err) => Ok(error_result(&err)),
        }
    }

    #[tool(
        name = "wait_stable",
        title = "Wait for stable picture",
        description = "Wait until the picture stays stable, with an optional still. A time limit gives stable: false and no error. A session host must run (call session_open first). Omit device when one host runs.",
        annotations(
            title = "Wait for stable picture",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn wait_stable(
        &self,
        Parameters(params): Parameters<WaitStableParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let threshold = params.threshold.or(Some(DEFAULT_STABLE_THRESHOLD));
        let wait_request = match build_stable_wait(params.quiet_ms, threshold, params.timeout_ms) {
            Ok(req) => req,
            Err(err) => return Ok(error_result(&err)),
        };
        let still_query = if params.still {
            match params.still_params().into_query() {
                Ok(query) => Some(query),
                Err(err) => return Ok(error_result(&err)),
            }
        } else {
            None
        };
        let outcome = async {
            let live = self.select_host(params.device.as_deref()).await?;
            let (stable, wait) = wait_stable_outcome(&live.client, &wait_request).await?;
            let capture = match still_query {
                Some(ref query) => Some(live.client.screenshot(query).await?),
                None => None,
            };
            Ok((stable, wait, capture))
        }
        .await;
        match outcome {
            Ok((stable, wait, Some((view, bytes)))) => {
                let output = WaitStableOutput {
                    stable,
                    wait,
                    still: Some(view.clone()),
                };
                still_outcome(&output, &view, &bytes)
            }
            Ok((stable, wait, None)) => tool_outcome(Ok(WaitStableOutput {
                stable,
                wait,
                still: None,
            })),
            Err(err) => Ok(error_result(&err)),
        }
    }

    #[tool(
        name = "press",
        title = "Press keys",
        description = "Press one or more remote keys in order, optionally followed by a stable wait and a still. A session host must run (call session_open first). Omit device when one host runs.",
        annotations(
            title = "Press keys",
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn press(
        &self,
        Parameters(params): Parameters<PressParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if !(MIN_KEYS..=MAX_KEYS).contains(&params.keys.len()) {
            return usage_error(format!(
                "keys must contain between {MIN_KEYS} and {MAX_KEYS} items"
            ));
        }
        if let Some(err) = check_delay_ms(params.delay_ms) {
            return err;
        }
        let mut parsed = Vec::with_capacity(params.keys.len());
        for raw in &params.keys {
            match rv_engine::parse_key(raw) {
                Ok(key) => parsed.push(key),
                Err(err) => return Ok(error_result(&err)),
            }
        }
        let after_still = if params.still {
            let wait_req = match build_stable_wait(params.quiet_ms, None, params.timeout_ms) {
                Ok(req) => req,
                Err(err) => return Ok(error_result(&err)),
            };
            let query = match params.still_params().into_query() {
                Ok(query) => query,
                Err(err) => return Ok(error_result(&err)),
            };
            Some((wait_req, query))
        } else {
            None
        };
        let delay = Duration::from_millis(params.delay_ms);
        let outcome = async {
            let live = self.select_host(params.device.as_deref()).await?;
            let keys_outcome = live.client.press(&parsed, delay).await?;
            match after_still {
                Some((ref wait_req, ref query)) => {
                    let (stable, wait) = wait_stable_outcome(&live.client, wait_req).await?;
                    let capture = live.client.screenshot(query).await?;
                    Ok((keys_outcome, Some((stable, wait, capture))))
                }
                None => Ok((keys_outcome, None)),
            }
        }
        .await;
        match outcome {
            Ok((keys_outcome, Some((stable, wait, (view, bytes))))) => {
                let output = PressOutput {
                    outcome: keys_outcome,
                    stable: Some(stable),
                    wait,
                    still: Some(view.clone()),
                };
                still_outcome(&output, &view, &bytes)
            }
            Ok((keys_outcome, None)) => tool_outcome(Ok(PressOutput {
                outcome: keys_outcome,
                stable: None,
                wait: None,
                still: None,
            })),
            Err(err) => Ok(error_result(&err)),
        }
    }

    #[tool(
        name = "type_text",
        title = "Type text",
        description = "Send literal text to the device as key presses, optionally followed by a stable wait and a still. A session host must run (call session_open first). Omit device when one host runs.",
        annotations(
            title = "Type text",
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn type_text(
        &self,
        Parameters(params): Parameters<TypeTextParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let count = params.text.chars().count();
        if !(1..=MAX_TEXT_CHARS).contains(&count) {
            return usage_error(format!(
                "text must contain between 1 and {MAX_TEXT_CHARS} characters"
            ));
        }
        if let Some(err) = check_delay_ms(params.delay_ms) {
            return err;
        }
        let after_still = if params.still {
            let wait_req = match build_stable_wait(params.quiet_ms, None, params.timeout_ms) {
                Ok(req) => req,
                Err(err) => return Ok(error_result(&err)),
            };
            let query = match params.still_params().into_query() {
                Ok(query) => query,
                Err(err) => return Ok(error_result(&err)),
            };
            Some((wait_req, query))
        } else {
            None
        };
        let delay = Duration::from_millis(params.delay_ms);
        let outcome = async {
            let live = self.select_host(params.device.as_deref()).await?;
            let text_outcome = live.client.text(&params.text, delay).await?;
            match after_still {
                Some((ref wait_req, ref query)) => {
                    let (stable, wait) = wait_stable_outcome(&live.client, wait_req).await?;
                    let capture = live.client.screenshot(query).await?;
                    Ok((text_outcome, Some((stable, wait, capture))))
                }
                None => Ok((text_outcome, None)),
            }
        }
        .await;
        match outcome {
            Ok((text_outcome, Some((stable, wait, (view, bytes))))) => {
                let output = TypeTextOutput {
                    outcome: text_outcome,
                    stable: Some(stable),
                    wait,
                    still: Some(view.clone()),
                };
                still_outcome(&output, &view, &bytes)
            }
            Ok((text_outcome, None)) => tool_outcome(Ok(TypeTextOutput {
                outcome: text_outcome,
                stable: None,
                wait: None,
                still: None,
            })),
            Err(err) => Ok(error_result(&err)),
        }
    }

    #[tool(
        name = "apps_list",
        title = "List apps",
        description = "List the installed apps on the device. A session host must run (call session_open first). Omit device when one host runs.",
        annotations(
            title = "List apps",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn apps_list(
        &self,
        Parameters(params): Parameters<SessionDeviceParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let outcome = async {
            let live = self.select_host(params.device.as_deref()).await?;
            let apps = live.client.apps().await?;
            Ok(AppsListOutput { apps })
        }
        .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "active_app",
        title = "Active app",
        description = "Read the active app on the device. A session host must run (call session_open first). Omit device when one host runs.",
        annotations(
            title = "Active app",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn active_app(
        &self,
        Parameters(params): Parameters<SessionDeviceParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let outcome = async {
            let live = self.select_host(params.device.as_deref()).await?;
            live.client.active_app().await
        }
        .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "app_launch",
        title = "Launch app",
        description = "Launch an app on the device with optional parameters. A session host must run (call session_open first). Omit device when one host runs.",
        annotations(
            title = "Launch app",
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn app_launch(
        &self,
        Parameters(params): Parameters<AppLaunchParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let pairs: Vec<(String, String)> = params.params.into_iter().collect();
        let outcome = async {
            let live = self.select_host(params.device.as_deref()).await?;
            live.client.launch(&params.app, &pairs).await
        }
        .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "ecp_query",
        title = "ECP query",
        description = "Send a read-only ECP GET request to the device. A session host must run (call session_open first). Omit device when one host runs.",
        annotations(
            title = "ECP query",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn ecp_query(
        &self,
        Parameters(params): Parameters<EcpQueryParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let outcome = async {
            let live = self.select_host(params.device.as_deref()).await?;
            live.client.ecp_get(&params.path).await
        }
        .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "sideload",
        title = "Sideload channel",
        description = "Install a ZIP channel archive or delete the sideloaded channel. A session host must run (call session_open first). Omit device when one host runs.",
        annotations(
            title = "Sideload channel",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn sideload(
        &self,
        Parameters(params): Parameters<SideloadParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let archive = match params.action {
            SideloadActionParam::Install => {
                let Some(path) = params.archive_path else {
                    return usage_error("give archive_path for install");
                };
                match rv_engine::read_archive(&path) {
                    Ok(bytes) => Some(bytes),
                    Err(err) => return Ok(error_result(&err)),
                }
            }
            SideloadActionParam::Delete => {
                if params.archive_path.is_some() {
                    return usage_error("do not give archive_path for delete");
                }
                None
            }
        };
        let password = self.options().dev_password.as_ref();
        let outcome = async {
            let live = self.select_host(params.device.as_deref()).await?;
            match archive {
                Some(bytes) => live.client.sideload_install(&bytes, password).await,
                None => live.client.sideload_delete(password).await,
            }
        }
        .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "logs_read",
        title = "Read logs",
        description = "Read buffered lines from a device log source. A session host must run (call session_open first). Omit device when one host runs.",
        annotations(
            title = "Read logs",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn logs_read(
        &self,
        Parameters(params): Parameters<LogsReadParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if !(MIN_LOGS_LIMIT..=MAX_LOGS_LIMIT).contains(&params.limit) {
            return usage_error(format!(
                "limit must be between {MIN_LOGS_LIMIT} and {MAX_LOGS_LIMIT}"
            ));
        }
        let source = params.source.into();
        let after = Some(params.after.unwrap_or(0));
        let limit = params.limit;
        let outcome = async {
            let live = self.select_host(params.device.as_deref()).await?;
            live.client.logs(source, after, limit).await
        }
        .await;
        tool_outcome(outcome)
    }
}
