//! Integration tests for `JanusStandIn` and `RceStandIn::enable_media`.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt as _, StreamExt as _};
use reqwest::Client;
use rv_testkit::media::{
    JanusStandIn, JanusStandInConfig, ReplayKind, SyntheticSpec, TurnStandInConfig, synthetic_clip,
};
use rv_testkit::rce::{MediaStandInConfig, RceStandIn};
use serde_json::{Value, json};
use str0m::change::SdpOffer;
use str0m::crypto::from_feature_flags;
use str0m::format::{Codec, FormatParams};
use str0m::media::{Frequency, Pt};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, RtcConfig};
use tokio::net::UdpSocket;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsConn = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

const TEST_TIMEOUT: Duration = Duration::from_secs(20);
const TEST_BEARER: &str = "made-up-janus-bearer";
const TEST_SECRET: &str = "made-up-janus-secret";
const TEST_PIN: &str = "made-up-pin";
const TEST_MOUNTPOINT: u64 = 42;

fn base_config() -> JanusStandInConfig {
    JanusStandInConfig {
        api_secret: TEST_SECRET.to_owned(),
        pin: Some(TEST_PIN.to_owned()),
        mountpoint: TEST_MOUNTPOINT,
        bearer: TEST_BEARER.to_owned(),
        clip: Vec::new(),
        speed: 1.0,
        repeat: false,
        rtx: true,
    }
}

async fn ws_connect(
    url: &str,
    bearer: Option<&str>,
    subprotocol: Option<&str>,
) -> Result<
    (
        WsConn,
        tokio_tungstenite::tungstenite::handshake::client::Response,
    ),
    WsError,
> {
    let mut req = url.into_client_request().expect("build WS request");
    if let Some(token) = bearer {
        req.headers_mut().insert(
            "Authorization",
            format!("Bearer {token}").parse().expect("auth header"),
        );
    }
    if let Some(proto) = subprotocol {
        req.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            proto.parse().expect("subprotocol header"),
        );
    }
    connect_async(req).await
}

async fn ws_send(ws: &mut WsConn, value: Value) {
    ws.send(Message::Text(value.to_string().into()))
        .await
        .expect("send WS text");
}

async fn ws_recv_json(ws: &mut WsConn) -> Value {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(text))) => {
                return serde_json::from_str(&text).expect("parse Janus JSON");
            }
            Some(Ok(Message::Ping(data))) => {
                ws.send(Message::Pong(data)).await.expect("send pong");
            }
            other => panic!("unexpected WS message: {other:?}"),
        }
    }
}

fn http_client() -> Client {
    #[allow(deprecated)] // Workspace unification enables rustls without a default provider.
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::new()
}

#[tokio::test]
async fn rejects_missing_bearer_and_negotiates_subprotocol() {
    timeout(TEST_TIMEOUT, async {
        let standin = JanusStandIn::start(base_config()).await;
        let url = standin.url();

        let err = ws_connect(&url, None, Some("janus-protocol"))
            .await
            .expect_err("missing bearer must fail");
        match err {
            WsError::Http(resp) => {
                assert_eq!(resp.status().as_u16(), 403);
                assert_eq!(resp.body().as_deref(), Some(&b"RBAC: access denied"[..]));
            }
            other => panic!("expected HTTP 403, got {other:?}"),
        }

        let err = ws_connect(&url, Some("wrong-bearer"), Some("janus-protocol"))
            .await
            .expect_err("wrong bearer must fail");
        assert!(matches!(err, WsError::Http(resp) if resp.status().as_u16() == 403));

        let (_ws, resp) = ws_connect(&url, Some(TEST_BEARER), Some("janus-protocol"))
            .await
            .expect("valid bearer must connect");
        assert_eq!(
            resp.headers()
                .get("sec-websocket-protocol")
                .and_then(|v| v.to_str().ok()),
            Some("janus-protocol")
        );
    })
    .await
    .expect("test timed out");
}

