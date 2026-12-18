//! Tests for the wire types of `rce-client`.
#![forbid(unsafe_code)]

use rce_client::{
    Device, DeviceCreate, DeviceId, DeviceStateMessage, DeviceStatus, DeviceType, DeviceUpdate,
    Firmware, FirmwareId, InputReady, NewDeviceType, OrgUsage, PlanStatus, Run, RunId, RunStatus,
    Snapshot, SnapshotCreate, SnapshotId, SnapshotUpdate, StartRequest, TrialStatus, Usage,
    UsageInterval, UsageQuery, User, UserId,
};
use serde_json::{Map, Value, json};

const USER_UUID: &str = "00000000-0000-4000-8000-0000000000aa";
const INSTANCE_UUID: &str = "00000000-0000-4000-8000-0000000000bb";

fn full_device_json() -> Value {
    json!({
        "id": 42,
        "name": "lab-tv-1",
        "device_type": "tv",
        "created_at": "2026-01-10T12:00:00Z",
        "status": "running",
        "account_name": "demo-account",
        "firmware_version_display_name": "v16.1.4 b1213",
        "firmware_version_id": "fw-16-1-4",
        "last_snapshot_id": 7,
        "last_snapshot_name": "live",
        "note": "Primary test device",
        "properties": { "region": "us" },
        "running_device": {
            "id": 99,
            "instance_uuid": INSTANCE_UUID,
            "creator_id": USER_UUID,
            "created_at": "2026-01-10T12:05:00Z",
            "firmware_version_id": "fw-16-1-4",
            "instance_api_url": format!("https://device.rce.roku.com/instance/{INSTANCE_UUID}"),
            "janus_ice_servers": [
                {
                    "urls": ["stun:stun.example.com:3478", "turn:turn.example.com:3478"],
                    "username": "made-up-turn-user",
                    "credential": "made-up-turn-credential",
                    "extra_ice_field": true
                }
            ],
            "janus_id": 1234,
            "janus_pin": "made-up-janus-pin",
            "janus_token": "made-up-janus-token",
            "janus_websocket_url": "wss://janus.example.com/ws",
            "max_runtime": 3600,
            "running_at": "2026-01-10T12:06:00Z",
            "snapshot_id": 7,
            "snapshot_name": "live",
            "started_at": "2026-01-10T12:05:10Z",
            "extra_running_field": "ignored"
        },
        "serial_number": "MADEUP0001",
        "snapshots": [1, 7],
        "extra_device_field": 123
    })
}

#[test]
fn decode_full_device_and_hide_secrets() {
    let device: Device = serde_json::from_value(full_device_json()).expect("valid full device");
    assert_eq!(device.id, DeviceId(42));
    assert_eq!(device.name, "lab-tv-1");
    assert_eq!(device.device_type, DeviceType::Tv);
    assert_eq!(device.status, Some(DeviceStatus::Running));
    assert_eq!(device.snapshots, vec![SnapshotId(1), SnapshotId(7)]);

    let running = device.running_device.as_ref().expect("running_device");
    assert_eq!(running.id, RunId(99));
    assert_eq!(running.instance_uuid, INSTANCE_UUID);
    assert_eq!(running.max_runtime, 3600);
    assert_eq!(
        running.janus_pin.as_ref().map(|s| s.expose()),
        Some("made-up-janus-pin")
    );
    assert_eq!(
        running.janus_token.as_ref().map(|s| s.expose()),
        Some("made-up-janus-token")
    );

    let servers = running.janus_ice_servers.as_ref().expect("ice servers");
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].urls.len(), 2);
    assert_eq!(
        servers[0].credential.as_ref().map(|s| s.expose()),
        Some("made-up-turn-credential")
    );

    let debug_text = format!("{running:?}");
    assert!(!debug_text.contains("made-up-janus-pin"));
    assert!(!debug_text.contains("made-up-janus-token"));
    assert!(!debug_text.contains("made-up-turn-user"));
    assert!(!debug_text.contains("made-up-turn-credential"));
}

#[test]
fn decode_minimal_device() {
    let raw = json!({
        "id": 1,
        "name": "minimal",
        "device_type": "stb",
        "created_at": "2026-01-01T00:00:00Z"
    });
    let device: Device = serde_json::from_value(raw).expect("valid minimal device");
    assert_eq!(device.id, DeviceId(1));
    assert_eq!(device.device_type, DeviceType::Stb);
    assert_eq!(device.status, None);
    assert!(device.running_device.is_none());
    assert!(device.snapshots.is_empty());
    assert!(device.properties.is_none());
}

