//! Integration tests for the device state WebSocket.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use rce_client::{
    ClientOptions, DeviceId, DeviceStatus, Endpoints, ErrorKind, FirmwareId, RceClient, Secret,
    StartRequest, select_snapshot,
};
use rv_testkit::rce::RceStandIn;
use serde_json::json;

fn make_client(base_url: &str, token: &str) -> RceClient {
    let options = ClientOptions {
        endpoints: Endpoints::test_server(base_url.parse().expect("valid stand-in URL")),
        timeout: Duration::from_secs(2),
        retry_delay: Duration::from_millis(10),
        ..ClientOptions::default()
    };
    RceClient::new(Secret::new(token), options).expect("create client")
}

#[tokio::test]
async fn initial_state_wait_for_and_dedup() {
    let standin = Arc::new(RceStandIn::start().await);
    let client = make_client(&standin.base_url(), standin.token());
    let id = DeviceId(standin.add_device("dev-1", "stb"));
    let snaps = client.list_snapshots(id).await.unwrap();
    let live = select_snapshot(&snaps, "live").unwrap().id;

    let mut stream = client.device_state(id).await.unwrap();
    let first = stream.next().await.unwrap().unwrap();
    assert_eq!(first.device.status, Some(DeviceStatus::Shutdown));
    assert!(first.state_version >= 1);

    // Check handshake logged the Authorization header.
    let ws_req = standin
        .requests()
        .into_iter()
        .find(|r| r.path == format!("/api/v1/devices/{id}/ws"))
        .expect("ws request recorded");
    assert_eq!(
        ws_req.authorization.as_deref(),
        Some(format!("Bearer {}", standin.token()).as_str())
    );

    // Push stale version then newer version.
    standin.push_state(id.0, first.state_version);
    standin.push_state(id.0, first.state_version - 1);
    standin.push_state(id.0, first.state_version + 5);
    let newer = stream.next().await.unwrap().unwrap();
    assert_eq!(newer.state_version, first.state_version + 5);

    // Start device and advance -> wait_for(Running).
    // Reset a fresh stream because push_state jumped last_version above device.state_version.
    stream.close().await.unwrap();

    let mut stream2 = client.device_state(id).await.unwrap();
    let _ = stream2.next().await.unwrap().unwrap();

    let standin_task = Arc::clone(&standin);
    let client_task = client.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        client_task
            .start_device(
                id,
                &StartRequest {
                    snapshot_id: live,
                    firmware_version_id: FirmwareId("fw-3".to_owned()),
                    max_runtime: 600,
                },
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        standin_task.advance(id.0);
    });

    let running = stream2
        .wait_for(DeviceStatus::Running, Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(running.status, Some(DeviceStatus::Running));
    stream2.close().await.unwrap();
}

#[tokio::test]
async fn timeout_close_and_errors() {
    let standin = Arc::new(RceStandIn::start().await);
    let client = make_client(&standin.base_url(), standin.token());
    let id = DeviceId(standin.add_device("dev-1", "stb"));

    // Timeout during wait_for.
    let mut stream = client.device_state(id).await.unwrap();
    let _ = stream.next().await.unwrap().unwrap();
    let err = stream
        .wait_for(DeviceStatus::Running, Duration::from_millis(200))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TimeLimit);
    assert_eq!(err.kind().exit_code(), 7);

    // Server closes socket during wait_for.
    let standin_close = Arc::clone(&standin);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        standin_close.close_state_sockets(id.0);
    });
    let closed_err = stream
        .wait_for(DeviceStatus::Running, Duration::from_secs(2))
        .await
        .unwrap_err();
    assert_eq!(closed_err.kind(), ErrorKind::Unavailable);
    assert!(stream.next().await.is_none());

    // Wrong token -> Auth (401 before upgrade).
    let bad = make_client(&standin.base_url(), "wrong-token");
    let auth_err = bad.device_state(id).await.unwrap_err();
    assert_eq!(auth_err.kind(), ErrorKind::Auth);

    // Unknown device -> upgrade accepted then close 1008 -> Auth once, then None.
    let mut unknown = client.device_state(DeviceId(9999)).await.unwrap();
    let err1008 = unknown.next().await.unwrap().unwrap_err();
    assert_eq!(err1008.kind(), ErrorKind::Auth);
    assert!(unknown.next().await.is_none());

    // fail_next 503 -> Unavailable.
    let ws_path = format!("/api/v1/devices/{id}/ws");
    standin.fail_next("GET", &ws_path, 503, json!({ "detail": "down" }), 1);
    let fail_err = client.device_state(id).await.unwrap_err();
    assert_eq!(fail_err.kind(), ErrorKind::Unavailable);
}
