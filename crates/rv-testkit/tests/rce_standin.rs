//! Integration tests for the RCE stand-in in `rv-testkit`.
#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use reqwest::{Client, StatusCode, header, redirect};
use rv_testkit::rce::RceStandIn;
use serde_json::{Value, json};

fn no_redirect_client() -> Client {
    #[allow(deprecated)] // Workspace feature unification turns on `reqwest/rustls-no-provider`.
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::builder()
        .redirect(redirect::Policy::none())
        .build()
        .expect("build HTTP client")
}

#[tokio::test]
async fn token_check_and_user_me() {
    let standin = RceStandIn::start().await;
    let client = no_redirect_client();
    let url = format!("{}/api/v1/user/me", standin.base_url());

    let missing = client.get(&url).send().await.unwrap();
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);

    let wrong = client
        .get(&url)
        .bearer_auth("wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

    let ok = client
        .get(&url)
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let body: Value = ok.json().await.unwrap();
    assert_eq!(body["id"], standin.user_id());
    assert_eq!(body["email"], "test-user@example.com");
    assert_eq!(body["x_standin_extra"]["note"], "unknown field");
    assert_eq!(
        body["organisation"]["x_standin_extra"]["note"],
        "unknown field"
    );
    assert_eq!(body["organisation"]["current_devices"]["stb"], 0);
    assert_eq!(body["organisation"]["current_devices"]["tv"], 0);
    assert!(
        body["organisation"]["current_devices"]
            .get("x_standin_extra")
            .is_none()
    );
}

