//! Janus WebSocket signaling message types, parser, and client.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use rustls::ClientConfig;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::{HeaderValue, header};
use tokio_tungstenite::tungstenite::protocol::Message as WsMessage;
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
};
use url::Url;

use crate::error::{MediaError, MediaErrorKind, Stage};
use crate::params::MediaParams;
use crate::record::{Direction, Recorder};
use crate::secret::MediaSecret;

const JANUS_SUBPROTOCOL: &str = "janus-protocol";
const STREAMING_PLUGIN: &str = "janus.plugin.streaming";
const DESTROY_TIMEOUT: Duration = Duration::from_secs(2);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// An SDP offer or answer carried in a Janus `jsep` object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Jsep {
    /// The JSEP type (for example `"offer"` or `"answer"`).
    pub kind: String,
    /// The raw SDP text.
    pub sdp: String,
}

/// One ICE candidate carried in a Janus `trickle` message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrickleCandidate {
    /// The SDP candidate line.
    pub candidate: String,
    /// The optional media stream identifier (`sdpMid`).
    pub sdp_mid: Option<String>,
    /// The optional media line index (`sdpMLineIndex`).
    pub sdp_m_line_index: Option<u32>,
}

/// A parsed incoming Janus WebSocket message.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// A `success` reply, with an optional created session or handle ID.
    Success {
        /// The matching request transaction text.
        transaction: String,
        /// The optional `data.id` field.
        id: Option<u64>,
    },
    /// An `ack` reply for an asynchronous request or keepalive.
    Ack {
        /// The matching request transaction text.
        transaction: String,
    },
    /// A Janus `error` reply.
    Error {
        /// The optional matching transaction text.
        transaction: Option<String>,
        /// The Janus error code.
        code: i64,
        /// The Janus error reason text.
        reason: String,
    },
    /// A plugin `event` message with optional plugin data and JSEP.
    Event {
        /// The optional matching transaction text.
        transaction: Option<String>,
        /// The `plugindata.data` object, when present.
        plugin: Option<Value>,
        /// The optional `jsep` offer or answer.
        jsep: Option<Jsep>,
    },
    /// A `trickle` message with one candidate or `completed: true`.
    Trickle {
        /// The candidate when `completed` is `false`.
        candidate: Option<TrickleCandidate>,
        /// `true` when Janus sent `{"completed": true}`.
        completed: bool,
    },
    /// ICE and DTLS reached the connected state (`webrtcup`).
    WebrtcUp,
    /// A `media` state notification from Janus.
    Media {
        /// The media kind (`"audio"` or `"video"`).
        kind: String,
        /// Whether Janus receives that media stream.
        receiving: bool,
    },
    /// A `slowlink` notification from Janus.
    SlowLink,
    /// A `hangup` notification with its reason text.
    Hangup {
        /// The hangup reason text.
        reason: String,
    },
    /// The plugin handle detached (`detached`).
    Detached,
    /// The Janus session timed out (`timeout`).
    Timeout,
    /// Any other Janus message type.
    Other {
        /// The raw `janus` field value.
        janus: String,
    },
}

/// An asynchronous event returned by [`JanusClient::next_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JanusEvent {
    Candidate(TrickleCandidate),
    CandidatesDone,
    WebrtcUp,
    Hangup(String),
    Ended,
}

