//! WebSocket connector and the device state stream.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::{HeaderValue, header};
use tokio_tungstenite::tungstenite::protocol::Message;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
};
use url::Url;

use crate::error::{Api, error_from_status};
use crate::record::Recorder;
use crate::transport::Transport;
use crate::{Device, DeviceStateMessage, DeviceStatus, Error, ErrorKind, Result};

/// A connected WebSocket stream over plain TCP or TLS.
pub(crate) type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Open a WebSocket to an `http` or `https` URL with `Authorization: Bearer <token>`.
pub(crate) async fn connect(transport: &Transport, api: Api, http_url: Url) -> Result<WsStream> {
    if !transport.endpoints().is_permitted(&http_url) {
        return Err(Error::new(
            ErrorKind::UntrustedHost,
            "The WebSocket URL does not match a permitted endpoint origin.",
        ));
    }

    let ws_scheme = match http_url.scheme() {
        "http" => "ws",
        "https" => "wss",
        _ => {
            return Err(Error::new(
                ErrorKind::UntrustedHost,
                "The WebSocket URL scheme is not permitted.",
            ));
        }
    };

    let mut ws_url = http_url.clone();
    ws_url.set_scheme(ws_scheme).map_err(|()| {
        Error::new(
            ErrorKind::Protocol,
            "Failed to change the WebSocket URL scheme.",
        )
    })?;

    let mut request = ws_url.as_str().into_client_request().map_err(|err| {
        Error::new(
            ErrorKind::Protocol,
            "Failed to build the WebSocket request.",
        )
        .with_source(err)
    })?;

    let mut auth = HeaderValue::from_str(&format!("Bearer {}", transport.token().expose()))
        .map_err(|_| {
            Error::new(
                ErrorKind::Auth,
                "The token contains a character that is not permitted in an HTTP header.",
            )
        })?;
    auth.set_sensitive(true);
    request.headers_mut().insert(header::AUTHORIZATION, auth);

    let connector = Connector::Rustls(transport.tls_config());
    let outcome = tokio::time::timeout(
        transport.timeout(),
        connect_async_tls_with_config(request, None, false, Some(connector)),
    )
    .await;

    match outcome {
        Err(_) => Err(
            Error::new(ErrorKind::Unavailable, "The WebSocket handshake timed out.").with_timeout(),
        ),
        Ok(Ok((stream, _))) => Ok(stream),
        Ok(Err(WsError::Http(response))) => {
            let status = response.status();
            let code = status.as_u16();
            if status.is_redirection() {
                return Err(ws_redirect_error(&http_url, &response));
            }
            let body = response.body().as_deref().unwrap_or(&[]);
            let has_upstream = response
                .headers()
                .contains_key("x-envoy-upstream-service-time");
            let gateway_404 = api == Api::Instance && code == 404 && !has_upstream;
            Err(error_from_status(api, code, gateway_404, body))
        }
        Ok(Err(err)) => Err(
            Error::new(ErrorKind::Unavailable, "The WebSocket connection failed.").with_source(err),
        ),
    }
}

fn ws_redirect_error(
    http_url: &Url,
    response: &tokio_tungstenite::tungstenite::http::Response<Option<Vec<u8>>>,
) -> Error {
    let status = response.status().as_u16();
    if let Some(location) = response
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        && let Ok(target) = http_url.join(location)
        && (!target.origin().is_tuple() || target.origin() != http_url.origin())
    {
        return Error::new(
            ErrorKind::UntrustedHost,
            "The server sent a redirect to a host that is not permitted.",
        )
        .with_status(status);
    }
    Error::new(
        ErrorKind::Protocol,
        "The server sent a redirect during the WebSocket handshake.",
    )
    .with_status(status)
}

/// Stream of device state updates from `GET /api/v1/devices/{id}/ws`.
pub struct DeviceStateStream {
    stream: WsStream,
    recorder: Option<Arc<Recorder>>,
    url: Url,
    last_version: Option<i64>,
    closed: bool,
}