#[tokio::test]
async fn device_crud_list_pages_and_order() {
    let standin = RceStandIn::start().await;
    let client = no_redirect_client();
    let base = standin.base_url();

    let created = client
        .post(format!("{base}/api/v1/devices"))
        .bearer_auth(standin.token())
        .json(&json!({ "name": "first", "device_type": "stb", "note": "hi" }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let first: Value = created.json().await.unwrap();
    assert_eq!(first["id"], 101);
    assert_eq!(first["status"], "shutdown");
    assert_eq!(first["serial_number"], "SN-TEST-101");
    assert_eq!(first["snapshots"].as_array().unwrap().len(), 2);

    let id2 = standin.add_device("second", "tv");
    let id3 = standin.add_device("third", "stb");
    assert_eq!(id2, 102);
    assert_eq!(id3, 103);

    // Default order is desc (newest first).
    let desc: Vec<Value> = client
        .get(format!("{base}/api/v1/devices?items=2&page=0"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(desc.len(), 2);
    assert_eq!(desc[0]["id"], 103);
    assert_eq!(desc[1]["id"], 102);

    // Page 1 of size 2.
    let page1: Vec<Value> = client
        .get(format!("{base}/api/v1/devices?items=2&page=1"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page1.len(), 1);
    assert_eq!(page1[0]["id"], 101);

    // items=0 means no limit; asc is low to high.
    let asc: Vec<Value> = client
        .get(format!("{base}/api/v1/devices?items=0&order=asc"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(asc.len(), 3);
    assert_eq!(asc[0]["id"], 101);
    assert_eq!(asc[2]["id"], 103);

    // Read single device and 404.
    let one: Value = client
        .get(format!("{base}/api/v1/devices/101"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(one["name"], "first");

    let missing = client
        .get(format!("{base}/api/v1/devices/999"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    // Patch note to null.
    let patched: Value = client
        .patch(format!("{base}/api/v1/devices/101"))
        .bearer_auth(standin.token())
        .json(&json!({ "note": null }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(patched["note"].is_null());
    assert_eq!(patched["name"], "first");
}

#[tokio::test]
async fn firmware_filter_and_usage_validation() {
    let standin = RceStandIn::start().await;
    let client = no_redirect_client();
    let base = standin.base_url();

    let tv_fw: Vec<Value> = client
        .get(format!("{base}/api/v1/firmwareVersions?device_type=tv"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tv_fw.len(), 1);
    assert_eq!(tv_fw[0]["firmware_version_id"], "fw-4");

    let bad_usage = client
        .get(format!(
            "{base}/api/v1/usage/user?start=2026-01-01T00:00:00Z"
        ))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(bad_usage.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let ok_usage: Value = client
        .get(format!(
            "{base}/api/v1/usage/user?start=2026-01-01T00:00:00Z&end=2026-01-02T00:00:00Z&interval=24h"
        ))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ok_usage["user_email"], "test-user@example.com");
    assert_eq!(ok_usage["buckets"].as_array().unwrap().len(), 2);

    let ok_owner: Value = client
        .get(format!(
            "{base}/api/v1/usage/owner?start=2026-01-01T00:00:00Z&end=2026-01-02T00:00:00Z&interval=24h"
        ))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ok_owner["org_email"], "owner@example.com");
}

#[tokio::test]
async fn faults_and_request_log() {
    let standin = RceStandIn::start().await;
    let client = no_redirect_client();
    let base = standin.base_url();

    // fail_next runs before auth check, for 2 requests, then normal.
    standin.fail_next(
        "GET",
        "/api/v1/user/me",
        503,
        json!({ "detail": "down" }),
        2,
    );
    for _ in 0..2 {
        let resp = client
            .get(format!("{base}/api/v1/user/me"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
    let normal = client
        .get(format!("{base}/api/v1/user/me?x=1"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(normal.status(), StatusCode::OK);

    // delay_next
    standin.delay_next(
        "GET",
        "/api/v1/usage/trial-status",
        Duration::from_millis(80),
        1,
    );
    let started = Instant::now();
    let delayed = client
        .get(format!("{base}/api/v1/usage/trial-status"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(delayed.status(), StatusCode::OK);
    assert!(started.elapsed() >= Duration::from_millis(70));

    // redirect_next
    standin.redirect_next(
        "GET",
        "/api/v1/devices",
        "https://evil.example.com/other",
        1,
    );
    let redir = client
        .get(format!("{base}/api/v1/devices"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(redir.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        redir.headers().get(header::LOCATION).unwrap(),
        "https://evil.example.com/other"
    );

    assert_eq!(standin.request_count("GET", "/api/v1/user/me"), 3);
    let recorded = standin.requests();
    let third = &recorded[2];
    assert_eq!(third.method, "GET");
    assert_eq!(third.path, "/api/v1/user/me");
    assert_eq!(third.query.as_deref(), Some("x=1"));
    assert_eq!(
        third.authorization.as_deref(),
        Some("Bearer made-up-token-0000")
    );
}

#[tokio::test]
async fn lifecycle_and_snapshot_routes() {
    let standin = RceStandIn::start().await;
    let client = no_redirect_client();
    let base = standin.base_url();

    let id = standin.add_device("dev-1", "stb");
    let snaps: Vec<Value> = client
        .get(format!("{base}/api/v1/devices/{id}/snapshots"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(snaps.len(), 2);
    assert_eq!(snaps[0]["base"], true);
    assert_eq!(snaps[1]["live"], true);
    let base_sid = snaps[0]["id"].as_i64().unwrap();
    let live_sid = snaps[1]["id"].as_i64().unwrap();

    // Start -> 202 pending.
    let started = client
        .post(format!("{base}/api/v1/devices/{id}/start"))
        .bearer_auth(standin.token())
        .json(&json!({
            "snapshot_id": live_sid,
            "firmware_version_id": "fw-3",
            "max_runtime": 600
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(started.status(), StatusCode::ACCEPTED);
    assert_eq!(standin.device_status(id), "pending");

    // Snapshot create while pending -> 400 device_pending.
    let pending_snap = client
        .post(format!("{base}/api/v1/devices/{id}/snapshots"))
        .bearer_auth(standin.token())
        .json(&json!({ "name": "blocked" }))
        .send()
        .await
        .unwrap();
    assert_eq!(pending_snap.status(), StatusCode::BAD_REQUEST);

    // Second start while pending -> 409 device_busy.
    let busy = client
        .post(format!("{base}/api/v1/devices/{id}/start"))
        .bearer_auth(standin.token())
        .json(&json!({
            "snapshot_id": live_sid,
            "firmware_version_id": "fw-3",
            "max_runtime": 600
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(busy.status(), StatusCode::CONFLICT);

    // Advance -> running.
    assert_eq!(standin.advance(id), "running");
    assert_eq!(standin.device_status(id), "running");

    // Stop -> 202 (stays running until advance). Second stop -> 409 stop_in_progress.
    let stop1 = client
        .post(format!("{base}/api/v1/devices/{id}/stop"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(stop1.status(), StatusCode::ACCEPTED);
    assert_eq!(standin.device_status(id), "running");

    let stop2 = client
        .post(format!("{base}/api/v1/devices/{id}/stop"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(stop2.status(), StatusCode::CONFLICT);

    // Advance -> shutdown. Stop when shutdown -> 202.
    assert_eq!(standin.advance(id), "shutdown");
    let stop3 = client
        .post(format!("{base}/api/v1/devices/{id}/stop"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(stop3.status(), StatusCode::ACCEPTED);

    // Runs list has the completed run.
    let runs: Vec<Value> = client
        .get(format!("{base}/api/v1/devices/{id}/runs"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["status"], "completed");

    // Patch live -> 400; delete live/base -> 400.
    let patch_live = client
        .patch(format!("{base}/api/v1/devices/{id}/snapshots/{live_sid}"))
        .bearer_auth(standin.token())
        .json(&json!({ "name": "nope" }))
        .send()
        .await
        .unwrap();
    assert_eq!(patch_live.status(), StatusCode::BAD_REQUEST);

    for protected in [base_sid, live_sid] {
        let del = client
            .delete(format!("{base}/api/v1/devices/{id}/snapshots/{protected}"))
            .bearer_auth(standin.token())
            .send()
            .await
            .unwrap();
        assert_eq!(del.status(), StatusCode::BAD_REQUEST);
    }

    // add_snapshot helper works and can be deleted.
    let custom = standin.add_snapshot(id, "custom");
    let del_custom = client
        .delete(format!("{base}/api/v1/devices/{id}/snapshots/{custom}"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(del_custom.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn accept_token_permits_extra_bearer_and_x_authorization() {
    let standin = RceStandIn::start().await;
    let client = no_redirect_client();
    let me_url = format!("{}/api/v1/user/me", standin.base_url());
    let sideload_url = format!(
        "{}/instance/missing/sideload/plugin_install",
        standin.base_url()
    );
    let extra = "made-up-extra-token-0001";

    let before = client.get(&me_url).bearer_auth(extra).send().await.unwrap();
    assert_eq!(before.status(), StatusCode::UNAUTHORIZED);

    let sideload_before = client
        .post(&sideload_url)
        .header("x-authorization", format!("Bearer {extra}"))
        .send()
        .await
        .unwrap();
    assert_eq!(sideload_before.status(), StatusCode::UNAUTHORIZED);

    standin.accept_token(extra);

    let after = client.get(&me_url).bearer_auth(extra).send().await.unwrap();
    assert_eq!(after.status(), StatusCode::OK);

    let default_still_ok = client
        .get(&me_url)
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(default_still_ok.status(), StatusCode::OK);

    let sideload_after = client
        .post(&sideload_url)
        .header("x-authorization", format!("Bearer {extra}"))
        .send()
        .await
        .unwrap();
    assert_eq!(sideload_after.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn set_snapshot_ready_updates_snapshot_field() {
    let standin = RceStandIn::start().await;
    let client = no_redirect_client();
    let device_id = standin.add_device("dev-1", "stb");
    let snap_id = standin.add_snapshot(device_id, "snap-1");
    let url = format!(
        "{}/api/v1/devices/{device_id}/snapshots/{snap_id}",
        standin.base_url()
    );

    standin.set_snapshot_ready(device_id, snap_id, false);
    let not_ready: Value = client
        .get(&url)
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(not_ready["ready"], false);

    standin.set_snapshot_ready(device_id, snap_id, true);
    let ready: Value = client
        .get(&url)
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ready["ready"], true);
}

#[tokio::test]
async fn ecp_apps_launch_and_active_app() {
    let standin = RceStandIn::start().await;
    let client = no_redirect_client();
    let base = standin.base_url();
    let id = standin.add_device("dev-1", "stb");
    standin.start_foreign_run(id, "00000000-0000-4000-8000-000000000001", "test-user");
    let uuid = standin.instance_uuid(id).expect("instance uuid");
    let ecp_base = format!("{base}/instance/{uuid}/api/v0/ports/8060/http");

    let apps = client
        .get(format!("{ecp_base}/query/apps"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(apps.contains("id=\"dev\" type=\"appl\""));
    assert!(apps.contains("id=\"11\" type=\"appl\""));
    assert!(apps.contains("id=\"tvinput.hdmi1\" type=\"tvin\""));

    let home = client
        .get(format!("{ecp_base}/query/active-app"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(home, "<active-app><app>Roku</app></active-app>");

    let launch_dev = client
        .post(format!("{ecp_base}/launch/dev?contentId=a+b&x=1"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(launch_dev.status(), StatusCode::OK);
    assert_eq!(
        standin.ecp_launches(id),
        vec![String::from("launch/dev?contentId=a+b&x=1")]
    );

    let active_dev = client
        .get(format!("{ecp_base}/query/active-app"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(active_dev.contains("id=\"dev\" type=\"appl\" version=\"1.0.0\""));

    let unknown = client
        .post(format!("{ecp_base}/launch/unknown"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    assert!(
        unknown
            .headers()
            .contains_key("x-envoy-upstream-service-time")
    );
    assert_eq!(standin.ecp_launches(id).len(), 1);
}

async fn write_all_raw(stream: &tokio::net::TcpStream, data: &[u8]) {
    let mut offset = 0;
    while offset < data.len() {
        stream.writable().await.expect("socket writable");
        match stream.try_write(&data[offset..]) {
            Ok(n) => offset += n,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(err) => panic!("socket write failed: {err}"),
        }
    }
}

async fn read_more_raw(stream: &tokio::net::TcpStream, buf: &mut Vec<u8>) {
    let mut chunk = [0u8; 256];
    loop {
        stream.readable().await.expect("socket readable");
        match stream.try_read(&mut chunk) {
            Ok(0) => panic!("unexpected EOF on socket"),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                return;
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(err) => panic!("socket read failed: {err}"),
        }
    }
}

async fn open_raw_ws(base_url: &str, path: &str, token: &str) -> (tokio::net::TcpStream, Vec<u8>) {
    let host = base_url.strip_prefix("http://").expect("http base URL");
    let stream = tokio::net::TcpStream::connect(host)
        .await
        .expect("connect TCP");
    let request = format!(
        "GET {path} HTTP/1.1\r\n\
         Host: {host}\r\n\
         Authorization: Bearer {token}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    );
    write_all_raw(&stream, request.as_bytes()).await;

    let mut buf = Vec::new();
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        read_more_raw(&stream, &mut buf).await;
    };
    let head = std::str::from_utf8(&buf[..header_end]).expect("UTF-8 HTTP head");
    assert!(head.starts_with("HTTP/1.1 101"), "unexpected head: {head}");
    buf.drain(..header_end);
    (stream, buf)
}

async fn read_small_binary_frame(stream: &tokio::net::TcpStream, buf: &mut Vec<u8>) -> Vec<u8> {
    while buf.len() < 2 {
        read_more_raw(stream, buf).await;
    }
    assert_eq!(buf[0], 0x82, "expected final binary frame");
    let len = usize::from(buf[1]);
    assert!(len < 126, "expected small unmasked frame");
    while buf.len() < 2 + len {
        read_more_raw(stream, buf).await;
    }
    let payload = buf[2..2 + len].to_vec();
    buf.drain(..2 + len);
    payload
}

async fn read_text_frame(stream: &tokio::net::TcpStream, buf: &mut Vec<u8>) -> String {
    while buf.len() < 2 {
        read_more_raw(stream, buf).await;
    }
    assert_eq!(buf[0], 0x81, "expected final text frame");
    let first_len = buf[1] & 0x7f;
    let (header_len, len) = match first_len {
        0..=125 => (2, usize::from(first_len)),
        126 => {
            while buf.len() < 4 {
                read_more_raw(stream, buf).await;
            }
            (4, usize::from(u16::from_be_bytes([buf[2], buf[3]])))
        }
        _ => panic!("unexpected frame length indicator: {first_len}"),
    };
    while buf.len() < header_len + len {
        read_more_raw(stream, buf).await;
    }
    let payload = std::str::from_utf8(&buf[header_len..header_len + len])
        .expect("UTF-8 text frame")
        .to_owned();
    buf.drain(..header_len + len);
    payload
}

#[tokio::test]
async fn push_port_data_delivers_binary_frames() {
    let standin = RceStandIn::start().await;
    let id = standin.add_device("dev-1", "stb");
    standin.start_foreign_run(id, "00000000-0000-4000-8000-000000000001", "test-user");
    let uuid = standin.instance_uuid(id).expect("instance uuid");
    let path = format!("/instance/{uuid}/api/v0/ports/8080");

    // A push with no open socket does nothing.
    standin.push_port_data(id, 8080, b"ignored");

    let (sock1, mut buf1) = open_raw_ws(&standin.base_url(), &path, standin.token()).await;
    let (sock2, mut buf2) = open_raw_ws(&standin.base_url(), &path, standin.token()).await;

    standin.push_port_data(id, 8080, b"hello");

    let frame1 = tokio::time::timeout(
        Duration::from_secs(2),
        read_small_binary_frame(&sock1, &mut buf1),
    )
    .await
    .expect("frame 1");
    let frame2 = tokio::time::timeout(
        Duration::from_secs(2),
        read_small_binary_frame(&sock2, &mut buf2),
    )
    .await
    .expect("frame 2");
    assert_eq!(frame1, b"hello");
    assert_eq!(frame2, b"hello");
}

#[tokio::test]
async fn device_ids_and_transition_helpers_track_state() {
    let standin = RceStandIn::start().await;
    assert!(standin.device_ids().is_empty());

    let id = standin.add_device("dev-1", "stb");
    assert_eq!(standin.device_ids(), vec![id]);
    assert!(!standin.device_in_transition(id));

    let client = no_redirect_client();
    let base = standin.base_url();
    let snaps: Vec<Value> = client
        .get(format!("{base}/api/v1/devices/{id}/snapshots"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let live_sid = snaps.iter().find(|s| s["live"] == true).unwrap()["id"]
        .as_i64()
        .unwrap();

    let start = client
        .post(format!("{base}/api/v1/devices/{id}/start"))
        .bearer_auth(standin.token())
        .json(&json!({
            "snapshot_id": live_sid,
            "firmware_version_id": "fw-3",
            "max_runtime": 600
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(start.status(), StatusCode::ACCEPTED);
    assert!(standin.device_in_transition(id));

    standin.advance(id);
    assert!(!standin.device_in_transition(id));

    let stop = client
        .post(format!("{base}/api/v1/devices/{id}/stop"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(stop.status(), StatusCode::ACCEPTED);
    assert!(standin.device_in_transition(id));

    standin.advance(id);
    assert!(!standin.device_in_transition(id));
}

#[tokio::test]
async fn set_start_run_hidden_omits_run_while_pending() {
    let standin = RceStandIn::start().await;
    standin.set_start_run_hidden(true);
    let id = standin.add_device("hidden-1", "stb");
    let client = no_redirect_client();
    let base = standin.base_url();

    let snaps: Vec<Value> = client
        .get(format!("{base}/api/v1/devices/{id}/snapshots"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let live_sid = snaps.iter().find(|s| s["live"] == true).unwrap()["id"]
        .as_i64()
        .unwrap();

    let started: Value = client
        .post(format!("{base}/api/v1/devices/{id}/start"))
        .bearer_auth(standin.token())
        .json(&json!({
            "snapshot_id": live_sid,
            "firmware_version_id": "fw-3",
            "max_runtime": 600
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(started["status"], "pending");
    assert!(started["running_device"].is_null());

    let shown: Value = client
        .get(format!("{base}/api/v1/devices/{id}"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(shown["running_device"].is_null());

    let listed: Vec<Value> = client
        .get(format!("{base}/api/v1/devices"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(listed[0]["running_device"].is_null());

    standin.advance(id);
    let running: Value = client
        .get(format!("{base}/api/v1/devices/{id}"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(running["status"], "running");
    assert!(running["running_device"].is_object());

    let active_runs: Vec<Value> = client
        .get(format!("{base}/api/v1/devices/{id}/runs"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(active_runs.is_empty());

    let run_id = running["running_device"]["id"].as_i64().unwrap();
    let stop = client
        .post(format!("{base}/api/v1/devices/{id}/stop"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(stop.status(), StatusCode::ACCEPTED);
    standin.advance(id);

    let ended_runs: Vec<Value> = client
        .get(format!("{base}/api/v1/devices/{id}/runs"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ended_runs[0]["instance_id"].as_i64(), Some(run_id));
}

#[tokio::test]
async fn set_ecp_limited_refuses_query_apps_only() {
    let standin = RceStandIn::start().await;
    let client = no_redirect_client();
    let base = standin.base_url();
    let id = standin.add_device("limited-1", "stb");
    standin.start_foreign_run(id, "00000000-0000-4000-8000-000000000001", "test-user");
    standin.set_ecp_limited(id, true);
    let uuid = standin.instance_uuid(id).expect("instance uuid");
    let ecp_base = format!("{base}/instance/{uuid}/api/v0/ports/8060/http");

    let apps = client
        .get(format!("{ecp_base}/query/apps"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(apps.status(), StatusCode::FORBIDDEN);
    let body: Value = apps.json().await.unwrap();
    assert_eq!(body["detail"], "ECP access is not permitted");

    let info = client
        .get(format!("{ecp_base}/query/device-info"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(info.status(), StatusCode::OK);

    let active = client
        .get(format!("{ecp_base}/query/active-app"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(active.status(), StatusCode::OK);

    let launch = client
        .post(format!("{ecp_base}/launch/dev"))
        .bearer_auth(standin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(launch.status(), StatusCode::OK);
}

#[tokio::test]
async fn end_run_sets_shutdown_records_run_and_broadcasts_state() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let standin = RceStandIn::start().await;
        let client = no_redirect_client();
        let base = standin.base_url();
        let id = standin.add_device("end-run-dev", "stb");

        // A device with no active run does not change.
        standin.end_run(id);
        assert_eq!(standin.device_status(id), "shutdown");

        standin.start_foreign_run(id, &standin.user_id(), "test-user");
        standin.set_instance_ready(id, true);
        let uuid = standin.instance_uuid(id).expect("instance uuid");

        let ws_path = format!("/api/v1/devices/{id}/ws");
        let (ws_stream, mut ws_buf) = open_raw_ws(&base, &ws_path, standin.token()).await;
        let initial: Value = serde_json::from_str(
            &tokio::time::timeout(
                Duration::from_secs(2),
                read_text_frame(&ws_stream, &mut ws_buf),
            )
            .await
            .expect("initial state frame"),
        )
        .expect("initial JSON");
        assert_eq!(initial["device"]["status"], "running");
        let initial_version = initial["state_version"].as_i64().expect("state_version");

        standin.end_run(id);
        assert_eq!(standin.device_status(id), "shutdown");

        let updated: Value = serde_json::from_str(
            &tokio::time::timeout(
                Duration::from_secs(2),
                read_text_frame(&ws_stream, &mut ws_buf),
            )
            .await
            .expect("shutdown state frame"),
        )
        .expect("updated JSON");
        assert_eq!(updated["device"]["status"], "shutdown");
        assert!(updated["state_version"].as_i64().expect("state_version") > initial_version);

        let readyz = client
            .get(format!("{base}/instance/{uuid}/api/v0/utils/readyz"))
            .bearer_auth(standin.token())
            .send()
            .await
            .expect("readyz request");
        assert_eq!(readyz.status(), StatusCode::NOT_FOUND);

        let runs: Vec<Value> = client
            .get(format!("{base}/api/v1/devices/{id}/runs"))
            .bearer_auth(standin.token())
            .send()
            .await
            .expect("runs request")
            .json()
            .await
            .expect("runs JSON");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["status"], "completed");
        assert_eq!(runs[0]["runtime"], 125);
        assert!(runs[0]["ended_at"].is_string());

        // A second call with no active run leaves the runs list unchanged.
        standin.end_run(id);
        let runs_after: Vec<Value> = client
            .get(format!("{base}/api/v1/devices/{id}/runs"))
            .bearer_auth(standin.token())
            .send()
            .await
            .expect("runs request after second end_run")
            .json()
            .await
            .expect("runs JSON after second end_run");
        assert_eq!(runs_after.len(), 1);
    })
    .await
    .expect("test within 60 s");
}

#[tokio::test]
async fn set_auto_advance_moves_started_and_stopped_devices() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let standin = RceStandIn::start().await;
        standin.set_auto_advance(Some(Duration::from_millis(50)));
        let client = no_redirect_client();
        let base = standin.base_url();
        let id = standin.add_device("auto-dev", "stb");

        let snaps: Vec<Value> = client
            .get(format!("{base}/api/v1/devices/{id}/snapshots"))
            .bearer_auth(standin.token())
            .send()
            .await
            .expect("snapshots request")
            .json()
            .await
            .expect("snapshots JSON");
        let live_sid = snaps.iter().find(|s| s["live"] == true).expect("live")["id"]
            .as_i64()
            .expect("live id");

        let start = client
            .post(format!("{base}/api/v1/devices/{id}/start"))
            .bearer_auth(standin.token())
            .json(&json!({
                "snapshot_id": live_sid,
                "firmware_version_id": "fw-3",
                "max_runtime": 600
            }))
            .send()
            .await
            .expect("start request");
        assert_eq!(start.status(), StatusCode::ACCEPTED);

        let deadline = Instant::now() + Duration::from_secs(5);
        while standin.device_status(id) != "running" {
            assert!(Instant::now() < deadline, "device did not reach running");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let uuid = standin.instance_uuid(id).expect("instance uuid");
        let readyz = client
            .get(format!("{base}/instance/{uuid}/api/v0/utils/readyz"))
            .bearer_auth(standin.token())
            .send()
            .await
            .expect("readyz request");
        assert_eq!(readyz.status(), StatusCode::OK);
        let input_ready: Value = client
            .get(format!("{base}/instance/{uuid}/api/v0/input/ready"))
            .bearer_auth(standin.token())
            .send()
            .await
            .expect("input ready request")
            .json()
            .await
            .expect("input ready JSON");
        assert_eq!(input_ready["ready"], json!(true));

        let stop = client
            .post(format!("{base}/api/v1/devices/{id}/stop"))
            .bearer_auth(standin.token())
            .send()
            .await
            .expect("stop request");
        assert_eq!(stop.status(), StatusCode::ACCEPTED);

        let deadline = Instant::now() + Duration::from_secs(5);
        while standin.device_status(id) != "shutdown" {
            assert!(Instant::now() < deadline, "device did not reach shutdown");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        standin.set_auto_advance(None);
        let restart = client
            .post(format!("{base}/api/v1/devices/{id}/start"))
            .bearer_auth(standin.token())
            .json(&json!({
                "snapshot_id": live_sid,
                "firmware_version_id": "fw-3",
                "max_runtime": 600
            }))
            .send()
            .await
            .expect("restart request");
        assert_eq!(restart.status(), StatusCode::ACCEPTED);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(standin.device_status(id), "pending");
    })
    .await
    .expect("test within 60 s");
}
