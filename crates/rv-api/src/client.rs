//! Typed HTTP client for the local session host API.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use rv_engine::{
    ActiveAppView, AppView, CloseOutcome, EcpView, Error, ErrorKind, KeysOutcome, LaunchOutcome,
    LogPage, LogSource, RemoteKey, Result, ScreenshotView, Secret, SessionView, SideloadView,
    StillFormat, TextOutcome, WaitOutcome,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::ErrorEnvelope;
use crate::instance::InstanceFile;
use crate::sse::EventStream;
use crate::token::ApiToken;
use crate::types::{
    AreaField, CloseRequest, HealthView, KeysAction, KeysRequest, KeysResponse, LaunchRequest,
    SideloadDeleteRequest, SideloadRequest, StillJson, StillQuery, TextRequest, WaitRequest,
};

const CONNECT_LIMIT: Duration = Duration::from_secs(2);
const DEFAULT_LIMIT: Duration = Duration::from_secs(30);
const DEFAULT_WAIT_TIMEOUT_MS: u64 = 30_000;
const WAIT_LIMIT_MARGIN: Duration = Duration::from_secs(10);
const CLOSE_LIMIT: Duration = Duration::from_secs(120);
const SIDELOAD_INSTALL_LIMIT: Duration = Duration::from_secs(180);
const SCREENSHOT_LIMIT: Duration = Duration::from_secs(60);

/// Typed client for one local session host API.
#[derive(Clone)]
pub struct ApiClient {
    base_url: String,
    token: ApiToken,
    http: reqwest::Client,
}

impl fmt::Debug for ApiClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiClient")
            .field("url", &self.base_url)
            .finish()
    }
}

