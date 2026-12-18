//! Decode the redacted live RCE answers of live check 1 with the public wire types.
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;

use rce_client::{
    Device, DeviceStateMessage, DeviceStatus, InputReady, Run, RunId, Snapshot, TrialStatus, User,
    UserId,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
struct RecordedAnswer {
    #[allow(dead_code)]
    api: String,
    method: String,
    route: String,
    status: u16,
    #[allow(dead_code)]
    content_type: Option<String>,
    body: Value,
}

#[test]
fn decode_recorded_live_check_1_answers() {
    let dir = rv_testkit::recorded_dir();
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", dir.display()))
        .map(|entry| entry.expect("dir entry").path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .collect();
    files.sort();
    assert!(
        files.len() >= 21,
        "expected at least 21 recorded files in {}, got {}",
        dir.display(),
        files.len()
    );

    let mut user_id: Option<UserId> = None;
    let mut saw_start = false;
    let mut saw_stop = false;
    let mut saw_ws = false;
    let mut saw_limited_apps = false;
    let mut running_run_id: Option<RunId> = None;
    let mut active_runs: Option<Vec<Run>> = None;
    let mut ended_runs: Option<Vec<Run>> = None;

    for path in files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("<unknown>");
        let raw =
            fs::read_to_string(&path).unwrap_or_else(|err| panic!("cannot read {name}: {err}"));
        let record: RecordedAnswer = serde_json::from_str(&raw)
            .unwrap_or_else(|err| panic!("cannot parse envelope of {name}: {err}"));

        match (record.method.as_str(), record.route.as_str(), record.status) {
            ("GET", "/api/v1/user/me", 200) => {
                let user: User = serde_json::from_value(record.body)
                    .unwrap_or_else(|err| panic!("{name}: User decode failed: {err}"));
                user_id = Some(user.id);
            }
            ("GET", "/api/v1/usage/trial-status", 200) => {
                let _trial: TrialStatus = serde_json::from_value(record.body)
                    .unwrap_or_else(|err| panic!("{name}: TrialStatus decode failed: {err}"));
            }
            ("GET", "/api/v1/devices", 200) => {
                let _devices: Vec<Device> = serde_json::from_value(record.body)
                    .unwrap_or_else(|err| panic!("{name}: Vec<Device> decode failed: {err}"));
            }
            ("GET", "/api/v1/devices/{device_id}", 200) => {
                let device: Device = serde_json::from_value(record.body)
                    .unwrap_or_else(|err| panic!("{name}: Device decode failed: {err}"));
                if device.status == Some(DeviceStatus::Running) {
                    let running = device
                        .running_device
                        .as_ref()
                        .unwrap_or_else(|| panic!("{name}: running device has no running_device"));
                    running_run_id = Some(running.id);
                }
            }
            ("POST", "/api/v1/devices/{device_id}/start", 202) => {
                let device: Device = serde_json::from_value(record.body)
                    .unwrap_or_else(|err| panic!("{name}: start Device decode failed: {err}"));
                assert_eq!(
                    device.status,
                    Some(DeviceStatus::Pending),
                    "{name}: expected pending start status"
                );
                assert!(
                    device.running_device.is_none(),
                    "{name}: expected null running_device in start answer"
                );
                saw_start = true;
            }
            ("POST", route, 202) if route.ends_with("/stop") => {
                let _device: Device = serde_json::from_value(record.body)
                    .unwrap_or_else(|err| panic!("{name}: stop Device decode failed: {err}"));
                saw_stop = true;
            }
            ("WS", route, 101) if route.ends_with("/ws") => {
                let _msg: DeviceStateMessage =
                    serde_json::from_value(record.body).unwrap_or_else(|err| {
                        panic!("{name}: DeviceStateMessage decode failed: {err}")
                    });
                saw_ws = true;
            }
            ("GET", "/api/v1/devices/{device_id}/snapshots", 200) => {
                let _snapshots: Vec<Snapshot> = serde_json::from_value(record.body)
                    .unwrap_or_else(|err| panic!("{name}: Vec<Snapshot> decode failed: {err}"));
            }
            ("GET", "/api/v1/devices/{device_id}/runs", 200) => {
                let list: Vec<Run> = serde_json::from_value(record.body)
                    .unwrap_or_else(|err| panic!("{name}: Vec<Run> decode failed: {err}"));
                if name.starts_with("016-") {
                    active_runs = Some(list);
                } else if name.starts_with("019-") {
                    ended_runs = Some(list);
                }
            }
            ("GET", route, 200) if route.ends_with("/api/v0/input/ready") => {
                let _ready: InputReady = serde_json::from_value(record.body)
                    .unwrap_or_else(|err| panic!("{name}: InputReady decode failed: {err}"));
            }
            ("POST", route, 200) if route.contains("/api/v0/input/keypress/") => {
                let obj = record
                    .body
                    .as_object()
                    .unwrap_or_else(|| panic!("{name}: keypress body is not a JSON object"));
                assert_eq!(
                    obj.get("status_code").and_then(Value::as_u64),
                    Some(200),
                    "{name}: expected status_code 200"
                );
            }
            (_, route, status) if route.contains("/ports/8060/http/") => {
                let text = record
                    .body
                    .as_str()
                    .unwrap_or_else(|| panic!("{name}: ECP body is not a string"));
                if name.starts_with("013-") {
                    assert_eq!(status, 403, "{name}: expected 403 for query/apps");
                    assert!(
                        text.contains("Limited mode"),
                        "{name}: expected Limited mode text, got: {text}"
                    );
                    saw_limited_apps = true;
                }
            }
            ("GET", route, 200) if route.ends_with("/api/v0/utils/readyz") => {
                // `readyz` returns an empty string or plain text, already valid in `Value`.
            }
            (_, _, status) if !(200..300).contains(&status) => {
                // Non-2xx error answers only check status and valid JSON/string body.
            }
            (method, route, status) => {
                panic!("unknown 2xx recorded route in {name}: {method} {route} ({status})");
            }
        }
    }

    assert!(saw_start, "expected a recorded POST .../start 202 answer");
    assert!(saw_stop, "expected a recorded POST .../stop 202 answer");
    assert!(saw_ws, "expected a recorded WS .../ws 101 message");
    assert!(saw_limited_apps, "expected recorded 013 Limited mode 403");

    let expected_user = user_id.expect("expected a recorded GET /api/v1/user/me 200 answer");
    let expected_run = running_run_id.expect("expected a recorded running device answer");

    let during = active_runs.expect("expected recorded 016 runs list while active");
    assert!(
        during.iter().all(|run| run.instance_id != expected_run),
        "active run {expected_run} must be absent from 016"
    );

    let after = ended_runs.expect("expected recorded 019 runs list after stop");
    let first = after.first().expect("019 runs list must not be empty");
    assert_eq!(first.instance_id, expected_run);
    assert!(
        first.ended_at.as_deref().is_some_and(|ts| !ts.is_empty()),
        "expected ended_at on first run of 019"
    );
    assert_eq!(first.creator_id, expected_user);
}