impl fmt::Debug for DeviceStateStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceStateStream")
            .field("last_version", &self.last_version)
            .field("closed", &self.closed)
            .finish()
    }
}

impl DeviceStateStream {
    pub(crate) fn new(stream: WsStream, recorder: Option<Arc<Recorder>>, url: Url) -> Self {
        Self {
            stream,
            recorder,
            url,
            last_version: None,
            closed: false,
        }
    }

    /// Return the next state message with a strictly higher `state_version`.
    ///
    /// Returns `None` when the server closed the socket.
    /// A close frame with code 1008 returns `Some(Err(Auth))` once, then `None`.
    pub async fn next(&mut self) -> Option<Result<DeviceStateMessage>> {
        if self.closed {
            return None;
        }
        loop {
            match self.stream.next().await {
                None => {
                    self.closed = true;
                    return None;
                }
                Some(Ok(Message::Text(text))) => {
                    if let Some(recorder) = &self.recorder {
                        recorder.record(Api::Core, "WS", &self.url, 101, None, text.as_bytes());
                    }
                    let parsed =
                        serde_json::from_str::<DeviceStateMessage>(text.as_str()).map_err(|err| {
                            Error::new(
                                ErrorKind::Protocol,
                                format!("Failed to decode the state message: {err}"),
                            )
                            .with_source(err)
                        });
                    match parsed {
                        Err(err) => return Some(Err(err)),
                        Ok(msg) => {
                            if self.last_version.is_some_and(|v| msg.state_version <= v) {
                                continue;
                            }
                            self.last_version = Some(msg.state_version);
                            return Some(Ok(msg));
                        }
                    }
                }
                Some(Ok(Message::Binary(bytes))) => {
                    let parsed =
                        serde_json::from_slice::<DeviceStateMessage>(&bytes).map_err(|err| {
                            Error::new(
                                ErrorKind::Protocol,
                                format!("Failed to decode the state message: {err}"),
                            )
                            .with_source(err)
                        });
                    match parsed {
                        Err(err) => return Some(Err(err)),
                        Ok(msg) => {
                            if self.last_version.is_some_and(|v| msg.state_version <= v) {
                                continue;
                            }
                            self.last_version = Some(msg.state_version);
                            return Some(Ok(msg));
                        }
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                Some(Ok(Message::Close(frame))) => {
                    self.closed = true;
                    if frame.as_ref().is_some_and(|f| f.code == CloseCode::Policy) {
                        return Some(Err(Error::new(
                            ErrorKind::Auth,
                            "The server closed the state stream with code 1008.",
                        )));
                    }
                    return None;
                }
                Some(Err(err)) => {
                    self.closed = true;
                    return Some(Err(Error::new(
                        ErrorKind::Unavailable,
                        "The WebSocket stream failed.",
                    )
                    .with_source(err)));
                }
            }
        }
    }

    /// Wait until the device status equals `status`, for `limit` at most.
    ///
    /// Returns [`ErrorKind::TimeLimit`] when `limit` expires.
    /// Returns [`ErrorKind::Unavailable`] when the socket closes first.
    /// A close with code 1008 returns [`ErrorKind::Auth`].
    pub async fn wait_for(&mut self, status: DeviceStatus, limit: Duration) -> Result<Device> {
        let result = tokio::time::timeout(limit, async {
            loop {
                match self.next().await {
                    Some(Ok(msg)) => {
                        if msg.device.status == Some(status) {
                            return Ok(msg.device);
                        }
                    }
                    Some(Err(err)) => return Err(err),
                    None => {
                        return Err(Error::new(
                            ErrorKind::Unavailable,
                            "The state stream closed before the expected status.",
                        ));
                    }
                }
            }
        })
        .await;

        match result {
            Ok(inner) => inner,
            Err(_) => Err(Error::new(
                ErrorKind::TimeLimit,
                "The wait for the device status reached its time limit.",
            )),
        }
    }

    /// Send a close frame and wait for the end of the socket, for 2 s at most.
    pub async fn close(mut self) -> Result<()> {
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            let _ = self.stream.close(None).await;
            while self.stream.next().await.is_some() {}
        })
        .await;
        Ok(())
    }
}