impl ApiClient {
    /// Create a client for `api_url` with `no_proxy`, no redirects, and a 2 s connect limit.
    pub fn new(api_url: &str, token: ApiToken) -> Result<Self> {
        let base_url = api_url.trim_end_matches('/').to_owned();
        reqwest::Url::parse(&base_url).map_err(|err| {
            Error::new(
                ErrorKind::Usage,
                format!("invalid session host URL '{api_url}': {err}"),
            )
        })?;
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_LIMIT)
            .build()
            .map_err(|err| {
                Error::new(
                    ErrorKind::Failed,
                    format!("cannot build the HTTP client: {err}"),
                )
            })?;
        Ok(Self {
            base_url,
            token,
            http,
        })
    }

    /// Create a client from an [`InstanceFile`].
    pub fn from_instance(file: &InstanceFile) -> Result<Self> {
        Self::new(&file.api_url, file.token.clone())
    }

    /// Return the base URL of the session host.
    pub fn url(&self) -> &str {
        &self.base_url
    }

    /// Call `GET /v1/health` with `limit` and no bearer token.
    pub async fn health(&self, limit: Duration) -> Result<HealthView> {
        let url = format!("{}/v1/health", self.base_url);
        let resp = self
            .http
            .get(&url)
            .timeout(limit)
            .send()
            .await
            .map_err(|err| self.map_transport(&err))?;
        self.decode_json(resp).await
    }

    /// Call `GET /v1/session`.
    pub async fn session(&self) -> Result<SessionView> {
        self.get_json("/v1/session", DEFAULT_LIMIT).await
    }

    /// Call `POST /v1/session/close` with a 120 s limit.
    pub async fn close(&self, request: &CloseRequest) -> Result<CloseOutcome> {
        self.post_json("/v1/session/close", request, CLOSE_LIMIT)
            .await
    }

    /// Call `POST /v1/session/keys`.
    pub async fn keys(&self, request: &KeysRequest) -> Result<KeysResponse> {
        self.post_json("/v1/session/keys", request, DEFAULT_LIMIT)
            .await
    }

    /// Send one or more remote key presses and return the single outcome.
    pub async fn press(&self, keys: &[RemoteKey], delay: Duration) -> Result<KeysOutcome> {
        let request = KeysRequest {
            action: KeysAction::Press,
            keys: keys.iter().map(ToString::to_string).collect(),
            delay_ms: duration_millis_u64(delay),
        };
        single_outcome(self.keys(&request).await?)
    }

    /// Send a single `key_down` event.
    pub async fn key_down(&self, key: &RemoteKey) -> Result<KeysOutcome> {
        let request = KeysRequest {
            action: KeysAction::Down,
            keys: vec![key.to_string()],
            delay_ms: 0,
        };
        single_outcome(self.keys(&request).await?)
    }

    /// Send a single `key_up` event.
    pub async fn key_up(&self, key: &RemoteKey) -> Result<KeysOutcome> {
        let request = KeysRequest {
            action: KeysAction::Up,
            keys: vec![key.to_string()],
            delay_ms: 0,
        };
        single_outcome(self.keys(&request).await?)
    }

    /// Call `POST /v1/session/text`.
    pub async fn text(&self, text: &str, delay: Duration) -> Result<TextOutcome> {
        let request = TextRequest {
            text: text.to_owned(),
            delay_ms: duration_millis_u64(delay),
        };
        self.post_json("/v1/session/text", &request, DEFAULT_LIMIT)
            .await
    }

    /// Call `GET /v1/session/screenshot` with `form=json` and decode the image bytes.
    pub async fn screenshot(&self, query: &StillQuery) -> Result<(ScreenshotView, Vec<u8>)> {
        let mut url = reqwest::Url::parse(&format!("{}/v1/session/screenshot", self.base_url))
            .map_err(|err| Error::new(ErrorKind::Usage, format!("invalid URL: {err}")))?;
        {
            let mut pairs = url.query_pairs_mut();
            if let Some(format) = query.format {
                let text = match format {
                    StillFormat::Png => "png",
                    StillFormat::Jpeg => "jpeg",
                };
                pairs.append_pair("format", text);
            }
            if let Some(quality) = query.quality {
                pairs.append_pair("quality", &quality.to_string());
            }
            if let Some(width) = query.width {
                pairs.append_pair("width", &width.to_string());
            }
            if let Some(area) = query.area {
                let text = match area {
                    AreaField::Active => "active",
                    AreaField::Full => "full",
                };
                pairs.append_pair("area", text);
            }
            pairs.append_pair("form", "json");
        }
        let resp = self
            .http
            .get(url)
            .bearer_auth(self.token.expose())
            .timeout(SCREENSHOT_LIMIT)
            .send()
            .await
            .map_err(|err| self.map_transport(&err))?;
        let body: StillJson = self.decode_json(resp).await?;
        let bytes = BASE64_STANDARD
            .decode(&body.image_base64)
            .map_err(|err| Error::new(ErrorKind::Failed, format!("invalid still base64: {err}")))?;
        Ok((body.still, bytes))
    }

    /// Call `POST /v1/session/wait` with a limit of `timeout_ms` plus 10 s.
    pub async fn wait(&self, request: &WaitRequest) -> Result<WaitOutcome> {
        let wait_ms = request.timeout_ms.unwrap_or(DEFAULT_WAIT_TIMEOUT_MS);
        let limit = Duration::from_millis(wait_ms).saturating_add(WAIT_LIMIT_MARGIN);
        self.post_json("/v1/session/wait", request, limit).await
    }

    /// Call `GET /v1/session/apps`.
    pub async fn apps(&self) -> Result<Vec<AppView>> {
        self.get_json("/v1/session/apps", DEFAULT_LIMIT).await
    }

    /// Call `GET /v1/session/active-app`.
    pub async fn active_app(&self) -> Result<ActiveAppView> {
        self.get_json("/v1/session/active-app", DEFAULT_LIMIT).await
    }

    /// Call `POST /v1/session/launch`.
    pub async fn launch(&self, app: &str, params: &[(String, String)]) -> Result<LaunchOutcome> {
        let map: BTreeMap<String, String> = params.iter().cloned().collect();
        let request = LaunchRequest {
            app: app.to_owned(),
            params: map,
        };
        self.post_json("/v1/session/launch", &request, DEFAULT_LIMIT)
            .await
    }

    /// Call `GET /v1/session/ecp/<path>` without altering `path` (except one leading `/`).
    pub async fn ecp_get(&self, path: &str) -> Result<EcpView> {
        let tail = path.strip_prefix('/').unwrap_or(path);
        let url = format!("{}/v1/session/ecp/{tail}", self.base_url);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(self.token.expose())
            .timeout(DEFAULT_LIMIT)
            .send()
            .await
            .map_err(|err| self.map_transport(&err))?;
        self.decode_json(resp).await
    }

    /// Call `POST /v1/session/ecp/<path>` with an optional raw body.
    pub async fn ecp_post(&self, path: &str, body: Option<Vec<u8>>) -> Result<EcpView> {
        let tail = path.strip_prefix('/').unwrap_or(path);
        let url = format!("{}/v1/session/ecp/{tail}", self.base_url);
        let mut req = self
            .http
            .post(&url)
            .bearer_auth(self.token.expose())
            .timeout(DEFAULT_LIMIT);
        if let Some(bytes) = body {
            req = req.body(bytes);
        }
        let resp = req.send().await.map_err(|err| self.map_transport(&err))?;
        self.decode_json(resp).await
    }

    /// Call `POST /v1/session/sideload` with a 180 s limit.
    pub async fn sideload_install(
        &self,
        archive: &[u8],
        password: Option<&Secret>,
    ) -> Result<SideloadView> {
        let request = SideloadRequest {
            archive_base64: BASE64_STANDARD.encode(archive),
            dev_password: password.map(|pw| pw.expose().to_owned()),
        };
        self.post_json("/v1/session/sideload", &request, SIDELOAD_INSTALL_LIMIT)
            .await
    }

    /// Call `DELETE /v1/session/sideload`.
    pub async fn sideload_delete(&self, password: Option<&Secret>) -> Result<SideloadView> {
        let url = format!("{}/v1/session/sideload", self.base_url);
        let mut req = self
            .http
            .delete(&url)
            .bearer_auth(self.token.expose())
            .timeout(DEFAULT_LIMIT);
        if let Some(pw) = password {
            let body = SideloadDeleteRequest {
                dev_password: Some(pw.expose().to_owned()),
            };
            req = req.json(&body);
        }
        let resp = req.send().await.map_err(|err| self.map_transport(&err))?;
        self.decode_json(resp).await
    }

    /// Call `GET /v1/session/logs/<source>`.
    pub async fn logs(
        &self,
        source: LogSource,
        after: Option<u64>,
        limit: usize,
    ) -> Result<LogPage> {
        let mut url = reqwest::Url::parse(&format!(
            "{}/v1/session/logs/{}",
            self.base_url,
            source.as_str()
        ))
        .map_err(|err| Error::new(ErrorKind::Usage, format!("invalid URL: {err}")))?;
        {
            let mut pairs = url.query_pairs_mut();
            if let Some(cursor) = after {
                pairs.append_pair("after", &cursor.to_string());
            }
            pairs.append_pair("limit", &limit.to_string());
        }
        let resp = self
            .http
            .get(url)
            .bearer_auth(self.token.expose())
            .timeout(DEFAULT_LIMIT)
            .send()
            .await
            .map_err(|err| self.map_transport(&err))?;
        self.decode_json(resp).await
    }

    /// Open `GET /v1/events` with no request time limit.
    pub async fn events(&self, logs: bool) -> Result<EventStream> {
        let url = format!("{}/v1/events?logs={logs}", self.base_url);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(self.token.expose())
            .send()
            .await
            .map_err(|err| self.map_transport(&err))?;
        let ok = self.check_status(resp).await?;
        Ok(EventStream::new(ok, self.base_url.clone()))
    }

    /// Call `GET /v1/openapi.json` and return the raw bytes.
    pub async fn openapi(&self) -> Result<Vec<u8>> {
        let url = format!("{}/v1/openapi.json", self.base_url);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(self.token.expose())
            .timeout(DEFAULT_LIMIT)
            .send()
            .await
            .map_err(|err| self.map_transport(&err))?;
        let ok = self.check_status(resp).await?;
        let bytes = ok.bytes().await.map_err(|err| self.map_transport(&err))?;
        Ok(bytes.to_vec())
    }

    async fn get_json<T: DeserializeOwned>(&self, path: &str, limit: Duration) -> Result<T> {
        let url = format!("{}{path}", self.base_url);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(self.token.expose())
            .timeout(limit)
            .send()
            .await
            .map_err(|err| self.map_transport(&err))?;
        self.decode_json(resp).await
    }

    async fn post_json<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
        limit: Duration,
    ) -> Result<T> {
        let url = format!("{}{path}", self.base_url);
        let resp = self
            .http
            .post(&url)
            .bearer_auth(self.token.expose())
            .timeout(limit)
            .json(body)
            .send()
            .await
            .map_err(|err| self.map_transport(&err))?;
        self.decode_json(resp).await
    }

    async fn decode_json<T: DeserializeOwned>(&self, resp: reqwest::Response) -> Result<T> {
        let ok = self.check_status(resp).await?;
        let bytes = ok.bytes().await.map_err(|err| self.map_transport(&err))?;
        serde_json::from_slice(&bytes).map_err(|err| {
            Error::new(
                ErrorKind::Failed,
                format!("cannot parse the response from {}: {err}", self.base_url),
            )
        })
    }

    async fn check_status(&self, resp: reqwest::Response) -> Result<reqwest::Response> {
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(|err| self.map_transport(&err))?;
        if let Ok(envelope) = serde_json::from_slice::<ErrorEnvelope>(&bytes) {
            let kind = ErrorKind::from_name(&envelope.error.kind).unwrap_or(ErrorKind::Failed);
            let mut err = Error::new(kind, envelope.error.message);
            if let Some(code) = envelope.error.api_code {
                err = err.with_api_code(code);
            }
            return Err(err);
        }
        Err(Error::new(
            ErrorKind::Failed,
            format!("the session host returned status {status}"),
        ))
    }

    fn map_transport(&self, err: &reqwest::Error) -> Error {
        // A host that runs completes the TCP connect even when it is busy, because the
        // system accepts the connection for it. Thus a connect that reaches its time limit
        // means that no host listens. On Windows, a connect to a closed local port reports
        // the refusal only after about 2 s, so it arrives as a connect timeout.
        if err.is_timeout() && !err.is_connect() {
            Error::new(
                ErrorKind::TimeLimit,
                format!("the request to {} reached its time limit", self.base_url),
            )
        } else {
            Error::new(
                ErrorKind::Unavailable,
                format!("the session host at {} does not answer", self.base_url),
            )
        }
    }
}

fn single_outcome(response: KeysResponse) -> Result<KeysOutcome> {
    response.outcomes.into_iter().next().ok_or_else(|| {
        Error::new(
            ErrorKind::Failed,
            "the session host returned no key outcome",
        )
    })
}

fn duration_millis_u64(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
