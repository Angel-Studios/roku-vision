//! Session route handlers for status, close, input, apps, ECP, and logs.

use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{Uri, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use rv_engine::time::MAX_DELAY;
use rv_engine::{
    ActiveAppView, AppView, CloseOptions, CloseOutcome, DEFAULT_JPEG_QUALITY, DEFAULT_STABLE_QUIET,
    DEFAULT_STABLE_THRESHOLD, EcpView, Error, ErrorKind, LaunchOutcome, LogPage, LogSource,
    MIN_STILL_WIDTH, RemoteKey, Secret, SessionView, SideloadView, StillArea, StillFormat,
    StillOptions, StopChoice, TextOutcome, WaitFor, WaitOutcome, check_archive, parse_key,
};
use serde::Deserialize;

use crate::error::{ApiBytes, ApiError, ApiJson, ApiQuery};
use crate::server::ApiState;
use crate::types::{
    AreaField, CloseRequest, KeysAction, KeysRequest, KeysResponse, LaunchRequest,
    SideloadDeleteRequest, SideloadRequest, StillForm, StillJson, StillQuery, StopField,
    TextRequest, WaitKind, WaitRequest,
};

const ECP_PREFIX: &str = "/v1/session/ecp/";
const DEFAULT_LOG_LIMIT: usize = 1000;
const MAX_LOG_LIMIT: usize = 10_000;
const DEFAULT_WAIT_TIMEOUT_MS: u64 = 30_000;
const MAX_WAIT_TIMEOUT_MS: u64 = 600_000;
const NO_DEV_PASSWORD_MESSAGE: &str = "no developer password: give dev_password, or start the host with --dev-password-file or RCE_DEV_PASSWORD";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LogsQuery {
    after: Option<u64>,
    limit: Option<usize>,
}

pub(crate) async fn status(State(state): State<ApiState>) -> Json<SessionView> {
    Json(state.session.status())
}

pub(crate) async fn close(
    State(state): State<ApiState>,
    ApiJson(req): ApiJson<CloseRequest>,
) -> Result<Json<CloseOutcome>, ApiError> {
    let stop = match req.stop {
        StopField::Default => {
            if req.force {
                return Err(usage("force is permitted only when stop is 'stop'"));
            }
            StopChoice::Default
        }
        StopField::Keep => {
            if req.force {
                return Err(usage("force is permitted only when stop is 'stop'"));
            }
            StopChoice::Keep
        }
        StopField::Stop => StopChoice::Stop { force: req.force },
    };
    let outcome = state.session.close(CloseOptions { stop }).await?;
    Ok(Json(outcome))
}

pub(crate) async fn keys(
    State(state): State<ApiState>,
    ApiJson(req): ApiJson<KeysRequest>,
) -> Result<Json<KeysResponse>, ApiError> {
    let delay = parse_delay_ms(req.delay_ms)?;
    if req.action != KeysAction::Press && req.delay_ms > 0 {
        return Err(usage("delay_ms is permitted only when action is 'press'"));
    }
    let parsed: Vec<RemoteKey> = req
        .keys
        .iter()
        .map(|name| parse_key(name))
        .collect::<rv_engine::Result<Vec<_>>>()?;

    let outcomes = match req.action {
        KeysAction::Press => {
            if parsed.is_empty() {
                return Err(usage("press requires at least one key"));
            }
            vec![state.session.press(&parsed, delay).await?]
        }
        KeysAction::Down => {
            if parsed.len() != 1 {
                return Err(usage("down requires exactly one key"));
            }
            vec![state.session.key_down(&parsed[0]).await?]
        }
        KeysAction::Up => {
            if parsed.len() != 1 {
                return Err(usage("up requires exactly one key"));
            }
            vec![state.session.key_up(&parsed[0]).await?]
        }
        KeysAction::Release => {
            if !parsed.is_empty() {
                return Err(usage("release accepts no keys"));
            }
            state.session.release_keys().await?
        }
    };
    Ok(Json(KeysResponse { outcomes }))
}

pub(crate) async fn text(
    State(state): State<ApiState>,
    ApiJson(req): ApiJson<TextRequest>,
) -> Result<Json<TextOutcome>, ApiError> {
    let delay = parse_delay_ms(req.delay_ms)?;
    let outcome = state.session.text(&req.text, delay).await?;
    Ok(Json(outcome))
}

pub(crate) async fn screenshot(
    State(state): State<ApiState>,
    ApiQuery(query): ApiQuery<StillQuery>,
) -> Result<Response, ApiError> {
    let format = query.format.unwrap_or(StillFormat::Png);
    if format == StillFormat::Png && query.quality.is_some() {
        return Err(usage("quality is permitted only when format is 'jpeg'"));
    }
    let quality = query.quality.unwrap_or(DEFAULT_JPEG_QUALITY);
    if !(1..=100).contains(&quality) {
        return Err(usage("quality must be between 1 and 100"));
    }
    if let Some(width) = query.width
        && width < MIN_STILL_WIDTH
    {
        return Err(usage(format!(
            "width must be at least {MIN_STILL_WIDTH}; got {width}"
        )));
    }
    let area = match query.area.unwrap_or_default() {
        AreaField::Active => StillArea::Active,
        AreaField::Full => StillArea::Full,
    };
    let options = StillOptions {
        format,
        quality,
        area,
        width: query.width,
    };
    let rendered = state.session.still(options).await?;
    match query.form.unwrap_or_default() {
        StillForm::Image => {
            let content_type = match format {
                StillFormat::Png => "image/png",
                StillFormat::Jpeg => "image/jpeg",
            };
            Ok(([(header::CONTENT_TYPE, content_type)], rendered.bytes).into_response())
        }
        StillForm::Json => {
            let image_base64 = BASE64_STANDARD.encode(&rendered.bytes);
            Ok(Json(StillJson {
                still: rendered.view,
                image_base64,
            })
            .into_response())
        }
    }
}

pub(crate) async fn wait(
    State(state): State<ApiState>,
    ApiJson(req): ApiJson<WaitRequest>,
) -> Result<Json<WaitOutcome>, ApiError> {
    let timeout_ms = req.timeout_ms.unwrap_or(DEFAULT_WAIT_TIMEOUT_MS);
    if !(1..=MAX_WAIT_TIMEOUT_MS).contains(&timeout_ms) {
        return Err(usage(format!(
            "timeout_ms must be between 1 and {MAX_WAIT_TIMEOUT_MS}; got {timeout_ms}"
        )));
    }
    let has_stable_opts = req.quiet_ms.is_some() || req.threshold.is_some();
    let what = match req.kind {
        WaitKind::State => {
            if has_stable_opts {
                return Err(usage("quiet_ms and threshold apply only to 'stable'"));
            }
            let Some(name) = req.state else {
                return Err(usage("state is required when for is 'state'"));
            };
            WaitFor::State(name)
        }
        WaitKind::End => {
            if req.state.is_some() {
                return Err(usage("state is permitted only when for is 'state'"));
            }
            if has_stable_opts {
                return Err(usage("quiet_ms and threshold apply only to 'stable'"));
            }
            WaitFor::End
        }
        WaitKind::VideoLive => {
            if req.state.is_some() {
                return Err(usage("state is permitted only when for is 'state'"));
            }
            if has_stable_opts {
                return Err(usage("quiet_ms and threshold apply only to 'stable'"));
            }
            WaitFor::VideoLive
        }
        WaitKind::Stable => {
            if req.state.is_some() {
                return Err(usage("state is permitted only when for is 'state'"));
            }
            let quiet = req
                .quiet_ms
                .map_or(DEFAULT_STABLE_QUIET, Duration::from_millis);
            let threshold = req.threshold.unwrap_or(DEFAULT_STABLE_THRESHOLD);
            if !threshold.is_finite() || !(0.0..=1.0).contains(&threshold) {
                return Err(usage("threshold must be between 0 and 1"));
            }
            WaitFor::Stable { quiet, threshold }
        }
    };
    let outcome = state
        .session
        .wait(what, Some(Duration::from_millis(timeout_ms)))
        .await?;
    Ok(Json(outcome))
}

pub(crate) async fn sideload_install(
    State(state): State<ApiState>,
    ApiJson(req): ApiJson<SideloadRequest>,
) -> Result<Json<SideloadView>, ApiError> {
    let archive = BASE64_STANDARD
        .decode(&req.archive_base64)
        .map_err(|err| usage(format!("archive_base64 is not valid base64: {err}")))?;
    check_archive(&archive)?;
    let password = resolve_password(req.dev_password, state.dev_password.as_ref())?;
    let view = state.session.sideload_install(archive, &password).await?;
    Ok(Json(view))
}

pub(crate) async fn sideload_delete(
    State(state): State<ApiState>,
    ApiBytes(bytes): ApiBytes,
) -> Result<Json<SideloadView>, ApiError> {
    let request_password = if bytes.is_empty() {
        None
    } else {
        let parsed: SideloadDeleteRequest = serde_json::from_slice(&bytes)
            .map_err(|err| usage(format!("invalid JSON body: {err}")))?;
        parsed.dev_password
    };
    let password = resolve_password(request_password, state.dev_password.as_ref())?;
    let view = state.session.sideload_delete(&password).await?;
    Ok(Json(view))
}

fn resolve_password(request: Option<String>, host: Option<&Secret>) -> Result<Secret, ApiError> {
    if let Some(password) = request
        && !password.is_empty()
    {
        return Ok(Secret::new(password));
    }
    if let Some(password) = host
        && !password.is_empty()
    {
        return Ok(password.clone());
    }
    Err(usage(NO_DEV_PASSWORD_MESSAGE))
}

pub(crate) async fn apps(State(state): State<ApiState>) -> Result<Json<Vec<AppView>>, ApiError> {
    Ok(Json(state.session.apps().await?))
}

pub(crate) async fn active_app(
    State(state): State<ApiState>,
) -> Result<Json<ActiveAppView>, ApiError> {
    Ok(Json(state.session.active_app().await?))
}

pub(crate) async fn launch(
    State(state): State<ApiState>,
    ApiJson(req): ApiJson<LaunchRequest>,
) -> Result<Json<LaunchOutcome>, ApiError> {
    let params: Vec<(String, String)> = req.params.into_iter().collect();
    Ok(Json(state.session.launch(&req.app, &params).await?))
}

pub(crate) async fn ecp_get(
    State(state): State<ApiState>,
    uri: Uri,
) -> Result<Json<EcpView>, ApiError> {
    let path = ecp_path_from_uri(&uri)?;
    Ok(Json(state.session.ecp_get(&path).await?))
}

pub(crate) async fn ecp_post(
    State(state): State<ApiState>,
    uri: Uri,
    ApiBytes(bytes): ApiBytes,
) -> Result<Json<EcpView>, ApiError> {
    let path = ecp_path_from_uri(&uri)?;
    let body = if bytes.is_empty() {
        None
    } else {
        Some(bytes.to_vec())
    };
    Ok(Json(state.session.ecp_post(&path, body).await?))
}

pub(crate) async fn logs(
    State(state): State<ApiState>,
    Path(source_name): Path<String>,
    ApiQuery(query): ApiQuery<LogsQuery>,
) -> Result<Json<LogPage>, ApiError> {
    let source = LogSource::from_name(&source_name)
        .ok_or_else(|| usage(format!("unknown log source '{source_name}'")))?;
    let limit = query.limit.unwrap_or(DEFAULT_LOG_LIMIT);
    if limit > MAX_LOG_LIMIT {
        return Err(usage(format!(
            "limit must be at most {MAX_LOG_LIMIT}; got {limit}"
        )));
    }
    Ok(Json(state.session.logs(source, query.after, limit)?))
}

fn parse_delay_ms(delay_ms: u64) -> Result<Duration, ApiError> {
    let delay = Duration::from_millis(delay_ms);
    if delay > MAX_DELAY {
        return Err(usage(format!(
            "delay_ms must be at most {}; got {delay_ms}",
            MAX_DELAY.as_millis()
        )));
    }
    Ok(delay)
}

fn ecp_path_from_uri(uri: &Uri) -> Result<String, ApiError> {
    let tail = uri
        .path()
        .strip_prefix(ECP_PREFIX)
        .ok_or_else(|| usage("the ECP path is not valid"))?;
    match uri.query() {
        Some(query) => Ok(format!("{tail}?{query}")),
        None => Ok(tail.to_owned()),
    }
}

fn usage(message: impl Into<String>) -> ApiError {
    ApiError(Error::new(ErrorKind::Usage, message))
}