/// Permitted TCP port for the Instance API console bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConsolePort(u16);

impl ConsolePort {
    /// SceneGraph console port (`8080`).
    pub const SCENEGRAPH: Self = Self(8080);
    /// Debugger control port (`8081`).
    pub const DEBUGGER_CONTROL: Self = Self(8081);
    /// Debugger I/O port (`8082`).
    pub const DEBUGGER_IO: Self = Self(8082);
    /// BrightScript debug console port (`8085`).
    pub const BRIGHTSCRIPT: Self = Self(8085);
    /// Screensaver console port (`8087`).
    pub const SCREENSAVER: Self = Self(8087);
    /// TypeScript debugger port (`9999`).
    pub const TYPESCRIPT_DEBUGGER: Self = Self(9999);

    /// Validate and construct a console port.
    ///
    /// Accepts 8080, 8081, 8082, 8085, 8087, 9999, or 49152 to 65535.
    /// Returns [`ErrorKind::Invalid`] for any other port.
    pub fn new(port: u16) -> Result<Self> {
        match port {
            8080 | 8081 | 8082 | 8085 | 8087 | 9999 | 49152..=65535 => Ok(Self(port)),
            _ => Err(Error::new(
                ErrorKind::Invalid,
                format!("Console port {port} is not permitted."),
            )),
        }
    }

    /// Return the numeric TCP port value.
    pub fn get(self) -> u16 {
        self.0
    }
}

/// Binary WebSocket stream for a device TCP port bridge or the firmware log.
pub struct PortStream {
    stream: WsStream,
    closed: bool,
}

impl fmt::Debug for PortStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PortStream")
            .field("closed", &self.closed)
            .finish()
    }
}

impl PortStream {
    pub(crate) fn new(stream: WsStream) -> Self {
        Self {
            stream,
            closed: false,
        }
    }

    /// Send `data` as one binary WebSocket frame.
    pub async fn send(&mut self, data: &[u8]) -> Result<()> {
        self.stream
            .send(Message::Binary(Bytes::copy_from_slice(data)))
            .await
            .map_err(|err| {
                Error::new(
                    ErrorKind::Unavailable,
                    "Failed to send the WebSocket binary frame.",
                )
                .with_source(err)
            })
    }

    /// Return the bytes of the next binary frame.
    ///
    /// Ignores text, ping, and pong frames.
    /// Returns `None` after a close, and returns `Some(Err(..))` once for close code 1003 or 1008.
    pub async fn recv(&mut self) -> Option<Result<Bytes>> {
        if self.closed {
            return None;
        }
        loop {
            match self.stream.next().await {
                None => {
                    self.closed = true;
                    return None;
                }
                Some(Ok(Message::Binary(bytes))) => return Some(Ok(bytes)),
                Some(Ok(
                    Message::Text(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_),
                )) => {}
                Some(Ok(Message::Close(frame))) => {
                    self.closed = true;
                    match frame.as_ref().map(|f| f.code) {
                        Some(CloseCode::Unsupported) => {
                            return Some(Err(Error::new(
                                ErrorKind::Protocol,
                                "the bridge accepts binary frames only",
                            )));
                        }
                        Some(CloseCode::Policy) => {
                            return Some(Err(Error::new(
                                ErrorKind::Auth,
                                "The server closed the port stream with code 1008.",
                            )));
                        }
                        _ => return None,
                    }
                }
                Some(Err(err)) => {
                    self.closed = true;
                    return Some(Err(Error::new(
                        ErrorKind::Unavailable,
                        "The WebSocket stream failed.",
                    )
                    .with_source(err)));
                }
            }
        }
    }

    /// Send a close frame and wait for the end of the socket, for 2 s at most.
    pub async fn close(mut self) -> Result<()> {
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            let _ = self.stream.close(None).await;
            while self.stream.next().await.is_some() {}
        })
        .await;
        Ok(())
    }
}