/// Parse one incoming Janus JSON text frame.
pub fn parse_incoming(text: &str) -> Result<Incoming, MediaError> {
    let value: Value = serde_json::from_str(text).map_err(|_| {
        MediaError::new(
            MediaErrorKind::Protocol,
            Stage::Signaling,
            "Janus message is not valid JSON",
        )
    })?;
    let Some(kind) = value.get("janus").and_then(Value::as_str) else {
        return Err(MediaError::new(
            MediaErrorKind::Protocol,
            Stage::Signaling,
            "Janus message has no janus type",
        ));
    };

    let opt_tx = value
        .get("transaction")
        .and_then(Value::as_str)
        .map(str::to_owned);

    match kind {
        "success" => {
            let Some(transaction) = opt_tx else {
                return Err(protocol_err("Janus success has no transaction"));
            };
            let id = value
                .get("data")
                .and_then(|data| data.get("id"))
                .and_then(Value::as_u64);
            Ok(Incoming::Success { transaction, id })
        }
        "ack" => {
            let Some(transaction) = opt_tx else {
                return Err(protocol_err("Janus ack has no transaction"));
            };
            Ok(Incoming::Ack { transaction })
        }
        "error" => {
            let Some(error) = value.get("error").and_then(Value::as_object) else {
                return Err(protocol_err("Janus error has no error object"));
            };
            let Some(code) = error.get("code").and_then(Value::as_i64) else {
                return Err(protocol_err("Janus error has no code"));
            };
            let reason = error
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            Ok(Incoming::Error {
                transaction: opt_tx,
                code,
                reason,
            })
        }
        "event" => {
            let plugin = value
                .get("plugindata")
                .and_then(|data| data.get("data"))
                .cloned();
            let jsep = match value.get("jsep") {
                None | Some(Value::Null) => None,
                Some(raw) => {
                    let Some(obj) = raw.as_object() else {
                        return Err(protocol_err("Janus jsep is not an object"));
                    };
                    let Some(jsep_kind) = obj.get("type").and_then(Value::as_str) else {
                        return Err(protocol_err("Janus jsep has no type"));
                    };
                    let Some(sdp) = obj.get("sdp").and_then(Value::as_str) else {
                        return Err(protocol_err("Janus jsep has no sdp"));
                    };
                    Some(Jsep {
                        kind: jsep_kind.to_owned(),
                        sdp: sdp.to_owned(),
                    })
                }
            };
            Ok(Incoming::Event {
                transaction: opt_tx,
                plugin,
                jsep,
            })
        }
        "trickle" => {
            let Some(obj) = value.get("candidate").and_then(Value::as_object) else {
                return Ok(Incoming::Trickle {
                    candidate: None,
                    completed: false,
                });
            };
            if obj.get("completed").and_then(Value::as_bool) == Some(true) {
                return Ok(Incoming::Trickle {
                    candidate: None,
                    completed: true,
                });
            }
            let candidate = obj.get("candidate").and_then(Value::as_str).map(|line| {
                let sdp_mid = obj.get("sdpMid").and_then(Value::as_str).map(str::to_owned);
                let sdp_m_line_index = obj
                    .get("sdpMLineIndex")
                    .and_then(Value::as_u64)
                    .and_then(|index| u32::try_from(index).ok());
                TrickleCandidate {
                    candidate: line.to_owned(),
                    sdp_mid,
                    sdp_m_line_index,
                }
            });
            Ok(Incoming::Trickle {
                candidate,
                completed: false,
            })
        }
        "webrtcup" => Ok(Incoming::WebrtcUp),
        "media" => Ok(Incoming::Media {
            kind: value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            receiving: value
                .get("receiving")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }),
        "slowlink" => Ok(Incoming::SlowLink),
        "hangup" => Ok(Incoming::Hangup {
            reason: value
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        }),
        "detached" => Ok(Incoming::Detached),
        "timeout" => Ok(Incoming::Timeout),
        other => Ok(Incoming::Other {
            janus: other.to_owned(),
        }),
    }
}

/// A WebSocket client for one Janus streaming plugin session.
pub(crate) struct JanusClient {
    stream: WsStream,
    api_secret: MediaSecret,
    session_id: Option<u64>,
    handle_id: Option<u64>,
    record: Option<Arc<Recorder>>,
    limit: Duration,
    tx_counter: u64,
    queued: VecDeque<Incoming>,
}

impl JanusClient {
    /// Open a Janus WebSocket connection with bearer authorization and subprotocol.
    pub(crate) async fn connect(
        params: &MediaParams,
        tls: &Arc<ClientConfig>,
        record: Option<Arc<Recorder>>,
        limit: Duration,
    ) -> Result<Self, MediaError> {
        let url = Url::parse(&params.janus_url).map_err(|_| {
            MediaError::new(
                MediaErrorKind::Config,
                Stage::Signaling,
                "Janus URL is not valid",
            )
        })?;
        if !matches!(url.scheme(), "ws" | "wss") {
            return Err(MediaError::new(
                MediaErrorKind::Config,
                Stage::Signaling,
                "Janus URL scheme must be ws or wss",
            ));
        }

        let mut request = url.as_str().into_client_request().map_err(|_| {
            MediaError::new(
                MediaErrorKind::Config,
                Stage::Signaling,
                "Janus WebSocket request setup failed",
            )
        })?;

        let mut auth = HeaderValue::from_str(&format!("Bearer {}", params.bearer.expose()))
            .map_err(|_| {
                MediaError::new(
                    MediaErrorKind::Config,
                    Stage::Signaling,
                    "bearer token contains a character that HTTP headers refuse",
                )
            })?;
        auth.set_sensitive(true);
        request.headers_mut().insert(header::AUTHORIZATION, auth);
        request.headers_mut().insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static(JANUS_SUBPROTOCOL),
        );