#[tokio::test]
async fn info_secret_and_watch_offer() {
    timeout(TEST_TIMEOUT, async {
        let standin = JanusStandIn::start(base_config()).await;
        let (mut ws, _) = ws_connect(&standin.url(), Some(TEST_BEARER), Some("janus-protocol"))
            .await
            .unwrap();

        // `info` needs no apisecret.
        ws_send(&mut ws, json!({ "janus": "info", "transaction": "t-info" })).await;
        let info = ws_recv_json(&mut ws).await;
        assert_eq!(info["janus"], "server_info");
        assert_eq!(info["transaction"], "t-info");
        assert_eq!(info["version_string"], "1.2.3");
        assert_eq!(info["api_secret"], true);
        assert_eq!(info["auth_token"], false);

        // Wrong secret gets error 403.
        ws_send(
            &mut ws,
            json!({ "janus": "create", "transaction": "t-bad", "apisecret": "wrong" }),
        )
        .await;
        let bad = ws_recv_json(&mut ws).await;
        assert_eq!(bad["janus"], "error");
        assert_eq!(bad["transaction"], "t-bad");
        assert_eq!(bad["error"]["code"], 403);

        // Create, attach, and watch.
        ws_send(
            &mut ws,
            json!({ "janus": "create", "transaction": "t-1", "apisecret": TEST_SECRET }),
        )
        .await;
        let created = ws_recv_json(&mut ws).await;
        assert_eq!(created["janus"], "success");
        let session_id = created["data"]["id"].as_u64().unwrap();

        ws_send(
            &mut ws,
            json!({
                "janus": "attach",
                "session_id": session_id,
                "plugin": "janus.plugin.streaming",
                "transaction": "t-2",
                "apisecret": TEST_SECRET,
            }),
        )
        .await;
        let attached = ws_recv_json(&mut ws).await;
        assert_eq!(attached["janus"], "success");
        let handle_id = attached["data"]["id"].as_u64().unwrap();

        ws_send(
            &mut ws,
            json!({
                "janus": "message",
                "session_id": session_id,
                "handle_id": handle_id,
                "transaction": "t-3",
                "apisecret": TEST_SECRET,
                "body": { "request": "watch", "id": TEST_MOUNTPOINT, "pin": TEST_PIN },
            }),
        )
        .await;
        let ack = ws_recv_json(&mut ws).await;
        assert_eq!(ack["janus"], "ack");
        assert_eq!(ack["transaction"], "t-3");

        let event = ws_recv_json(&mut ws).await;
        assert_eq!(event["janus"], "event");
        assert_eq!(event["session_id"], session_id);
        assert_eq!(event["sender"], handle_id);
        assert_eq!(event["plugindata"]["data"]["result"]["status"], "preparing");
        assert_eq!(event["jsep"]["type"], "offer");
        let sdp = event["jsep"]["sdp"].as_str().unwrap();
        assert!(sdp.contains("H264/90000"), "SDP missing H264: {sdp}");
        assert!(
            sdp.contains("profile-level-id=42e028"),
            "SDP missing profile-level-id: {sdp}"
        );
        assert!(
            sdp.contains("packetization-mode=1"),
            "SDP missing packetization-mode: {sdp}"
        );
        assert!(sdp.contains("opus/48000/2"), "SDP missing Opus: {sdp}");
        assert!(sdp.contains("a=rtpmap:97 opus/48000/2"), "SDP: {sdp}");
        assert!(sdp.contains("a=rtpmap:126 H264/90000"), "SDP: {sdp}");
        assert!(sdp.contains("a=rtpmap:127 rtx/90000"), "SDP: {sdp}");
        assert!(sdp.contains("apt=126"), "SDP missing RTX apt: {sdp}");
        assert_eq!(sdp.matches("a=sendonly").count(), 2, "SDP: {sdp}");

        ws_send(
            &mut ws,
            json!({
                "janus": "trickle",
                "session_id": session_id,
                "handle_id": handle_id,
                "transaction": "t-4",
                "apisecret": TEST_SECRET,
                "candidate": { "completed": true },
            }),
        )
        .await;
        assert_eq!(ws_recv_json(&mut ws).await["janus"], "ack");

        ws_send(
            &mut ws,
            json!({
                "janus": "keepalive",
                "session_id": session_id,
                "transaction": "t-5",
                "apisecret": TEST_SECRET,
            }),
        )
        .await;
        assert_eq!(ws_recv_json(&mut ws).await["janus"], "ack");

        ws_send(
            &mut ws,
            json!({
                "janus": "detach",
                "session_id": session_id,
                "handle_id": handle_id,
                "transaction": "t-6",
                "apisecret": TEST_SECRET,
            }),
        )
        .await;
        assert_eq!(ws_recv_json(&mut ws).await["janus"], "success");

        ws_send(
            &mut ws,
            json!({
                "janus": "destroy",
                "session_id": session_id,
                "transaction": "t-7",
                "apisecret": TEST_SECRET,
            }),
        )
        .await;
        assert_eq!(ws_recv_json(&mut ws).await["janus"], "success");

        let counters = standin.sessions();
        assert_eq!(counters.created, 1);
        assert_eq!(counters.attached, 1);
        assert_eq!(counters.watches, 1);
        assert_eq!(counters.trickles, 1);
        assert_eq!(counters.keepalives, 1);
        assert_eq!(counters.destroyed, 1);
        assert_eq!(standin.messages().len(), 9);
    })
    .await
    .expect("test timed out");
}

