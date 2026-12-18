//! Client for the RCE Instance API (readiness, keys, ECP, and developer combo).

use std::fmt;
use std::sync::Arc;

use bytes::Bytes;
use reqwest::Response;
use reqwest::header;
use url::Url;

use crate::error::Api;
use crate::record::Recorder;
use crate::sideload::{SideloadAction, run_sideload};
use crate::transport::{Retry, Transport, decode_json};
use crate::ws::{self, ConsolePort, PortStream};
use crate::{Error, ErrorKind, InputReady, Key, Result, Secret, SideloadReport, SideloadRoutes};

const ECP_REFUSED_MESSAGE: &str = "The device refused ECP access. Turn on developer mode and set \"Control by mobile apps\" to Enabled or Permissive.";

/// An HTTP answer from an ECP route on port 8060.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcpResponse {
    /// The HTTP status code.
    pub status: u16,
    /// The `Content-Type` header value, when present and valid UTF-8.
    pub content_type: Option<String>,
    /// The raw response body bytes.
    pub body: Bytes,
}

/// Client for the RCE Instance API of one active device instance.
#[derive(Clone)]
pub struct InstanceClient {
    transport: Arc<Transport>,
    base: Url,
    sideload_routes: SideloadRoutes,
}

impl fmt::Debug for InstanceClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstanceClient")
            .field("base", &self.base.as_str())
            .finish()
    }
}

impl InstanceClient {
    pub(crate) fn new(transport: Arc<Transport>, base: Url) -> Self {
        Self {
            transport,
            base,
            sideload_routes: SideloadRoutes::default(),
        }
    }

    /// Return the Janus WebSocket URL of this instance.
    ///
    /// This changes `https` to `wss` (or `http` to `ws`) and appends `/janus`
    /// to the base path.
    pub fn janus_url(&self) -> Url {
        janus_url_for(&self.base)
    }

    /// Override the developer installer routes (risk R6).
    pub fn with_sideload_routes(mut self, routes: SideloadRoutes) -> Self {
        self.sideload_routes = routes;
        self
    }

    /// Install a zip archive as the developer app for user `rokudev`.
    pub async fn sideload_install(
        &self,
        zip: Bytes,
        dev_password: &Secret,
    ) -> Result<SideloadReport> {
        run_sideload(
            &self.transport,
            &self.base,
            &self.sideload_routes,
            SideloadAction::Install(zip),
            dev_password,
        )
        .await
    }

    /// Delete the developer app for user `rokudev`.
    pub async fn sideload_delete(&self, dev_password: &Secret) -> Result<SideloadReport> {
        run_sideload(
            &self.transport,
            &self.base,
            &self.sideload_routes,
            SideloadAction::Delete,
            dev_password,
        )
        .await
    }

    /// Open the WebSocket bridge to a device TCP port (`GET .../api/v0/ports/{port}`).
    pub async fn console(&self, port: ConsolePort) -> Result<PortStream> {
        let url = self.instance_url(&format!("/api/v0/ports/{}", port.get()))?;
        let stream = ws::connect(&self.transport, Api::Instance, url).await?;
        Ok(PortStream::new(stream))
    }

    /// Open the firmware log WebSocket (`GET .../api/v0/device-logs/firmware?from_start=<bool>`).
    pub async fn firmware_log(&self, from_start: bool) -> Result<PortStream> {
        let url = self.instance_url(&format!(
            "/api/v0/device-logs/firmware?from_start={from_start}"
        ))?;
        let stream = ws::connect(&self.transport, Api::Instance, url).await?;
        Ok(PortStream::new(stream))
    }

    /// Return the base URL of this instance.
    pub fn base_url(&self) -> &Url {
        &self.base
    }

