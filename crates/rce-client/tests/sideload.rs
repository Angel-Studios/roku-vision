//! Integration tests for developer app sideload (install and delete).
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use rce_client::{
    ClientOptions, DeviceId, Endpoints, ErrorKind, FirmwareId, InstanceClient, RceClient, Secret,
    SideloadOutcome, SideloadRoutes, StartRequest, select_snapshot,
};
use rv_testkit::rce::RceStandIn;
use serde_json::json;

const DEV_PASSWORD: &str = "made-up-dev-password";

async fn setup_running() -> (Arc<RceStandIn>, RceClient, DeviceId, InstanceClient) {
    let standin = Arc::new(RceStandIn::start().await);
    let options = ClientOptions {
        endpoints: Endpoints::test_server(standin.base_url().parse().expect("valid URL")),
        timeout: Duration::from_secs(2),
        upload_timeout: Duration::from_secs(5),
        retry_delay: Duration::from_millis(10),
        record_dir: None,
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
    let instance = client
        .instance(dev.running_device.as_ref().unwrap())
        .unwrap();
    (standin, client, id, instance)
}

#[tokio::test]
async fn install_identical_bad_zip_and_delete() {
    let (standin, _client, id, instance) = setup_running().await;
    let uuid = standin.instance_uuid(id.0).unwrap();
    let pw = Secret::new(DEV_PASSWORD);
    let zip = Bytes::from_static(b"PK\x03\x04made-up-zip-content");

    let report = instance.sideload_install(zip.clone(), &pw).await.unwrap();
    assert_eq!(report.outcome, SideloadOutcome::Installed);
    assert_eq!(report.route, "/api/v0/ports/80/http/plugin_install");
    assert_eq!(standin.installed_app(id.0).as_deref(), Some(zip.as_ref()));

    // Verify probe and upload headers.
    let path = format!("/instance/{uuid}/api/v0/ports/80/http/plugin_install");
    let posts: Vec<_> = standin
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == path)
        .collect();
    assert_eq!(posts.len(), 2);
    assert!(posts[0].authorization.is_none());
    assert!(posts[0].x_authorization.is_some());
    assert!(
        posts[1]
            .authorization
            .as_deref()
            .is_some_and(|h| h.starts_with("Digest "))
    );
    assert!(posts[1].x_authorization.is_some());

    // Identical bytes -> Identical.
    let same = instance.sideload_install(zip, &pw).await.unwrap();
    assert_eq!(same.outcome, SideloadOutcome::Identical);

    // Bad zip -> Failed.
    let bad = instance
        .sideload_install(Bytes::from_static(b"not-a-zip"), &pw)
        .await
        .unwrap_err();
    assert_eq!(bad.kind(), ErrorKind::Failed);
    assert!(bad.message().contains("Install Failure"));

    // Delete -> Deleted and app removed.
    let del = instance.sideload_delete(&pw).await.unwrap();
    assert_eq!(del.outcome, SideloadOutcome::Deleted);
    assert_eq!(standin.installed_app(id.0), None);
}

#[tokio::test]
async fn fallback_route_and_custom_no_fallback() {
    let (standin, _client, id, instance) = setup_running().await;
    standin.set_guide_sideload_route(false);
    let pw = Secret::new(DEV_PASSWORD);
    let zip = Bytes::from_static(b"PK\x03\x04fallback-zip");

    let report = instance.sideload_install(zip.clone(), &pw).await.unwrap();
    assert_eq!(report.outcome, SideloadOutcome::Installed);
    assert_eq!(report.route, "/sideload/plugin_install");
    assert_eq!(standin.installed_app(id.0).as_deref(), Some(zip.as_ref()));

    let no_fallback = instance.with_sideload_routes(SideloadRoutes {
        primary: "/api/v0/ports/80/http/plugin_install".to_owned(),
        fallback: None,
    });
    let err = no_fallback.sideload_install(zip, &pw).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
    assert!(
        err.message()
            .contains("/api/v0/ports/80/http/plugin_install")
    );
}

#[tokio::test]
async fn auth_errors_and_no_upload_retry() {
    let (standin, client, id, instance) = setup_running().await;
    let uuid = standin.instance_uuid(id.0).unwrap();
    let zip = Bytes::from_static(b"PK\x03\x04zip");

    // Wrong dev password -> DeviceRefused (exit code 9), no secret leaked.
    standin.set_dev_password(id.0, "other-secret-pw");
    let wrong_pw = "wrong-secret-pw";
    let pw_err = instance
        .sideload_install(zip.clone(), &Secret::new(wrong_pw))
        .await
        .unwrap_err();
    assert_eq!(pw_err.kind(), ErrorKind::DeviceRefused);
    assert_eq!(pw_err.kind().exit_code(), 9);
    assert!(!format!("{pw_err:?}").contains(wrong_pw));
    assert!(!format!("{pw_err:?}").contains(standin.token()));
    standin.set_dev_password(id.0, DEV_PASSWORD);

    // Wrong API token -> Auth.
    let bad_token_client = RceClient::new(
        Secret::new("wrong-api-token"),
        ClientOptions {
            endpoints: Endpoints::test_server(standin.base_url().parse().unwrap()),
            ..ClientOptions::default()
        },
    )
    .unwrap();
    let dev = client.device(id).await.unwrap();
    let bad_inst = bad_token_client
        .instance(dev.running_device.as_ref().unwrap())
        .unwrap();
    let tok_err = bad_inst
        .sideload_install(zip.clone(), &Secret::new(DEV_PASSWORD))
        .await
        .unwrap_err();
    assert_eq!(tok_err.kind(), ErrorKind::Auth);

    // 503 on upload (2nd POST): delay probe, queue fail_next before upload, verify 1 upload (no retry).
    let path = format!("/instance/{uuid}/api/v0/ports/80/http/plugin_install");
    let before = standin.request_count("POST", &path);
    standin.delay_next("POST", &path, Duration::from_millis(150), 1);
    let standin_task = Arc::clone(&standin);
    let path_task = path.clone();
    tokio::spawn(async move {
        while standin_task.request_count("POST", &path_task) == before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        standin_task.fail_next("POST", &path_task, 503, json!({ "detail": "down" }), 1);
    });

    let upload_err = instance
        .sideload_install(zip, &Secret::new(DEV_PASSWORD))
        .await
        .unwrap_err();
    assert_eq!(upload_err.kind(), ErrorKind::Unavailable);
    assert_eq!(standin.request_count("POST", &path) - before, 2);
}

#[tokio::test]
async fn gone_instance_returns_unavailable() {
    let (standin, client, id, instance) = setup_running().await;
    client.stop_device(id).await.unwrap();
    standin.advance(id.0);

    let err = instance
        .sideload_install(
            Bytes::from_static(b"PK\x03\x04zip"),
            &Secret::new(DEV_PASSWORD),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unavailable);
    assert_eq!(err.message(), "the instance is not available");
}
