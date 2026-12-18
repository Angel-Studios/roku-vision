//! Integration tests for the Instance API client.
#![forbid(unsafe_code)]

use std::time::Duration;

use rce_client::{
    ClientOptions, DeviceId, Endpoints, ErrorKind, FirmwareId, InstanceClient, Key, RceClient,
    RunningDevice, Secret, StartRequest, select_snapshot,
};
use rv_testkit::rce::RceStandIn;
use serde_json::json;

async fn setup_running() -> (RceStandIn, RceClient, DeviceId, InstanceClient) {
    let standin = RceStandIn::start().await;
    let options = ClientOptions {
        endpoints: Endpoints::test_server(standin.base_url().parse().expect("valid URL")),
        timeout: Duration::from_secs(2),
        retry_delay: Duration::from_millis(10),
        ..ClientOptions::default()
    };
    let client = RceClient::new(Secret::new(standin.token()), options).unwrap();
    let id = DeviceId(standin.add_device("dev-1", "stb"));
    let snaps = client.list_snapshots(id).await.unwrap();
    let live = select_snapshot(&snaps, "live").unwrap().id;
    client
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
    standin.advance(id.0);
    let dev = client.device(id).await.unwrap();
    let running = dev.running_device.as_ref().expect("running_device");
    let instance = client.instance(running).unwrap();
    (standin, client, id, instance)
}

#[tokio::test]
async fn readiness_keys_and_combo() {
    let (standin, _client, id, instance) = setup_running().await;
    let uuid = standin.instance_uuid(id.0).expect("instance uuid");

    assert!(!instance.readyz().await.unwrap());
    assert!(!instance.input_ready().await.unwrap());

    standin.set_instance_ready(id.0, true);
    assert!(instance.readyz().await.unwrap());
    assert!(instance.input_ready().await.unwrap());

    instance
        .key_press(&Key::named("Home").unwrap())
        .await
        .unwrap();
    instance.key_down(&Key::literal('a')).await.unwrap();
    instance.key_up(&Key::literal('a')).await.unwrap();
    instance.key_press(&Key::literal('€')).await.unwrap();
    instance.key_press(&Key::literal('/')).await.unwrap();

    assert_eq!(
        standin.keys(id.0),
        vec![
            ("keypress".to_owned(), "Home".to_owned()),
            ("keydown".to_owned(), "Lit_a".to_owned()),
            ("keyup".to_owned(), "Lit_a".to_owned()),
            ("keypress".to_owned(), "Lit_%E2%82%AC".to_owned()),
            ("keypress".to_owned(), "Lit_%2F".to_owned()),
        ]
    );

    // Key with 503 does not retry.
    let key_path = format!("/instance/{uuid}/api/v0/input/keypress/Back");
    standin.fail_next("POST", &key_path, 503, json!({ "detail": "down" }), 1);
    let err = instance
        .key_press(&Key::named("Back").unwrap())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unavailable);
    assert_eq!(standin.request_count("POST", &key_path), 1);

    // Developer settings combo.
    instance.developer_settings_combo().await.unwrap();
}

#[tokio::test]
async fn ecp_routes_validation_and_retry() {
    let (standin, _client, id, instance) = setup_running().await;
    let uuid = standin.instance_uuid(id.0).expect("instance uuid");
    standin.set_instance_ready(id.0, true);

    let info = instance.ecp_get("query/device-info").await.unwrap();
    assert_eq!(info.status, 200);
    assert_eq!(info.content_type.as_deref(), Some("text/xml"));
    assert!(
        std::str::from_utf8(&info.body)
            .unwrap()
            .contains("Test Device")
    );

    let apps = instance.ecp_get("/query/apps").await.unwrap();
    assert_eq!(apps.status, 200);

    let launched = instance
        .ecp_post("launch/dev?contentId=abc", None)
        .await
        .unwrap();
    assert_eq!(launched.status, 200);
    let launch_req = standin
        .requests()
        .into_iter()
        .find(|r| r.path == format!("/instance/{uuid}/api/v0/ports/8060/http/launch/dev"))
        .expect("launch request");
    assert_eq!(launch_req.query.as_deref(), Some("contentId=abc"));

    // ECP refused -> DeviceRefused (exit code 9).
    standin.set_ecp_refused(id.0, true);
    let refused = instance.ecp_get("query/device-info").await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::DeviceRefused);
    assert_eq!(refused.kind().exit_code(), 9);
    assert!(refused.message().contains("Control by mobile apps"));
    standin.set_ecp_refused(id.0, false);

    // Invalid paths -> no request sent.
    let before = standin.requests().len();
    assert_eq!(
        instance.ecp_get("../x").await.unwrap_err().kind(),
        ErrorKind::Invalid
    );
    assert_eq!(
        instance.ecp_get("").await.unwrap_err().kind(),
        ErrorKind::Invalid
    );
    assert_eq!(standin.requests().len(), before);

    // ecp_get retries once on 503.
    let active_path = format!("/instance/{uuid}/api/v0/ports/8060/http/query/active-app");
    standin.fail_next("GET", &active_path, 503, json!({ "detail": "tmp" }), 1);
    let active = instance.ecp_get("query/active-app").await.unwrap();
    assert_eq!(active.status, 200);
    assert_eq!(standin.request_count("GET", &active_path), 2);
}

#[tokio::test]
async fn gateway_404_and_untrusted_instance_host() {
    let (standin, client, id, instance) = setup_running().await;
    standin.set_instance_ready(id.0, true);

    client.stop_device(id).await.unwrap();
    standin.advance(id.0);

    assert!(!instance.readyz().await.unwrap());
    let key_err = instance
        .key_press(&Key::named("Home").unwrap())
        .await
        .unwrap_err();
    assert_eq!(key_err.kind(), ErrorKind::Unavailable);

    let evil: RunningDevice = serde_json::from_value(json!({
        "id": 9999,
        "instance_uuid": "00000000-0000-4000-9000-000000009999",
        "creator_id": standin.user_id(),
        "created_at": "2026-01-01T00:00:00Z",
        "instance_api_url": "https://evil.example.com/instance/00000000-0000-4000-9000-000000009999",
        "max_runtime": 600,
        "snapshot_id": 1002
    }))
    .unwrap();
    let err = client.instance(&evil).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::UntrustedHost);
}
