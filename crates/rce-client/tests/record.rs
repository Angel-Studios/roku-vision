//! Integration tests for the answer record function of `rce-client`.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::Bytes;
use rce_client::{
    ClientOptions, ConsolePort, DeviceId, Endpoints, ErrorKind, FirmwareId, Key, RceClient, Secret,
    StartRequest, select_snapshot,
};
use rv_testkit::rce::RceStandIn;
use serde_json::{Value, json};
use tempfile::tempdir;

fn make_client(standin: &RceStandIn, record_dir: Option<PathBuf>) -> RceClient {
    let options = ClientOptions {
        endpoints: Endpoints::test_server(standin.base_url().parse().expect("valid stand-in URL")),
        timeout: Duration::from_secs(2),
        upload_timeout: Duration::from_secs(5),
        retry_delay: Duration::from_millis(10),
        record_dir,
    };
    RceClient::new(Secret::new(standin.token()), options).expect("create client")
}

fn list_files(dir: &Path) -> Vec<PathBuf> {
    if !dir.exists() {
        return Vec::new();
    }
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .expect("read record dir")
        .map(|entry| entry.expect("dir entry").path())
        .collect();
    files.sort();
    files
}

fn read_record(path: &Path) -> Value {
    let text = fs::read_to_string(path).expect("read record file");
    serde_json::from_str(&text).expect("parse record JSON")
}

fn clear_dir(dir: &Path) {
    if dir.exists() {
        for path in list_files(dir) {
            fs::remove_file(path).expect("remove record file");
        }
    }
}

fn assert_no_secrets(dir: &Path, token: &str) {
    for path in list_files(dir) {
        let text = fs::read_to_string(&path).expect("read record text");
        assert!(
            !text.contains(token),
            "record {} holds the API token",
            path.display()
        );
        assert!(
            !text.contains("Bearer"),
            "record {} holds the word Bearer",
            path.display()
        );
    }
}