#[test]
fn decode_unknown_enum_variants() {
    let device_type: DeviceType = serde_json::from_str("\"projector\"").expect("device type");
    assert_eq!(device_type, DeviceType::Other);

    let device_status: DeviceStatus = serde_json::from_str("\"hibernating\"").expect("status");
    assert_eq!(device_status, DeviceStatus::Other);

    let run_unknown: RunStatus = serde_json::from_str("\"unknown\"").expect("run unknown");
    assert_eq!(run_unknown, RunStatus::Unknown);

    let run_other: RunStatus = serde_json::from_str("\"paused\"").expect("run other");
    assert_eq!(run_other, RunStatus::Other);

    let plan: PlanStatus = serde_json::from_str("\"enterprise\"").expect("plan");
    assert_eq!(plan, PlanStatus::Other);
}

#[test]
fn serialize_request_types() {
    let empty_update = DeviceUpdate::default();
    assert_eq!(serde_json::to_string(&empty_update).unwrap(), "{}");

    let clear_note = DeviceUpdate {
        note: Some(None),
        ..DeviceUpdate::default()
    };
    assert_eq!(
        serde_json::to_string(&clear_note).unwrap(),
        r#"{"note":null}"#
    );

    let start = StartRequest {
        snapshot_id: SnapshotId(7),
        firmware_version_id: FirmwareId("fw-16-1-4".to_owned()),
        max_runtime: 1800,
    };
    assert_eq!(
        serde_json::to_value(&start).unwrap(),
        json!({
            "snapshot_id": 7,
            "firmware_version_id": "fw-16-1-4",
            "max_runtime": 1800
        })
    );

    let mut props = Map::new();
    props.insert("k".to_owned(), Value::String("v".to_owned()));
    let create = DeviceCreate {
        name: "box".to_owned(),
        device_type: NewDeviceType::Stb,
        note: None,
        properties: Some(props),
    };
    assert_eq!(
        serde_json::to_value(&create).unwrap(),
        json!({
            "name": "box",
            "device_type": "stb",
            "properties": { "k": "v" }
        })
    );

    let snap_create = SnapshotCreate {
        name: "base".to_owned(),
        note: None,
        parent_id: Some(SnapshotId(1)),
        properties: None,
    };
    assert_eq!(
        serde_json::to_value(&snap_create).unwrap(),
        json!({ "name": "base", "parent_id": 1 })
    );

    let snap_update = SnapshotUpdate {
        name: None,
        note: Some(None),
        properties: None,
    };
    assert_eq!(
        serde_json::to_string(&snap_update).unwrap(),
        r#"{"note":null}"#
    );

    let query = UsageQuery {
        start: "2026-01-01T00:00:00Z".to_owned(),
        end: "2026-01-02T00:00:00Z".to_owned(),
        interval: UsageInterval::Month,
    };
    assert_eq!(UsageInterval::Hour.as_str(), "1h");
    assert_eq!(UsageInterval::Day.as_str(), "24h");
    assert_eq!(UsageInterval::Week.as_str(), "1w");
    assert_eq!(UsageInterval::Month.as_str(), "1mo");
    assert_eq!(
        serde_json::to_value(&query).unwrap(),
        json!({
            "start": "2026-01-01T00:00:00Z",
            "end": "2026-01-02T00:00:00Z",
            "interval": "1mo"
        })
    );
}

#[test]
fn id_display_and_user_case_comparison() {
    assert_eq!(DeviceId(1).to_string(), "1");
    assert_eq!(SnapshotId(2).to_string(), "2");
    assert_eq!(RunId(3).to_string(), "3");
    assert_eq!(FirmwareId("fw-1".to_owned()).to_string(), "fw-1");

    let lower = UserId("00000000-0000-4000-8000-abcdef123456".to_owned());
    let upper = UserId("00000000-0000-4000-8000-ABCDEF123456".to_owned());
    let other = UserId("00000000-0000-4000-8000-000000000000".to_owned());
    assert_eq!(lower.to_string(), "00000000-0000-4000-8000-abcdef123456");
    assert!(lower.same_user(&upper));
    assert!(!lower.same_user(&other));
}

