//! Integration tests for change and wait operations of [`rv_engine::Account`].
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rce_client::{ClientOptions, DeviceId, FirmwareId, RceClient, SnapshotId, StartRequest};
use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, DeviceKind, DeviceState, Endpoints, ErrorKind, NewDevice, ProtectList,
    Secret,
};
use rv_testkit::rce::RceStandIn;
use serde_json::json;
use tempfile::TempDir;
use url::Url;

fn make_account(standin: &RceStandIn, journal_path: PathBuf) -> Account {
    let url = Url::parse(&standin.base_url()).expect("stand-in URL");
    let options = AccountOptions {
        endpoints: Endpoints::test_server(url),
        profile: String::from("default"),
        protect: ProtectList::default(),
        default_max_runtime: DEFAULT_MAX_RUNTIME,
        journal_path,
        request_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(50),
        start_run_wait: START_RUN_WAIT,
        record_dir: None,
    };
    Account::new(Secret::new(standin.token()), options).expect("create account")
}

fn raw_client(standin: &RceStandIn) -> RceClient {
    let url = Url::parse(&standin.base_url()).expect("stand-in URL");
    RceClient::new(
        Secret::new(standin.token()),
        ClientOptions {
            endpoints: Endpoints::test_server(url),
            ..ClientOptions::default()
        },
    )
    .expect("raw client")
}

async fn start_pending(standin: &RceStandIn, account: &Account, device_id: i64, name: &str) {
    let snapshots = account.snapshots(name).await.expect("snapshots");
    let live_id = snapshots.iter().find(|s| s.live).expect("live").id;
    raw_client(standin)
        .start_device(
            DeviceId(device_id),
            &StartRequest {
                snapshot_id: SnapshotId(live_id),
                firmware_version_id: FirmwareId(String::from("fw-3")),
                max_runtime: 600,
            },
        )
        .await
        .expect("start pending");
}

#[tokio::test]
async fn create_rename_and_set_device_note() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = make_account(&standin, dir.path().join("journal.json"));

    let empty_err = account
        .create_device(NewDevice {
            name: String::from("   "),
            kind: DeviceKind::Tv,
            note: None,
        })
        .await
        .expect_err("empty name");
    assert_eq!(empty_err.kind(), ErrorKind::Usage);
    assert!(standin.requests().is_empty());

    let created = account
        .create_device(NewDevice {
            name: String::from("living-tv"),
            kind: DeviceKind::Tv,
            note: Some(String::from("first note")),
        })
        .await
        .expect("create device");
    assert_eq!(created.name, "living-tv");
    assert_eq!(created.device_type, "tv");
    assert_eq!(created.note.as_deref(), Some("first note"));

    let renamed = account
        .rename_device("living-tv", "den-tv")
        .await
        .expect("rename device");
    assert_eq!(renamed.name, "den-tv");
    let old_err = account
        .device("living-tv")
        .await
        .expect_err("old name gone");
    assert_eq!(old_err.kind(), ErrorKind::NotFound);

    let with_note = account
        .set_device_note("den-tv", Some("updated"))
        .await
        .expect("set note");
    assert_eq!(with_note.note.as_deref(), Some("updated"));

    let cleared = account
        .set_device_note("den-tv", None)
        .await
        .expect("clear note");
    assert_eq!(cleared.note, None);

    let patches: Vec<_> = standin
        .requests()
        .into_iter()
        .filter(|req| req.method == "PATCH")
        .collect();
    let last_body = String::from_utf8(patches.last().expect("patch").body.clone()).unwrap();
    assert!(
        last_body.contains("\"note\":null"),
        "patch body: {last_body}"
    );
}