    /// Check instance readiness (`GET /api/v0/utils/readyz`).
    ///
    /// Returns `true` for 2xx, and `false` for 5xx or a gateway 404. This request does not retry.
    pub async fn readyz(&self) -> Result<bool> {
        let url = self.instance_url("/api/v0/utils/readyz")?;
        match self
            .transport
            .send(
                Api::Instance,
                || self.transport.client().get(url.clone()),
                Retry::Never,
            )
            .await
        {
            Ok(resp) => {
                self.transport
                    .record_response(Api::Instance, "GET", &url, resp)
                    .await;
                Ok(true)
            }
            Err(err) if is_not_ready(&err) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Check input readiness (`GET /api/v0/input/ready`).
    ///
    /// Returns the `ready` field, or `false` for 5xx or a gateway 404. This request does not retry.
    pub async fn input_ready(&self) -> Result<bool> {
        let url = self.instance_url("/api/v0/input/ready")?;
        match self
            .transport
            .send(
                Api::Instance,
                || self.transport.client().get(url.clone()),
                Retry::Never,
            )
            .await
        {
            Ok(resp) => {
                let parsed: InputReady =
                    decode_json(resp, self.transport.recorder(), Api::Instance, "GET", &url)
                        .await?;
                Ok(parsed.ready)
            }
            Err(err) if is_not_ready(&err) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Send a key press (`POST /api/v0/input/keypress/{segment}`).
    ///
    /// This request does not retry.
    pub async fn key_press(&self, key: &Key) -> Result<()> {
        self.send_key("keypress", key).await
    }

    /// Send a key down event (`POST /api/v0/input/keydown/{segment}`).
    ///
    /// This request does not retry.
    pub async fn key_down(&self, key: &Key) -> Result<()> {
        self.send_key("keydown", key).await
    }

    /// Send a key up event (`POST /api/v0/input/keyup/{segment}`).
    ///
    /// This request does not retry.
    pub async fn key_up(&self, key: &Key) -> Result<()> {
        self.send_key("keyup", key).await
    }

    /// Send an ECP `GET` request (`GET /api/v0/ports/8060/http/{path}`).
    ///
    /// Retries once on a 5xx answer or a timeout.
    pub async fn ecp_get(&self, path: &str) -> Result<EcpResponse> {
        let url = self.ecp_url(path)?;
        let resp = self
            .transport
            .send(
                Api::Instance,
                || self.transport.client().get(url.clone()),
                Retry::OnceForRead,
            )
            .await
            .map_err(map_ecp_error)?;
        read_ecp_response(resp, self.transport.recorder(), "GET", &url).await
    }

    /// Send an ECP `POST` request (`POST /api/v0/ports/8060/http/{path}`).
    ///
    /// This request does not retry.
    pub async fn ecp_post(&self, path: &str, body: Option<Bytes>) -> Result<EcpResponse> {
        let url = self.ecp_url(path)?;
        let resp = self
            .transport
            .send(
                Api::Instance,
                || {
                    let req = self.transport.client().post(url.clone());
                    if let Some(ref bytes) = body {
                        req.body(bytes.clone())
                    } else {
                        req
                    }
                },
                Retry::Never,
            )
            .await
            .map_err(map_ecp_error)?;
        read_ecp_response(resp, self.transport.recorder(), "POST", &url).await
    }

    /// Send the developer settings key combo (`POST /api/v0/xi/developer-settings-combo`).
    ///
    /// Opens the developer settings screen only.
    pub async fn developer_settings_combo(&self) -> Result<()> {
        let url = self.instance_url("/api/v0/xi/developer-settings-combo")?;
        let resp = self
            .transport
            .send(
                Api::Instance,
                || self.transport.client().post(url.clone()),
                Retry::Never,
            )
            .await?;
        self.transport
            .record_response(Api::Instance, "POST", &url, resp)
            .await;
        Ok(())
    }

    async fn send_key(&self, kind: &str, key: &Key) -> Result<()> {
        let segment = key.path_segment();
        let url = self.instance_url(&format!("/api/v0/input/{kind}/{segment}"))?;
        let resp = self
            .transport
            .send(
                Api::Instance,
                || self.transport.client().post(url.clone()),
                Retry::Never,
            )
            .await?;
        self.transport
            .record_response(Api::Instance, "POST", &url, resp)
            .await;
        Ok(())
    }

    fn instance_url(&self, suffix: &str) -> Result<Url> {
        let joined = format!("{}{suffix}", self.base.as_str().trim_end_matches('/'));
        Url::parse(&joined).map_err(|err| {
            Error::new(
                ErrorKind::Protocol,
                format!("Invalid Instance API URL: {err}"),
            )
            .with_source(err)
        })
    }

    fn ecp_url(&self, path: &str) -> Result<Url> {
        let trimmed = path.strip_prefix('/').unwrap_or(path);
        if trimmed.is_empty()
            || trimmed.contains('#')
            || trimmed.chars().any(|c| c.is_control() || c == ' ')
        {
            return Err(Error::new(
                ErrorKind::Invalid,
                "The ECP path is empty or contains an invalid character.",
            ));
        }
        let path_only = trimmed.split('?').next().unwrap_or(trimmed);
        if path_only.is_empty() || path_only.split('/').any(|seg| seg == "..") {
            return Err(Error::new(ErrorKind::Invalid, "The ECP path is not valid."));
        }
        self.instance_url(&format!("/api/v0/ports/8060/http/{trimmed}"))
    }
}

fn is_not_ready(err: &Error) -> bool {
    match err.status() {
        Some(500..=599) => true,
        Some(404) if err.kind() == ErrorKind::Unavailable => true,
        _ => false,
    }
}

fn map_ecp_error(err: Error) -> Error {
    if err.kind() == ErrorKind::DeviceRefused && err.status() == Some(403) {
        let mut mapped = Error::new(ErrorKind::DeviceRefused, ECP_REFUSED_MESSAGE).with_status(403);
        if let Some(code) = err.api_code() {
            mapped = mapped.with_api_code(code);
        }
        mapped
    } else {
        err
    }
}

async fn read_ecp_response(
    response: Response,
    recorder: Option<&Recorder>,
    method: &str,
    url: &Url,
) -> Result<EcpResponse> {
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = response.bytes().await.map_err(|err| {
        let base = Error::new(ErrorKind::Unavailable, "Failed to read the ECP answer.");
        if err.is_timeout() {
            base.with_timeout().with_source(err)
        } else {
            base.with_source(err)
        }
    })?;
    if let Some(recorder) = recorder {
        recorder.record(
            Api::Instance,
            method,
            url,
            status,
            content_type.as_deref(),
            &body,
        );
    }
    Ok(EcpResponse {
        status,
        content_type,
        body,
    })
}

fn janus_url_for(base: &Url) -> Url {
    let mut url = base.clone();
    match base.scheme() {
        "https" => {
            let _ = url.set_scheme("wss");
        }
        "http" => {
            let _ = url.set_scheme("ws");
        }
        _ => {}
    }
    let trimmed = url.path().trim_end_matches('/').to_owned();
    url.set_path(&format!("{trimmed}/janus"));
    url.set_query(None);
    url.set_fragment(None);
    url
}

#[cfg(test)]
mod tests {
    use url::Url;

    use super::{InstanceClient, janus_url_for};
    use crate::transport::Transport;
    use crate::{Endpoints, Secret};

    #[test]
    fn janus_url_rewrites_scheme_and_trailing_slash() {
        let cases = [
            (
                "https://device.rce.roku.com/instance/abc",
                "wss://device.rce.roku.com/instance/abc/janus",
            ),
            (
                "https://device.rce.roku.com/instance/abc/",
                "wss://device.rce.roku.com/instance/abc/janus",
            ),
            (
                "http://127.0.0.1:8080/instance/abc",
                "ws://127.0.0.1:8080/instance/abc/janus",
            ),
            (
                "http://127.0.0.1:8080/instance/abc/",
                "ws://127.0.0.1:8080/instance/abc/janus",
            ),
            ("http://127.0.0.1:8080/", "ws://127.0.0.1:8080/janus"),
            (
                "https://device.rce.roku.com",
                "wss://device.rce.roku.com/janus",
            ),
        ];
        for (input, expected) in cases {
            let base = Url::parse(input).expect("base URL");
            assert_eq!(janus_url_for(&base).as_str(), expected, "input: {input}");
        }

        let base = Url::parse("http://127.0.0.1:8080/instance/abc/").unwrap();
        let transport = std::sync::Arc::new(
            Transport::new(
                Secret::new("tok"),
                Endpoints::test_server(Url::parse("http://127.0.0.1:8080").unwrap()),
                std::time::Duration::from_secs(5),
                std::time::Duration::from_secs(5),
                std::time::Duration::from_millis(10),
                None,
            )
            .expect("transport"),
        );
        let client = InstanceClient::new(transport, base);
        assert_eq!(
            client.janus_url().as_str(),
            "ws://127.0.0.1:8080/instance/abc/janus"
        );
    }
}
