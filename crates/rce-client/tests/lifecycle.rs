//! Integration tests for start, stop, runs, and snapshots in `RceClient`.
#![forbid(unsafe_code)]

use std::time::Duration;

use rce_client::{
    ClientOptions, DeviceId, DeviceStatus, Endpoints, ErrorKind, FirmwareId, RceClient, RunClass,
    RunStatus, Secret, SnapshotCreate, SnapshotUpdate, StartRequest, UserId, classify_run,
    select_snapshot,
};
use rv_testkit::rce::RceStandIn;
use serde_json::json;

fn make_client(base_url: &str, token: &str, timeout: Duration) -> RceClient {
    let options = ClientOptions {
        endpoints: Endpoints::test_server(base_url.parse().expect("valid stand-in URL")),
        timeout,
        retry_delay: Duration::from_millis(10),
        ..ClientOptions::default()
    };
    RceClient::new(Secret::new(token), options).expect("create client")
}

#[tokio::test]
async fn start_advance_secrets_and_busy() {
    let standin = RceStandIn::start().await;
    let client = make_client(&standin.base_url(), standin.token(), Duration::from_secs(2));
    let id = DeviceId(standin.add_device("dev-1", "stb"));
    let snaps = client.list_snapshots(id).await.unwrap();
    let live = select_snapshot(&snaps, "live").unwrap().id;

    let req = StartRequest {
        snapshot_id: live,
        firmware_version_id: FirmwareId("fw-3".to_owned()),
        max_runtime: 600,
    };
    let pending = client.start_device(id, &req).await.unwrap();
    assert_eq!(pending.status, Some(DeviceStatus::Pending));

    assert_eq!(standin.advance(id.0), "running");
    let running = client.device(id).await.unwrap();
    assert_eq!(running.status, Some(DeviceStatus::Running));
    let info = running.running_device.as_ref().expect("running_device");
    assert_eq!(info.id.0, 5001);
    assert!(info.instance_api_url.is_some());
    assert_eq!(info.janus_id, Some(7));

    let debug_text = format!("{running:?}");
    assert!(!debug_text.contains("made-up-pin"));
    assert!(!debug_text.contains("made-up-janus-secret"));
    assert!(!debug_text.contains("made-up-turn-credential"));

    let busy = client.start_device(id, &req).await.unwrap_err();
    assert_eq!(busy.kind(), ErrorKind::Busy);
    assert_eq!(busy.kind().exit_code(), 5);
}

#[tokio::test]
async fn start_and_stop_never_retry() {
    let standin = RceStandIn::start().await;
    let client = make_client(&standin.base_url(), standin.token(), Duration::from_secs(2));
    let id = DeviceId(standin.add_device("dev-1", "stb"));
    let snaps = client.list_snapshots(id).await.unwrap();
    let live = select_snapshot(&snaps, "live").unwrap().id;
    let req = StartRequest {
        snapshot_id: live,
        firmware_version_id: FirmwareId("fw-3".to_owned()),
        max_runtime: 600,
    };

    let start_path = format!("/api/v1/devices/{id}/start");
    standin.fail_next("POST", &start_path, 503, json!({ "detail": "down" }), 1);
    let err = client.start_device(id, &req).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unavailable);
    assert_eq!(standin.request_count("POST", &start_path), 1);

    let stop_path = format!("/api/v1/devices/{id}/stop");
    standin.fail_next("POST", &stop_path, 503, json!({ "detail": "down" }), 1);
    let stop_err = client.stop_device(id).await.unwrap_err();
    assert_eq!(stop_err.kind(), ErrorKind::Unavailable);
    assert_eq!(standin.request_count("POST", &stop_path), 1);

    let fast_client = make_client(
        &standin.base_url(),
        standin.token(),
        Duration::from_millis(400),
    );
    standin.delay_next("POST", &stop_path, Duration::from_millis(1500), 1);
    let timeout_err = fast_client.stop_device(id).await.unwrap_err();
    assert_eq!(timeout_err.kind(), ErrorKind::Unavailable);
    assert!(timeout_err.is_timeout());
    assert_eq!(standin.request_count("POST", &stop_path), 2);
}

#[tokio::test]
async fn start_limit_stop_advance_and_runs_retry() {
    let standin = RceStandIn::start().await;
    let client = make_client(&standin.base_url(), standin.token(), Duration::from_secs(2));
    let id = DeviceId(standin.add_device("dev-1", "stb"));
    let snaps = client.list_snapshots(id).await.unwrap();
    let live = select_snapshot(&snaps, "live").unwrap().id;

    let too_long = StartRequest {
        snapshot_id: live,
        firmware_version_id: FirmwareId("fw-3".to_owned()),
        max_runtime: 99_999,
    };
    let limit_err = client.start_device(id, &too_long).await.unwrap_err();
    assert_eq!(limit_err.kind(), ErrorKind::Invalid);
    assert_eq!(limit_err.api_code(), Some("max_runtime_exceeded"));

    let ok_req = StartRequest {
        max_runtime: 600,
        ..too_long
    };
    client.start_device(id, &ok_req).await.unwrap();
    standin.advance(id.0);

    client.stop_device(id).await.unwrap();
    let second_stop = client.stop_device(id).await.unwrap_err();
    assert_eq!(second_stop.kind(), ErrorKind::Busy);

    standin.advance(id.0);

    let runs_path = format!("/api/v1/devices/{id}/runs");
    standin.fail_next("GET", &runs_path, 503, json!({ "detail": "tmp" }), 1);
    let runs = client.runs(id).await.unwrap();
    assert_eq!(standin.request_count("GET", &runs_path), 2);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, RunStatus::Completed);
    assert_eq!(runs[0].runtime, 125);
}

#[tokio::test]
async fn snapshot_crud_and_foreign_run() {
    let standin = RceStandIn::start().await;
    let client = make_client(&standin.base_url(), standin.token(), Duration::from_secs(2));
    let id = DeviceId(standin.add_device("dev-1", "stb"));

    let initial = client.list_snapshots(id).await.unwrap();
    let live = select_snapshot(&initial, "live").unwrap().id;

    let created = client
        .create_snapshot(
            id,
            &SnapshotCreate {
                name: "clean".to_owned(),
                note: Some("before test".to_owned()),
                parent_id: Some(live),
                properties: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(created.name.as_deref(), Some("clean"));

    let read = client.snapshot(id, created.id).await.unwrap();
    assert_eq!(read.id, created.id);

    let updated = client
        .update_snapshot(
            id,
            created.id,
            &SnapshotUpdate {
                name: Some("clean-v2".to_owned()),
                note: Some(None),
                properties: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.name.as_deref(), Some("clean-v2"));
    assert_eq!(updated.note, None);

    client.delete_snapshot(id, created.id).await.unwrap();

    let del_live = client.delete_snapshot(id, live).await.unwrap_err();
    assert_eq!(del_live.kind(), ErrorKind::Invalid);

    // Foreign run classification.
    let foreign_id = "00000000-0000-4000-8000-000000000099";
    standin.start_foreign_run(id.0, foreign_id, "other-user");
    let dev = client.device(id).await.unwrap();
    let run_info = dev.running_device.as_ref().unwrap();
    assert_ne!(run_info.creator_id.0, standin.user_id());
    assert_eq!(
        classify_run(&run_info.creator_id, &UserId(standin.user_id()), false),
        RunClass::Foreign
    );
}