        let connector = Connector::Rustls(Arc::clone(tls));
        let outcome = tokio::time::timeout(
            limit,
            connect_async_tls_with_config(request, None, false, Some(connector)),
        )
        .await;

        let stream = match outcome {
            Err(_) => {
                return Err(MediaError::new(
                    MediaErrorKind::Timeout,
                    Stage::Signaling,
                    "Janus WebSocket handshake reached its time limit",
                ));
            }
            Ok(Ok((stream, _))) => stream,
            Ok(Err(WsError::Http(response))) => {
                let status = response.status();
                let code = status.as_u16();
                if matches!(code, 401 | 403) {
                    return Err(MediaError::new(
                        MediaErrorKind::Unauthorized,
                        Stage::Signaling,
                        "gateway refused the RCE token",
                    ));
                }
                if status.is_redirection() {
                    return Err(MediaError::new(
                        MediaErrorKind::Unavailable,
                        Stage::Signaling,
                        "gateway returned a redirect",
                    ));
                }
                return Err(MediaError::new(
                    MediaErrorKind::Unavailable,
                    Stage::Signaling,
                    format!("Janus WebSocket handshake returned HTTP {code}"),
                ));
            }
            Ok(Err(err)) => {
                return Err(MediaError::new(
                    MediaErrorKind::Unavailable,
                    Stage::Signaling,
                    "Janus WebSocket connect failed",
                )
                .with_source(err));
            }
        };