#[tokio::test]
async fn wait_device_via_websocket_and_time_limit() {
    let standin = Arc::new(RceStandIn::start().await);
    let dir = TempDir::new().expect("temp dir");
    let journal = dir.path().join("journal.json");
    let account = make_account(&standin, journal.clone());
    let id = standin.add_device("ws-box", "stb");

    let other_err = account
        .wait_device("ws-box", DeviceState::Other, Duration::from_millis(50))
        .await
        .expect_err("other rejected");
    assert_eq!(other_err.kind(), ErrorKind::Usage);

    let timeout_err = account
        .wait_device("ws-box", DeviceState::Running, Duration::from_millis(200))
        .await
        .expect_err("times out while shutdown");
    assert_eq!(timeout_err.kind(), ErrorKind::TimeLimit);

    start_pending(&standin, &account, id, "ws-box").await;
    let ws_path = format!("/api/v1/devices/{id}/ws");
    let before_ws = standin.request_count("GET", &ws_path);

    let wait_account = make_account(&standin, journal);
    let handle = tokio::spawn(async move {
        wait_account
            .wait_device("ws-box", DeviceState::Running, Duration::from_secs(5))
            .await
    });

    while standin.request_count("GET", &ws_path) == before_ws {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    standin.advance(id);

    let ready = handle.await.expect("task join").expect("wait ends running");
    assert_eq!(ready.status, DeviceState::Running);
}

#[tokio::test]
async fn wait_device_uses_poll_fallback_when_websocket_fails() {
    let standin = Arc::new(RceStandIn::start().await);
    let dir = TempDir::new().expect("temp dir");
    let journal = dir.path().join("journal.json");
    let account = make_account(&standin, journal.clone());
    let id = standin.add_device("poll-box", "stb");

    start_pending(&standin, &account, id, "poll-box").await;
    standin.fail_next(
        "GET",
        &format!("/api/v1/devices/{id}/ws"),
        503,
        json!({ "detail": "ws unavailable" }),
        1,
    );

    let wait_account = make_account(&standin, journal);
    let handle = tokio::spawn(async move {
        wait_account
            .wait_device("poll-box", DeviceState::Running, Duration::from_secs(5))
            .await
    });

    tokio::time::sleep(Duration::from_millis(120)).await;
    standin.advance(id);

    let ready = handle
        .await
        .expect("task join")
        .expect("poll wait ends running");
    assert_eq!(ready.status, DeviceState::Running);
}

#[tokio::test]
async fn snapshot_create_rename_delete_and_wait() {
    let standin = Arc::new(RceStandIn::start().await);
    let dir = TempDir::new().expect("temp dir");
    let journal = dir.path().join("journal.json");
    let account = make_account(&standin, journal.clone());
    let id = standin.add_device("snap-box", "stb");

    let empty_err = account
        .create_snapshot("snap-box", "  ", None)
        .await
        .expect_err("empty snapshot name");
    assert_eq!(empty_err.kind(), ErrorKind::Usage);

    let created = account
        .create_snapshot("snap-box", "before", Some("clean"))
        .await
        .expect("create snapshot");
    assert_eq!(created.name.as_deref(), Some("before"));
    assert_eq!(created.note.as_deref(), Some("clean"));

    let renamed = account
        .rename_snapshot("snap-box", "before", "after")
        .await
        .expect("rename snapshot");
    assert_eq!(renamed.name.as_deref(), Some("after"));

    standin.set_snapshot_ready(id, created.id, false);
    let timeout_err = account
        .wait_snapshot("snap-box", "after", Duration::from_millis(200))
        .await
        .expect_err("snapshot stays not ready");
    assert_eq!(timeout_err.kind(), ErrorKind::TimeLimit);

    let standin_ref = Arc::clone(&standin);
    let snap_id = created.id;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        standin_ref.set_snapshot_ready(id, snap_id, true);
    });
    let wait_account = make_account(&standin, journal);
    let waited = wait_account
        .wait_snapshot("snap-box", "after", Duration::from_secs(5))
        .await
        .expect("snapshot becomes ready");
    assert_eq!(waited.ready, Some(true));

    let live_err = account
        .delete_snapshot("snap-box", "live")
        .await
        .expect_err("cannot delete live");
    assert_eq!(live_err.kind(), ErrorKind::Invalid);

    let deleted = account
        .delete_snapshot("snap-box", &created.id.to_string())
        .await
        .expect("delete snapshot");
    assert_eq!(deleted.device_id, id);
    assert_eq!(deleted.snapshot.id, created.id);
    assert_eq!(deleted.snapshot.name.as_deref(), Some("after"));
}