#[tokio::test]
async fn no_folder_writes_nothing_and_user_me_records_core_json() {
    let standin = RceStandIn::start().await;
    let tmp = tempdir().expect("temp dir");
    let rec_dir = tmp.path().join("records");

    let quiet = make_client(&standin, None);
    let _ = quiet.user_me().await.expect("user_me without record_dir");
    assert!(!rec_dir.exists());

    let client = make_client(&standin, Some(rec_dir.clone()));
    let user = client.user_me().await.expect("user_me with record_dir");
    assert_eq!(user.id.0, standin.user_id());

    let files = list_files(&rec_dir);
    assert_eq!(files.len(), 1);
    let name = files[0]
        .file_name()
        .and_then(|n| n.to_str())
        .expect("UTF-8 file name");
    let parts: Vec<&str> = name.splitn(5, '-').collect();
    assert_eq!(parts.len(), 5, "file name: {name}");
    assert_eq!(parts[0].len(), 13);
    assert!(parts[0].bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(parts[1], std::process::id().to_string());
    assert!(parts[2].len() >= 4 && parts[2].bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(parts[3], "GET");
    assert_eq!(parts[4], "_api_v1_user_me.json");

    let rec = read_record(&files[0]);
    assert_eq!(rec["api"], "core");
    assert_eq!(rec["method"], "GET");
    assert_eq!(rec["route"], "/api/v1/user/me");
    assert_eq!(rec["status"], 200);
    assert!(rec["body"].is_object());
    assert_eq!(rec["body"]["id"], standin.user_id());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let dir_mode = fs::metadata(&rec_dir)
            .expect("dir metadata")
            .permissions()
            .mode()
            & 0o777;
        let file_mode = fs::metadata(&files[0])
            .expect("file metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }

    assert_no_secrets(&rec_dir, standin.token());
}

#[tokio::test]
async fn records_routes_errors_instance_and_state_ws_and_skips_excluded() {
    let standin = RceStandIn::start().await;
    let tmp = tempdir().expect("temp dir");
    let rec_dir = tmp.path().join("records");

    let setup = make_client(&standin, None);
    let id = DeviceId(standin.add_device("dev-rec", "stb"));
    let snaps = setup.list_snapshots(id).await.expect("list snapshots");
    let live = select_snapshot(&snaps, "live").expect("live snap").id;
    let _ = setup
        .start_device(
            id,
            &StartRequest {
                snapshot_id: live,
                firmware_version_id: FirmwareId("fw-3".to_owned()),
                max_runtime: 600,
            },
        )
        .await
        .expect("start device");
    standin.advance(id.0);
    standin.set_instance_ready(id.0, true);
    let dev = setup.device(id).await.expect("device");
    let running = dev.running_device.as_ref().expect("running_device");

    let client = make_client(&standin, Some(rec_dir.clone()));
    let instance = client.instance(running).expect("instance");

    // Device route normalization (including explicit ID 101).
    let _ = client.device(DeviceId(101)).await;
    let files = list_files(&rec_dir);
    assert_eq!(files.len(), 1);
    let rec = read_record(&files[0]);
    assert_eq!(rec["route"], "/api/v1/devices/{device_id}");
    assert!(
        files[0]
            .file_name()
            .and_then(|n| n.to_str())
            .expect("name")
            .ends_with("-GET-_api_v1_devices_device_id.json")
    );
    clear_dir(&rec_dir);

    // Snapshot route normalization.
    let _ = client.snapshot(id, live).await.expect("snapshot");
    let files = list_files(&rec_dir);
    assert_eq!(files.len(), 1);
    assert_eq!(
        read_record(&files[0])["route"],
        "/api/v1/devices/{device_id}/snapshots/{snapshot_id}"
    );
    clear_dir(&rec_dir);

    // Error answer (409).
    let err_path = format!("/api/v1/devices/{id}");
    standin.fail_next("GET", &err_path, 409, json!({ "detail": "busy-now" }), 1);
    let err = client.device(id).await.expect_err("expected 409");
    assert_eq!(err.kind(), ErrorKind::Busy);
    let files = list_files(&rec_dir);
    assert_eq!(files.len(), 1);
    let rec = read_record(&files[0]);
    assert_eq!(rec["status"], 409);
    assert_eq!(rec["body"]["detail"], "busy-now");
    clear_dir(&rec_dir);

    // Readiness and key press answers.
    assert!(instance.readyz().await.expect("readyz"));
    assert!(instance.input_ready().await.expect("input_ready"));
    instance
        .key_press(&Key::named("Home").expect("key"))
        .await
        .expect("key_press");
    let files = list_files(&rec_dir);
    assert_eq!(files.len(), 3);
    let recs: Vec<Value> = files.iter().map(|p| read_record(p)).collect();
    assert!(recs.iter().any(|r| {
        r["api"] == "instance"
            && r["method"] == "GET"
            && r["route"] == "/instance/{instance_uuid}/api/v0/utils/readyz"
            && r["status"] == 200
    }));
    assert!(recs.iter().any(|r| {
        r["api"] == "instance"
            && r["method"] == "GET"
            && r["route"] == "/instance/{instance_uuid}/api/v0/input/ready"
            && r["status"] == 200
    }));
    assert!(recs.iter().any(|r| {
        r["api"] == "instance"
            && r["method"] == "POST"
            && r["route"] == "/instance/{instance_uuid}/api/v0/input/keypress/{key}"
    }));
    assert_no_secrets(&rec_dir, standin.token());
    clear_dir(&rec_dir);

    // ECP answer keeps XML body for caller and records it as a string.
    let ecp = instance.ecp_get("query/device-info").await.expect("ecp");
    let ecp_text = std::str::from_utf8(&ecp.body).expect("UTF-8 XML");
    assert!(ecp_text.contains("<device-info>"));
    let files = list_files(&rec_dir);
    assert_eq!(files.len(), 1);
    let rec = read_record(&files[0]);
    assert_eq!(rec["api"], "instance");
    assert_eq!(rec["method"], "GET");
    assert_eq!(rec["status"], 200);
    assert_eq!(rec["body"], ecp_text);
    clear_dir(&rec_dir);

    // State WebSocket message gives method WS and status 101.
    let mut stream = client.device_state(id).await.expect("device_state");
    let msg = stream.next().await.expect("some").expect("state msg");
    assert!(msg.state_version >= 1);
    stream.close().await.expect("close");
    let files = list_files(&rec_dir);
    assert_eq!(files.len(), 1);
    let rec = read_record(&files[0]);
    assert_eq!(rec["api"], "core");
    assert_eq!(rec["method"], "WS");
    assert_eq!(rec["status"], 101);
    assert_eq!(rec["route"], "/api/v1/devices/{device_id}/ws");
    assert!(rec["body"]["device"].is_object());
    assert_no_secrets(&rec_dir, standin.token());
    clear_dir(&rec_dir);

    // Sideload, console port, and firmware log write no file.
    let pw = Secret::new("made-up-dev-password");
    let zip = Bytes::from_static(b"PK\x03\x04made-up-zip");
    let _ = instance.sideload_install(zip, &pw).await.expect("install");
    let _ = instance.sideload_delete(&pw).await.expect("delete");
    let mut console = instance
        .console(ConsolePort::BRIGHTSCRIPT)
        .await
        .expect("console");
    let _ = console.recv().await;
    console.close().await.expect("close console");
    let mut fw = instance.firmware_log(true).await.expect("firmware log");
    let _ = fw.recv().await;
    fw.close().await.expect("close firmware log");
    assert!(list_files(&rec_dir).is_empty());
}

#[tokio::test]
async fn skips_large_body_ignores_write_failure_and_separates_two_clients() {
    let standin = RceStandIn::start().await;
    let tmp = tempdir().expect("temp dir");

    // Two clients in one process write different file names.
    let shared_dir = tmp.path().join("shared");
    let client_a = make_client(&standin, Some(shared_dir.clone()));
    let client_b = make_client(&standin, Some(shared_dir.clone()));
    let _ = client_a.user_me().await.expect("client a");
    let _ = client_b.user_me().await.expect("client b");
    let names: BTreeSet<String> = list_files(&shared_dir)
        .into_iter()
        .map(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .expect("name")
                .to_owned()
        })
        .collect();
    assert_eq!(names.len(), 2);

    // Body above 1 MiB is not recorded.
    let big_dir = tmp.path().join("big");
    let big_client = make_client(&standin, Some(big_dir.clone()));
    let huge = "a".repeat(1024 * 1024 + 64);
    standin.fail_next("GET", "/api/v1/user/me", 400, json!({ "detail": huge }), 1);
    let _ = big_client.user_me().await.expect_err("expected 400");
    assert!(list_files(&big_dir).is_empty());

    // A write failure (record_dir is a regular file) does not fail the operation.
    let not_a_dir = tmp.path().join("file-not-dir");
    fs::write(&not_a_dir, "occupied").expect("write marker file");
    let bad_client = make_client(&standin, Some(not_a_dir));
    let user = bad_client
        .user_me()
        .await
        .expect("write failure must not fail call");
    assert_eq!(user.id.0, standin.user_id());
}