        Ok(Self {
            stream,
            api_secret: params.api_secret.clone(),
            session_id: None,
            handle_id: None,
            record,
            limit,
            tx_counter: 0,
            queued: VecDeque::new(),
        })
    }

    /// Create a new Janus session.
    pub(crate) async fn create(&mut self) -> Result<(), MediaError> {
        let tx = self.next_transaction();
        let body = build_create(&tx, self.api_secret.expose());
        self.send_value(&body).await?;
        match self.wait_for_tx(&tx, false, self.limit).await? {
            Incoming::Success { id: Some(id), .. } => {
                self.session_id = Some(id);
                Ok(())
            }
            _ => Err(protocol_err("Janus create answer has no session ID")),
        }
    }

    /// Attach to `janus.plugin.streaming`.
    pub(crate) async fn attach(&mut self) -> Result<(), MediaError> {
        let session_id = self.require_session()?;
        let tx = self.next_transaction();
        let body = build_attach(&tx, self.api_secret.expose(), session_id);
        self.send_value(&body).await?;
        match self.wait_for_tx(&tx, false, self.limit).await? {
            Incoming::Success { id: Some(id), .. } => {
                self.handle_id = Some(id);
                Ok(())
            }
            _ => Err(protocol_err("Janus attach answer has no handle ID")),
        }
    }

    /// Send `watch` for `mountpoint` and return the offer SDP.
    pub(crate) async fn watch(
        &mut self,
        mountpoint: u64,
        pin: Option<&MediaSecret>,
    ) -> Result<String, MediaError> {
        let session_id = self.require_session()?;
        let handle_id = self.require_handle()?;
        let tx = self.next_transaction();
        let body = build_watch(
            &tx,
            self.api_secret.expose(),
            session_id,
            handle_id,
            mountpoint,
            pin.map(MediaSecret::expose),
        );
        self.send_value(&body).await?;
        match self.wait_for_tx(&tx, true, self.limit).await? {
            Incoming::Event { plugin, jsep, .. } => {
                check_plugin_error(plugin.as_ref())?;
                match jsep {
                    Some(jsep) if jsep.kind == "offer" => Ok(jsep.sdp),
                    _ => Err(protocol_err("Janus watch event has no offer SDP")),
                }
            }
            _ => Err(protocol_err("Janus watch answer is not an event")),
        }
    }

    /// Send `start` with the answer SDP.
    pub(crate) async fn start(&mut self, answer_sdp: &str) -> Result<(), MediaError> {
        let session_id = self.require_session()?;
        let handle_id = self.require_handle()?;
        let tx = self.next_transaction();
        let body = build_start(
            &tx,
            self.api_secret.expose(),
            session_id,
            handle_id,
            answer_sdp,
        );
        self.send_value(&body).await?;
        match self.wait_for_tx(&tx, true, self.limit).await? {
            Incoming::Event { plugin, .. } => {
                check_plugin_error(plugin.as_ref())?;
                Ok(())
            }
            Incoming::Success { .. } => Ok(()),
            _ => Err(protocol_err("Janus start answer is not valid")),
        }
    }

    /// Send one local trickle candidate.
    pub(crate) async fn trickle(
        &mut self,
        candidate: &str,
        mid: &str,
        mline: u32,
    ) -> Result<(), MediaError> {
        let session_id = self.require_session()?;
        let handle_id = self.require_handle()?;
        let tx = self.next_transaction();
        let body = build_trickle(
            &tx,
            self.api_secret.expose(),
            session_id,
            handle_id,
            candidate,
            mid,
            mline,
        );
        self.send_value(&body).await?;
        let _ = self.wait_for_tx(&tx, false, self.limit).await?;
        Ok(())
    }

    /// Send a `trickle` message with `completed: true`.
    pub(crate) async fn trickle_completed(&mut self) -> Result<(), MediaError> {
        let session_id = self.require_session()?;
        let handle_id = self.require_handle()?;
        let tx = self.next_transaction();
        let body = build_trickle_completed(&tx, self.api_secret.expose(), session_id, handle_id);
        self.send_value(&body).await?;
        let _ = self.wait_for_tx(&tx, false, self.limit).await?;
        Ok(())
    }

    /// Send a session `keepalive`.
    pub(crate) async fn keepalive(&mut self) -> Result<(), MediaError> {
        let session_id = self.require_session()?;
        let tx = self.next_transaction();
        let body = build_keepalive(&tx, self.api_secret.expose(), session_id);
        self.send_value(&body).await?;
        let _ = self.wait_for_tx(&tx, false, self.limit).await?;
        Ok(())
    }

    /// Return the next asynchronous Janus event.
    pub(crate) async fn next_event(&mut self) -> Result<JanusEvent, MediaError> {
        loop {
            let incoming = if let Some(msg) = self.queued.pop_front() {
                msg
            } else {
                match self.read_next_incoming().await? {
                    Some(msg) => msg,
                    None => return Ok(JanusEvent::Ended),
                }
            };

            match incoming {
                Incoming::Trickle {
                    completed: true, ..
                } => return Ok(JanusEvent::CandidatesDone),
                Incoming::Trickle {
                    candidate: Some(candidate),
                    completed: false,
                } => return Ok(JanusEvent::Candidate(candidate)),
                Incoming::WebrtcUp => return Ok(JanusEvent::WebrtcUp),
                Incoming::Hangup { reason } => return Ok(JanusEvent::Hangup(reason)),
                Incoming::Detached => return Ok(JanusEvent::Hangup("detached".to_owned())),
                Incoming::Timeout => return Ok(JanusEvent::Hangup("timeout".to_owned())),
                Incoming::Ack { .. }
                | Incoming::Media { .. }
                | Incoming::SlowLink
                | Incoming::Other { .. }
                | Incoming::Success { .. }
                | Incoming::Error { .. }
                | Incoming::Event { .. }
                | Incoming::Trickle {
                    candidate: None,
                    completed: false,
                } => {}
            }
        }
    }

    /// Send `destroy` (wait 2 s at most) and close the WebSocket.
    pub(crate) async fn close(mut self) {
        if let Some(session_id) = self.session_id {
            let tx = self.next_transaction();
            let body = build_destroy(&tx, self.api_secret.expose(), session_id);
            if self.send_value(&body).await.is_ok() {
                let _ = self.wait_for_tx(&tx, false, DESTROY_TIMEOUT).await;
            }
        }
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, self.stream.close(None)).await;
    }

    fn require_session(&self) -> Result<u64, MediaError> {
        self.session_id
            .ok_or_else(|| protocol_err("Janus session is not created"))
    }

    fn require_handle(&self) -> Result<u64, MediaError> {
        self.handle_id
            .ok_or_else(|| protocol_err("Janus plugin handle is not attached"))
    }

    fn next_transaction(&mut self) -> String {
        self.tx_counter += 1;
        let mut bytes = [0u8; 4];
        getrandom::fill(&mut bytes).expect("system random source is available");
        format!("rv-{}-{:08x}", self.tx_counter, u32::from_be_bytes(bytes))
    }

    async fn send_value(&mut self, value: &Value) -> Result<(), MediaError> {
        let text =
            serde_json::to_string(value).map_err(|_| protocol_err("Janus JSON encode failed"))?;
        if let Some(record) = &self.record {
            record.record(Direction::Out, value);
        }
        self.stream
            .send(WsMessage::Text(text.into()))
            .await
            .map_err(|err| {
                MediaError::new(
                    MediaErrorKind::Unavailable,
                    Stage::Signaling,
                    "Janus WebSocket send failed",
                )
                .with_source(err)
            })
    }

    async fn read_next_incoming(&mut self) -> Result<Option<Incoming>, MediaError> {
        loop {
            match self.stream.next().await {
                None | Some(Ok(WsMessage::Close(_))) => return Ok(None),
                Some(Ok(WsMessage::Text(text))) => {
                    if let Some(record) = &self.record
                        && let Ok(value) = serde_json::from_str::<Value>(text.as_str())
                    {
                        record.record(Direction::In, &value);
                    }
                    return parse_incoming(text.as_str()).map(Some);
                }
                Some(Ok(WsMessage::Ping(data))) => {
                    let _ = self.stream.send(WsMessage::Pong(data)).await;
                }
                Some(Ok(_)) => {}
                Some(Err(err)) => {
                    return Err(MediaError::new(
                        MediaErrorKind::Unavailable,
                        Stage::Signaling,
                        "Janus WebSocket read failed",
                    )
                    .with_source(err));
                }
            }
        }
    }

    async fn wait_for_tx(
        &mut self,
        tx: &str,
        expect_event: bool,
        timeout: Duration,
    ) -> Result<Incoming, MediaError> {
        tokio::time::timeout(timeout, async {
            loop {
                let Some(msg) = self.read_next_incoming().await? else {
                    return Err(MediaError::new(
                        MediaErrorKind::Unavailable,
                        Stage::Signaling,
                        "Janus WebSocket closed before the answer arrived",
                    ));
                };
                match &msg {
                    Incoming::Success { transaction, .. } if transaction == tx => return Ok(msg),
                    Incoming::Ack { transaction } if transaction == tx => {
                        if !expect_event {
                            return Ok(msg);
                        }
                    }
                    Incoming::Error {
                        transaction,
                        code,
                        reason,
                    } if transaction.as_deref() == Some(tx) => {
                        return Err(janus_error(*code, reason));
                    }
                    Incoming::Event { transaction, .. }
                        if expect_event && transaction.as_deref() == Some(tx) =>
                    {
                        return Ok(msg);
                    }
                    _ => {
                        self.queued.push_back(msg);
                    }
                }
            }
        })
        .await
        .map_err(|_| {
            MediaError::new(
                MediaErrorKind::Timeout,
                Stage::Signaling,
                "Janus request reached its time limit",
            )
        })?
    }
}