#[tokio::test]
async fn watch_rejects_wrong_id_and_wrong_pin() {
    timeout(TEST_TIMEOUT, async {
        let standin = JanusStandIn::start(base_config()).await;
        let (mut ws, _) = ws_connect(&standin.url(), Some(TEST_BEARER), Some("janus-protocol"))
            .await
            .unwrap();

        ws_send(
            &mut ws,
            json!({ "janus": "create", "transaction": "c1", "apisecret": TEST_SECRET }),
        )
        .await;
        let session_id = ws_recv_json(&mut ws).await["data"]["id"].as_u64().unwrap();

        ws_send(
            &mut ws,
            json!({
                "janus": "attach",
                "session_id": session_id,
                "plugin": "janus.plugin.streaming",
                "transaction": "a1",
                "apisecret": TEST_SECRET,
            }),
        )
        .await;
        let handle_id = ws_recv_json(&mut ws).await["data"]["id"].as_u64().unwrap();

        // Wrong mountpoint ID -> 455.
        ws_send(
            &mut ws,
            json!({
                "janus": "message",
                "session_id": session_id,
                "handle_id": handle_id,
                "transaction": "w1",
                "apisecret": TEST_SECRET,
                "body": { "request": "watch", "id": 999, "pin": TEST_PIN },
            }),
        )
        .await;
        assert_eq!(ws_recv_json(&mut ws).await["janus"], "ack");
        let err_id = ws_recv_json(&mut ws).await;
        assert_eq!(err_id["plugindata"]["data"]["error_code"], 455);

        // Wrong pin -> 457.
        ws_send(
            &mut ws,
            json!({
                "janus": "message",
                "session_id": session_id,
                "handle_id": handle_id,
                "transaction": "w2",
                "apisecret": TEST_SECRET,
                "body": { "request": "watch", "id": TEST_MOUNTPOINT, "pin": "wrong-pin" },
            }),
        )
        .await;
        assert_eq!(ws_recv_json(&mut ws).await["janus"], "ack");
        let err_pin = ws_recv_json(&mut ws).await;
        assert_eq!(err_pin["plugindata"]["data"]["error_code"], 457);
    })
    .await
    .expect("test timed out");
}