#[test]
fn decode_remaining_types_with_unknown_fields() {
    let user: User = serde_json::from_value(json!({
        "id": USER_UUID,
        "username": "alice",
        "email": "alice@example.com",
        "full_name": "Alice Example",
        "organisation": {
            "id": 10,
            "idp_id": "idp-1",
            "name": "Example Org",
            "max_devices": 5,
            "max_snapshots": 20,
            "max_project_runtime": 7200,
            "current_devices": { "tv": 1 },
            "extra_org": true
        },
        "extra_user": true
    }))
    .expect("user");
    assert_eq!(user.organisation.max_project_runtime, 7200);
    assert_eq!(user.organisation.current_devices.get("tv"), Some(&1));

    let trial_null: TrialStatus = serde_json::from_value(json!({
        "plan_status": "trial",
        "trial": null,
        "extra_trial": 1
    }))
    .expect("trial null");
    assert_eq!(trial_null.plan_status, PlanStatus::Trial);
    assert_eq!(trial_null.trial, None);

    let trial_some: TrialStatus = serde_json::from_value(json!({
        "plan_status": "exhausted",
        "trial": { "mins_limit": 120, "mins_used": 120, "extra_mins": 0 }
    }))
    .expect("trial some");
    assert_eq!(trial_some.plan_status, PlanStatus::Exhausted);
    assert_eq!(trial_some.trial.unwrap().mins_used, 120);

    let usage: Usage = serde_json::from_value(json!({
        "start": "2026-01-01T00:00:00Z",
        "end": "2026-01-02T00:00:00Z",
        "interval": "24h",
        "user_email": "alice@example.com",
        "buckets": [
            {
                "start": "2026-01-01T00:00:00Z",
                "stop": "2026-01-02T00:00:00Z",
                "value": 600,
                "extra_bucket": "x"
            }
        ],
        "extra_usage": "x"
    }))
    .expect("usage");
    assert_eq!(usage.buckets.len(), 1);

    let org_usage: OrgUsage = serde_json::from_value(json!({
        "start": "2026-01-01T00:00:00Z",
        "end": "2026-01-02T00:00:00Z",
        "interval": "24h",
        "org_email": "ops@example.com",
        "buckets": [
            {
                "start": "2026-01-01T00:00:00Z",
                "stop": "2026-01-02T00:00:00Z",
                "value": 600
            }
        ],
        "user_buckets": [
            {
                "start": "2026-01-01T00:00:00Z",
                "stop": "2026-01-02T00:00:00Z",
                "user_email": "alice@example.com",
                "value": 600,
                "extra_user_bucket": 9
            }
        ],
        "extra_org_usage": true
    }))
    .expect("org usage");
    assert_eq!(org_usage.user_buckets.len(), 1);

    let runs: Vec<Run> = serde_json::from_value(json!([
        {
            "instance_id": 50,
            "created_at": "2026-01-01T00:00:00Z",
            "creator_id": USER_UUID,
            "creator_username": "alice",
            "ended_at": "2026-01-01T00:10:00Z",
            "firmware_version_display_name": "v16.1.4 b1213",
            "firmware_version_id": "fw-1",
            "max_runtime": 3600,
            "running_at": "2026-01-01T00:01:00Z",
            "runtime": 600,
            "snapshot_id": 7,
            "snapshot_name": "live",
            "started_at": "2026-01-01T00:00:05Z",
            "status": "completed",
            "extra_run": "ignored"
        }
    ]))
    .expect("runs");
    assert_eq!(runs[0].status, RunStatus::Completed);
    assert_eq!(runs[0].runtime, 600);

    let snapshots: Vec<Snapshot> = serde_json::from_value(json!([
        {
            "id": 1,
            "base": true,
            "live": false,
            "created_at": "2026-01-01T00:00:00Z",
            "name": null,
            "note": null,
            "parent_id": null,
            "properties": { "tag": "clean" },
            "ready": true,
            "started_at": null,
            "children": [2],
            "firmware_version_display_name": null,
            "firmware_version_id": null,
            "extra_snapshot": 1
        }
    ]))
    .expect("snapshots");
    assert!(snapshots[0].base);
    assert_eq!(snapshots[0].children, vec![SnapshotId(2)]);

    let firmware: Vec<Firmware> = serde_json::from_value(json!([
        {
            "firmware_version_id": "fw-1",
            "display_name": null,
            "device_type": "streambar",
            "extra_fw": true
        }
    ]))
    .expect("firmware");
    assert_eq!(firmware[0].display_name, None);
    assert_eq!(firmware[0].device_type, DeviceType::Streambar);

    let msg: DeviceStateMessage = serde_json::from_value(json!({
        "device": full_device_json(),
        "state_version": 5,
        "extra_msg": "ignored"
    }))
    .expect("device state message");
    assert_eq!(msg.state_version, 5);
    assert_eq!(msg.device.id, DeviceId(42));

    let ready: InputReady = serde_json::from_value(json!({
        "ready": true,
        "extra_ready": false
    }))
    .expect("input ready");
    assert!(ready.ready);
}