fn protocol_err(message: &str) -> MediaError {
    MediaError::new(MediaErrorKind::Protocol, Stage::Signaling, message)
}

fn janus_error(code: i64, reason: &str) -> MediaError {
    if code == 403 {
        return MediaError::new(
            MediaErrorKind::Refused,
            Stage::Signaling,
            "Janus refused the API secret",
        );
    }
    let message = if reason.is_empty() {
        format!("Janus error {code}")
    } else {
        format!("Janus error {code}: {reason}")
    };
    MediaError::new(MediaErrorKind::Refused, Stage::Signaling, message)
}

fn check_plugin_error(plugin: Option<&Value>) -> Result<(), MediaError> {
    if let Some(code) = plugin
        .and_then(|data| data.get("error_code"))
        .and_then(Value::as_i64)
    {
        let text = plugin
            .and_then(|data| data.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let message = if text.is_empty() {
            format!("Janus plugin error {code}")
        } else {
            format!("Janus plugin error {code}: {text}")
        };
        return Err(MediaError::new(
            MediaErrorKind::Refused,
            Stage::Signaling,
            message,
        ));
    }
    Ok(())
}

pub(crate) fn build_create(tx: &str, api_secret: &str) -> Value {
    json!({
        "janus": "create",
        "transaction": tx,
        "apisecret": api_secret,
    })
}

pub(crate) fn build_attach(tx: &str, api_secret: &str, session_id: u64) -> Value {
    json!({
        "janus": "attach",
        "session_id": session_id,
        "plugin": STREAMING_PLUGIN,
        "transaction": tx,
        "apisecret": api_secret,
    })
}

pub(crate) fn build_watch(
    tx: &str,
    api_secret: &str,
    session_id: u64,
    handle_id: u64,
    mountpoint: u64,
    pin: Option<&str>,
) -> Value {
    let mut body = json!({
        "request": "watch",
        "id": mountpoint,
    });
    if let Some(pin) = pin
        && let Some(map) = body.as_object_mut()
    {
        map.insert("pin".to_owned(), Value::String(pin.to_owned()));
    }
    json!({
        "janus": "message",
        "session_id": session_id,
        "handle_id": handle_id,
        "transaction": tx,
        "apisecret": api_secret,
        "body": body,
    })
}

pub(crate) fn build_start(
    tx: &str,
    api_secret: &str,
    session_id: u64,
    handle_id: u64,
    answer_sdp: &str,
) -> Value {
    json!({
        "janus": "message",
        "session_id": session_id,
        "handle_id": handle_id,
        "transaction": tx,
        "apisecret": api_secret,
        "body": { "request": "start" },
        "jsep": {
            "type": "answer",
            "sdp": answer_sdp,
        },
    })
}

pub(crate) fn build_trickle(
    tx: &str,
    api_secret: &str,
    session_id: u64,
    handle_id: u64,
    candidate: &str,
    mid: &str,
    mline: u32,
) -> Value {
    json!({
        "janus": "trickle",
        "session_id": session_id,
        "handle_id": handle_id,
        "transaction": tx,
        "apisecret": api_secret,
        "candidate": {
            "candidate": candidate,
            "sdpMid": mid,
            "sdpMLineIndex": mline,
        },
    })
}

pub(crate) fn build_trickle_completed(
    tx: &str,
    api_secret: &str,
    session_id: u64,
    handle_id: u64,
) -> Value {
    json!({
        "janus": "trickle",
        "session_id": session_id,
        "handle_id": handle_id,
        "transaction": tx,
        "apisecret": api_secret,
        "candidate": { "completed": true },
    })
}

pub(crate) fn build_keepalive(tx: &str, api_secret: &str, session_id: u64) -> Value {
    json!({
        "janus": "keepalive",
        "session_id": session_id,
        "transaction": tx,
        "apisecret": api_secret,
    })
}

pub(crate) fn build_destroy(tx: &str, api_secret: &str, session_id: u64) -> Value {
    json!({
        "janus": "destroy",
        "session_id": session_id,
        "transaction": tx,
        "apisecret": api_secret,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;
    use std::time::Duration;

    use rv_testkit::media::{JanusStandIn, JanusStandInConfig};
    use serde_json::{Value, json};
    use tempfile::tempdir;

    use super::{
        Incoming, JanusClient, Jsep, TrickleCandidate, build_attach, build_create, build_destroy,
        build_keepalive, build_start, build_trickle, build_trickle_completed, build_watch,
        parse_incoming,
    };
    use crate::error::{MediaErrorKind, Stage};
    use crate::params::MediaParams;
    use crate::record::Recorder;
    use crate::secret::MediaSecret;
    use crate::tls::{TlsRoots, client_config};

    fn test_config() -> JanusStandInConfig {
        JanusStandInConfig {
            api_secret: "test-api-secret".to_owned(),
            pin: Some("1234".to_owned()),
            mountpoint: 10,
            bearer: "test-bearer".to_owned(),
            clip: Vec::new(),
            speed: 1.0,
            repeat: false,
            rtx: true,
        }
    }

    fn make_params(url: String, bearer: &str, api_secret: &str) -> MediaParams {
        MediaParams {
            janus_url: url,
            bearer: MediaSecret::new(bearer),
            api_secret: MediaSecret::new(api_secret),
            mountpoint: 10,
            pin: Some(MediaSecret::new("1234")),
            ice_servers: Vec::new(),
        }
    }

    #[test]
    fn parse_incoming_handles_each_variant() {
        assert_eq!(
            parse_incoming(r#"{"janus":"success","transaction":"t1","data":{"id":42}}"#).unwrap(),
            Incoming::Success {
                transaction: "t1".to_owned(),
                id: Some(42),
            }
        );
        assert_eq!(
            parse_incoming(r#"{"janus":"ack","transaction":"t2"}"#).unwrap(),
            Incoming::Ack {
                transaction: "t2".to_owned(),
            }
        );
        assert_eq!(
            parse_incoming(
                r#"{"janus":"error","transaction":"t3","error":{"code":403,"reason":"Denied"}}"#
            )
            .unwrap(),
            Incoming::Error {
                transaction: Some("t3".to_owned()),
                code: 403,
                reason: "Denied".to_owned(),
            }
        );
        assert_eq!(
            parse_incoming(
                r#"{"janus":"event","transaction":"t4","plugindata":{"plugin":"janus.plugin.streaming","data":{"error_code":457,"error":"Wrong pin"}},"jsep":{"type":"offer","sdp":"v=0\r\n"}}"#
            )
            .unwrap(),
            Incoming::Event {
                transaction: Some("t4".to_owned()),
                plugin: Some(json!({"error_code": 457, "error": "Wrong pin"})),
                jsep: Some(Jsep {
                    kind: "offer".to_owned(),
                    sdp: "v=0\r\n".to_owned(),
                }),
            }
        );
        assert_eq!(
            parse_incoming(
                r#"{"janus":"trickle","candidate":{"candidate":"candidate:1","sdpMid":"0","sdpMLineIndex":0}}"#
            )
            .unwrap(),
            Incoming::Trickle {
                candidate: Some(TrickleCandidate {
                    candidate: "candidate:1".to_owned(),
                    sdp_mid: Some("0".to_owned()),
                    sdp_m_line_index: Some(0),
                }),
                completed: false,
            }
        );
        assert_eq!(
            parse_incoming(r#"{"janus":"trickle","candidate":{"completed":true}}"#).unwrap(),
            Incoming::Trickle {
                candidate: None,
                completed: true,
            }
        );
        assert_eq!(
            parse_incoming(r#"{"janus":"webrtcup"}"#).unwrap(),
            Incoming::WebrtcUp
        );
        assert_eq!(
            parse_incoming(r#"{"janus":"media","type":"video","receiving":true}"#).unwrap(),
            Incoming::Media {
                kind: "video".to_owned(),
                receiving: true,
            }
        );
        assert_eq!(
            parse_incoming(r#"{"janus":"slowlink"}"#).unwrap(),
            Incoming::SlowLink
        );
        assert_eq!(
            parse_incoming(r#"{"janus":"hangup","reason":"DTLS alert"}"#).unwrap(),
            Incoming::Hangup {
                reason: "DTLS alert".to_owned(),
            }
        );
        assert_eq!(
            parse_incoming(r#"{"janus":"detached"}"#).unwrap(),
            Incoming::Detached
        );
        assert_eq!(
            parse_incoming(r#"{"janus":"timeout"}"#).unwrap(),
            Incoming::Timeout
        );
        assert_eq!(
            parse_incoming(r#"{"janus":"server_info"}"#).unwrap(),
            Incoming::Other {
                janus: "server_info".to_owned(),
            }
        );
    }

    #[test]
    fn request_builders_include_apisecret_and_transaction() {
        let create = build_create("tx-1", "sec");
        assert_eq!(create["janus"], "create");
        assert_eq!(create["transaction"], "tx-1");
        assert_eq!(create["apisecret"], "sec");

        let attach = build_attach("tx-2", "sec", 11);
        assert_eq!(attach["janus"], "attach");
        assert_eq!(attach["session_id"], 11);
        assert_eq!(attach["plugin"], "janus.plugin.streaming");
        assert_eq!(attach["apisecret"], "sec");

        let watch_pin = build_watch("tx-3", "sec", 11, 22, 10, Some("9999"));
        assert_eq!(watch_pin["body"]["request"], "watch");
        assert_eq!(watch_pin["body"]["id"], 10);
        assert_eq!(watch_pin["body"]["pin"], "9999");

        let watch_no_pin = build_watch("tx-4", "sec", 11, 22, 10, None);
        assert!(watch_no_pin["body"].get("pin").is_none());

        let start = build_start("tx-5", "sec", 11, 22, "v=0\r\n");
        assert_eq!(start["body"]["request"], "start");
        assert_eq!(start["jsep"]["type"], "answer");
        assert_eq!(start["jsep"]["sdp"], "v=0\r\n");

        let trickle = build_trickle("tx-6", "sec", 11, 22, "candidate:1", "0", 1);
        assert_eq!(trickle["janus"], "trickle");
        assert_eq!(trickle["candidate"]["candidate"], "candidate:1");
        assert_eq!(trickle["candidate"]["sdpMid"], "0");
        assert_eq!(trickle["candidate"]["sdpMLineIndex"], 1);

        let done = build_trickle_completed("tx-7", "sec", 11, 22);
        assert_eq!(done["candidate"]["completed"], true);

        let keepalive = build_keepalive("tx-8", "sec", 11);
        assert_eq!(keepalive["janus"], "keepalive");
        assert_eq!(keepalive["session_id"], 11);

        let destroy = build_destroy("tx-9", "sec", 11);
        assert_eq!(destroy["janus"], "destroy");
        assert_eq!(destroy["session_id"], 11);
    }

    #[tokio::test]
    async fn janus_signaling_happy_path_errors_and_recording() {
        tokio::time::timeout(Duration::from_secs(20), async {
            let stand_in = JanusStandIn::start(test_config()).await;
            let tls = client_config(&TlsRoots::Platform).expect("TLS config");
            let limit = Duration::from_secs(5);

            // Wrong bearer gives Unauthorized.
            let bad_bearer = make_params(stand_in.url(), "wrong", "test-api-secret");
            let err = match JanusClient::connect(&bad_bearer, &tls, None, limit).await {
                Ok(_) => panic!("expected Unauthorized"),
                Err(err) => err,
            };
            assert_eq!(err.kind(), MediaErrorKind::Unauthorized);
            assert_eq!(err.stage(), Stage::Signaling);

            // Wrong API secret gives Refused.
            let bad_secret = make_params(stand_in.url(), "test-bearer", "wrong");
            let mut client = JanusClient::connect(&bad_secret, &tls, None, limit)
                .await
                .expect("connect");
            let err = client.create().await.expect_err("wrong secret");
            assert_eq!(err.kind(), MediaErrorKind::Refused);
            assert_eq!(err.message(), "Janus refused the API secret");
            client.close().await;

            // Happy path with recorder and wrong pin check.
            let rec_dir = tempdir().expect("tempdir");
            let record_path = rec_dir.path().join("janus");
            let recorder = Arc::new(Recorder::new(record_path.clone()));
            let params = make_params(stand_in.url(), "test-bearer", "test-api-secret");
            let mut client = JanusClient::connect(&params, &tls, Some(recorder), limit)
                .await
                .expect("connect");
            client.create().await.expect("create");
            client.attach().await.expect("attach");

            let wrong_pin = MediaSecret::new("0000");
            let err = client
                .watch(10, Some(&wrong_pin))
                .await
                .expect_err("wrong pin");
            assert_eq!(err.kind(), MediaErrorKind::Refused);
            assert!(err.message().contains("457"), "msg: {}", err.message());

            let right_pin = MediaSecret::new("1234");
            let offer = client.watch(10, Some(&right_pin)).await.expect("watch");
            assert!(offer.contains("42e028"), "offer lacked 42e028");

            client.keepalive().await.expect("keepalive");
            client.close().await;

            assert_eq!(stand_in.sessions().destroyed, 1);

            let files: Vec<_> = fs::read_dir(&record_path)
                .expect("read record dir")
                .map(|entry| entry.expect("entry"))
                .collect();
            // Out: create, attach, watch(bad), watch(ok), keepalive, destroy (6).
            // In: success, success, ack, event(457), ack, event(offer), ack, success (8).
            assert_eq!(files.len(), 14);
            for entry in files {
                let text = fs::read_to_string(entry.path()).expect("read record");
                let value: Value = serde_json::from_str(&text).expect("valid JSON");
                assert_eq!(value["api"], "janus");
                assert!(matches!(value["direction"].as_str(), Some("in" | "out")));
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let mode = fs::metadata(entry.path()).unwrap().permissions().mode() & 0o777;
                    assert_eq!(mode, 0o600);
                }
            }
        })
        .await
        .expect("Janus signaling test timed out");
    }
}