#[tokio::test]
async fn full_media_replay_with_str0m_receiver() {
    timeout(TEST_TIMEOUT, async {
        let clip = synthetic_clip(&SyntheticSpec {
            seconds: 2,
            ..SyntheticSpec::default()
        });
        let expected_video = clip.iter().filter(|p| p.kind == ReplayKind::Video).count();
        let expected_audio = clip.iter().filter(|p| p.kind == ReplayKind::Audio).count();
        assert!(expected_video > 0);
        assert_eq!(expected_audio, 100);

        let mut cfg = base_config();
        cfg.clip = clip;
        cfg.speed = 4.0;
        let standin = JanusStandIn::start(cfg).await;
        let (mut ws, _) = ws_connect(&standin.url(), Some(TEST_BEARER), Some("janus-protocol"))
            .await
            .unwrap();

        ws_send(
            &mut ws,
            json!({ "janus": "create", "transaction": "c1", "apisecret": TEST_SECRET }),
        )
        .await;
        let session_id = ws_recv_json(&mut ws).await["data"]["id"].as_u64().unwrap();

        ws_send(
            &mut ws,
            json!({
                "janus": "attach",
                "session_id": session_id,
                "plugin": "janus.plugin.streaming",
                "transaction": "a1",
                "apisecret": TEST_SECRET,
            }),
        )
        .await;
        let handle_id = ws_recv_json(&mut ws).await["data"]["id"].as_u64().unwrap();

        ws_send(
            &mut ws,
            json!({
                "janus": "message",
                "session_id": session_id,
                "handle_id": handle_id,
                "transaction": "w1",
                "apisecret": TEST_SECRET,
                "body": { "request": "watch", "id": TEST_MOUNTPOINT, "pin": TEST_PIN },
            }),
        )
        .await;
        assert_eq!(ws_recv_json(&mut ws).await["janus"], "ack");
        let offer_event = ws_recv_json(&mut ws).await;
        let offer_sdp = offer_event["jsep"]["sdp"].as_str().unwrap();

        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let local_addr = socket.local_addr().unwrap();
        let mut rtc_cfg = RtcConfig::new()
            .set_crypto_provider(Arc::new(from_feature_flags()))
            .set_rtp_mode(true)
            .clear_codecs();
        rtc_cfg.codec_config().add_config(
            Pt::from(97),
            None,
            Codec::Opus,
            Frequency::FORTY_EIGHT_KHZ,
            Some(2),
            FormatParams::default(),
        );
        rtc_cfg
            .codec_config()
            .add_h264(Pt::from(126), Some(Pt::from(127)), true, 0x42e028);
        let mut rtc = rtc_cfg.build(Instant::now());
        rtc.add_local_candidate(Candidate::host(local_addr, "udp").unwrap());

        let offer = SdpOffer::from_sdp_string(offer_sdp).expect("parse offer SDP");
        let answer = rtc.sdp_api().accept_offer(offer).expect("accept offer");

        ws_send(
            &mut ws,
            json!({
                "janus": "message",
                "session_id": session_id,
                "handle_id": handle_id,
                "transaction": "s1",
                "apisecret": TEST_SECRET,
                "body": { "request": "start" },
                "jsep": { "type": "answer", "sdp": answer.to_sdp_string() },
            }),
        )
        .await;
        assert_eq!(ws_recv_json(&mut ws).await["janus"], "ack");
        let starting = ws_recv_json(&mut ws).await;
        assert_eq!(
            starting["plugindata"]["data"]["result"]["status"],
            "starting"
        );

        let mut video_rx = 0usize;
        let mut audio_rx = 0usize;
        let mut saw_webrtcup = false;
        let mut buf = vec![0u8; 65_536];

        while !(saw_webrtcup && video_rx == expected_video && audio_rx == expected_audio) {
            let next_timeout = loop {
                match rtc.poll_output().unwrap() {
                    Output::Timeout(at) => break at,
                    Output::Transmit(tx) => {
                        socket.send_to(&tx.contents, tx.destination).await.unwrap();
                    }
                    Output::Event(Event::RtpPacket(pkt)) => {
                        let pt = *pkt.header.payload_type;
                        if pt == 126 {
                            video_rx += 1;
                        } else if pt == 97 {
                            audio_rx += 1;
                        }
                    }
                    Output::Event(_) => {}
                }
            };

            let wait = next_timeout.saturating_duration_since(Instant::now());
            tokio::select! {
                _ = tokio::time::sleep(wait) => {
                    rtc.handle_input(Input::Timeout(Instant::now())).unwrap();
                }
                recv = socket.recv_from(&mut buf) => {
                    let (len, source) = recv.unwrap();
                    let input = Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: Protocol::Udp,
                            source,
                            destination: local_addr,
                            contents: buf[..len].try_into().unwrap(),
                        },
                    );
                    rtc.handle_input(input).unwrap();
                }
                msg = ws.next(), if !saw_webrtcup => {
                    if let Some(Ok(Message::Text(text))) = msg {
                        let value: Value = serde_json::from_str(&text).unwrap();
                        if value["janus"] == "webrtcup" {
                            saw_webrtcup = true;
                        }
                    }
                }
            }
        }

        assert_eq!(video_rx, expected_video);
        assert_eq!(audio_rx, expected_audio);
        assert!(saw_webrtcup);

        ws_send(
            &mut ws,
            json!({
                "janus": "destroy",
                "session_id": session_id,
                "transaction": "d1",
                "apisecret": TEST_SECRET,
            }),
        )
        .await;
        assert_eq!(ws_recv_json(&mut ws).await["janus"], "success");
    })
    .await
    .expect("media replay test timed out");
}

#[tokio::test]
async fn rce_standin_enable_media() {
    timeout(TEST_TIMEOUT, async {
        let standin = RceStandIn::start().await;
        let device_id = standin.add_device("media-device", "stb");
        let client = http_client();
        let dev_url = format!("{}/api/v1/devices/{device_id}", standin.base_url());

        let initial: Value = client
            .get(&dev_url)
            .bearer_auth(standin.token())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let snap_id = initial["last_snapshot_id"].as_i64().unwrap();

        let start_resp = client
            .post(format!("{dev_url}/start"))
            .bearer_auth(standin.token())
            .json(&json!({
                "snapshot_id": snap_id,
                "firmware_version_id": "fw-3",
                "max_runtime": 600,
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(start_resp.status().as_u16(), 202);
        assert_eq!(standin.advance(device_id), "running");
        let uuid = standin.instance_uuid(device_id).unwrap();

        // Without enable_media, the Janus route returns 404.
        let janus_http_url = format!("{}/instance/{uuid}/janus", standin.base_url());
        let before = client
            .get(&janus_http_url)
            .bearer_auth(standin.token())
            .send()
            .await
            .unwrap();
        assert_eq!(before.status().as_u16(), 404);

        let handle = standin
            .enable_media(MediaStandInConfig {
                clip: Vec::new(),
                speed: 1.0,
                repeat: false,
                rtx: true,
                turn: TurnStandInConfig::default(),
            })
            .await;

        let dev: Value = client
            .get(&dev_url)
            .bearer_auth(standin.token())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let running = &dev["running_device"];
        let ws_url = running["janus_websocket_url"].as_str().unwrap();
        assert!(ws_url.starts_with("ws://127.0.0.1:"));
        assert!(ws_url.ends_with(&format!("/instance/{uuid}/janus")));

        let ice = running["janus_ice_servers"].as_array().unwrap();
        assert_eq!(ice.len(), 1);
        assert_eq!(
            ice[0]["urls"],
            json!([handle.turn().udp_url(), handle.turn().tls_url()])
        );
        assert_eq!(ice[0]["username"], handle.turn().username());
        assert_eq!(ice[0]["credential"], handle.turn().password());
        let janus_token = running["janus_token"].as_str().unwrap();
        assert!(!janus_token.is_empty());
        assert!(running["janus_pin"].as_str().is_some());
        assert!(running["janus_id"].as_u64().is_some());

        let (mut ws, _) = ws_connect(ws_url, Some(standin.token()), Some("janus-protocol"))
            .await
            .expect("connect to embedded Janus route");
        ws_send(
            &mut ws,
            json!({ "janus": "create", "transaction": "rce-1", "apisecret": janus_token }),
        )
        .await;
        let created = ws_recv_json(&mut ws).await;
        assert_eq!(created["janus"], "success");
        assert!(created["data"]["id"].as_u64().is_some());
        assert_eq!(handle.sessions().created, 1);
        assert_eq!(handle.messages().len(), 1);
    })
    .await
    .expect("RceStandIn media test timed out");
}
