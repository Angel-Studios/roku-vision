//! Integration tests for the redaction tool in `rv_testkit::redact`.
#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;
use std::process::Command;

use rv_testkit::redact::{RedactError, Redactor};
use serde_json::{Value, json};
use tempfile::tempdir;

fn write_json(dir: &Path, name: &str, value: &Value) {
    let text = serde_json::to_string(value).expect("encode test record");
    fs::write(dir.join(name), text).expect("write test record");
}

fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path).expect("read output record");
    serde_json::from_str(&text).expect("decode output record")
}

fn list_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read output folder")
        .map(|entry| {
            entry
                .expect("read entry")
                .file_name()
                .into_string()
                .expect("UTF-8 file name")
        })
        .collect();
    names.sort();
    names
}

#[test]
fn redacts_every_json_rule_row() {
    let tmp = tempdir().expect("create temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw dir");

    let uuid = "11111111-2222-4333-8444-555555555555";
    let record = json!({
        "api": "core",
        "method": "GET",
        "route": "/api/v1/devices/{device_id}",
        "status": 200,
        "content_type": "application/json",
        "body": {
            "id": 101,
            "janus_id": 202,
            "creator_id": uuid,
            "instance_uuid": uuid,
            "snapshots": [301, 302],
            "janus_pin": "pin-9999",
            "janus_token": "tok-8888",
            "custom_secret_key": "sec-7777",
            "dev_password": "pw-6666",
            "janus_ice_servers": [
                {
                    "urls": [
                        format!("https://203.0.113.7:8443/instance/{uuid}/ws?transport=udp&token=x"),
                        "turn:203.0.113.7:3478?transport=udp&token=x",
                        "stun:relay.example.org:3478?token=y",
                        format!("https://device.rce.roku.com/instance/{uuid}?token=z"),
                        "https://api.rce.roku.com/api/v1/user/me"
                    ],
                    "username": "turn-user-secret",
                    "credential": "turn-cred-secret"
                }
            ],
            "name": "test-player",
            "username": "tester-one",
            "full_name": "Test Person",
            "creator_username": "tester-one",
            "note": "private note",
            "serial_number": "SN-000123",
            "snapshot_name": "snap-alpha",
            "last_snapshot_name": "snap-alpha",
            "organisation": {
                "id": 401,
                "name": "Test Org"
            },
            "email": "tester@example.org",
            "user_email": "tester@example.org",
            "created_at": "2026-12-17T12:30:45.123456Z",
            "status": "running",
            "device_type": "stb",
            "plan_status": "trial",
            "interval": "1h",
            "display_name": "Roku OS 13",
            "firmware_version_display_name": "13.0.0.4178",
            "response": "ok",
            "status_message": "ready",
            "detail": "all clear",
            "unknown_text": "drop this value",
            "unknown_number": 42,
            "unknown_bool": true,
            "unknown_null": null
        }
    });
    write_json(
        &raw,
        "1734460000000-12-0001-GET-_api_v1_devices_device_id.json",
        &record,
    );

    let report = Redactor::new()
        .redact_dir(&raw, &out)
        .expect("redact folder");
    assert_eq!(report.files, 1);
    assert!(
        report.findings.is_empty(),
        "findings: {:?}",
        report.findings
    );

    let out_path = out.join("001-GET-_api_v1_devices_device_id.json");
    let raw_text = fs::read_to_string(&out_path).expect("read output text");
    assert!(raw_text.ends_with('\n'));
    assert!(raw_text.contains("\n  \"api\""));

    let out_json: Value = serde_json::from_str(&raw_text).expect("parse output json");
    assert_eq!(out_json["api"], "core");
    assert_eq!(out_json["method"], "GET");
    assert_eq!(out_json["route"], "/api/v1/devices/{device_id}");
    assert_eq!(out_json["status"], 200);
    assert_eq!(out_json["content_type"], "application/json");

    let body = &out_json["body"];
    assert_eq!(body["janus_pin"], "made-up-secret");
    assert_eq!(body["janus_token"], "made-up-secret");
    assert_eq!(body["custom_secret_key"], "made-up-secret");
    assert_eq!(body["dev_password"], "made-up-secret");

    let ice = &body["janus_ice_servers"][0];
    assert_eq!(ice["username"], "made-up-secret");
    assert_eq!(ice["credential"], "made-up-secret");

    let id_num = body["id"].as_i64().expect("numeric id");
    let janus_num = body["janus_id"].as_i64().expect("numeric janus_id");
    assert!(id_num >= 1001);
    assert!(janus_num >= 1001);
    assert_ne!(id_num, janus_num);

    let mapped_uuid = "00000000-0000-4000-8000-000000000001";
    assert_eq!(body["creator_id"], mapped_uuid);
    assert_eq!(body["instance_uuid"], mapped_uuid);

    let snaps = body["snapshots"].as_array().expect("snapshots array");
    assert_eq!(snaps.len(), 2);
    assert!(snaps[0].as_i64().expect("snap 0") >= 1001);
    assert!(snaps[1].as_i64().expect("snap 1") >= 1001);
    assert_ne!(snaps[0], snaps[1]);

    assert_eq!(body["name"], "made-up-name-1");
    assert_eq!(body["organisation"]["name"], "made-up-name-2");
    assert_eq!(body["username"], body["creator_username"]);
    assert_eq!(body["username"], "made-up-creator_username-1");
    assert_eq!(body["full_name"], "made-up-full_name-1");
    assert_eq!(body["note"], "made-up-note-1");
    assert_eq!(body["serial_number"], "made-up-serial_number-1");
    assert_eq!(body["snapshot_name"], body["last_snapshot_name"]);
    assert!(
        body["snapshot_name"]
            .as_str()
            .expect("snapshot_name")
            .starts_with("made-up-")
    );

    assert_eq!(body["email"], "user1@example.com");
    assert_eq!(body["user_email"], "user1@example.com");

    assert_eq!(
        ice["urls"][0],
        format!("https://192.0.2.1:8443/instance/{mapped_uuid}/ws?transport=udp")
    );
    assert_eq!(ice["urls"][1], "turn:192.0.2.1:3478?transport=udp");
    assert_eq!(ice["urls"][2], "stun:host-1.example.invalid:3478");
    assert_eq!(
        ice["urls"][3],
        format!("https://device.rce.roku.com/instance/{mapped_uuid}")
    );
    assert_eq!(ice["urls"][4], "https://api.rce.roku.com/api/v1/user/me");

    assert_eq!(body["created_at"], "2026-01-01T00:00:00.123456Z");

    assert_eq!(body["status"], "running");
    assert_eq!(body["device_type"], "stb");
    assert_eq!(body["plan_status"], "trial");
    assert_eq!(body["interval"], "1h");
    assert_eq!(body["display_name"], "Roku OS 13");
    assert_eq!(body["firmware_version_display_name"], "13.0.0.4178");
    assert_eq!(body["response"], "ok");
    assert_eq!(body["status_message"], "ready");
    assert_eq!(body["detail"], "all clear");

    assert_eq!(body["unknown_text"], "made-up-unknown_text");
    assert_eq!(body["unknown_number"], 42);
    assert_eq!(body["unknown_bool"], true);
    assert!(body["unknown_null"].is_null());
}

#[test]
fn maps_same_user_uuid_across_files() {
    let tmp = tempdir().expect("create temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw dir");

    let user_uuid = "11111111-2222-4333-8444-555555555555";
    write_json(
        &raw,
        "1734460000001-10-0001-GET-_api_v1_user_me.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/user/me",
            "status": 200,
            "content_type": "application/json",
            "body": { "id": user_uuid, "username": "alice-test" }
        }),
    );
    write_json(
        &raw,
        "1734460000002-10-0002-GET-_api_v1_devices_device_id_runs.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/devices/{device_id}/runs",
            "status": 200,
            "content_type": "application/json",
            "body": [{ "instance_id": 501, "creator_id": user_uuid }]
        }),
    );

    let report = Redactor::new()
        .redact_dir(&raw, &out)
        .expect("redact folder");
    assert_eq!(report.files, 2);
    assert!(report.findings.is_empty());

    let me = read_json(&out.join("001-GET-_api_v1_user_me.json"));
    let runs = read_json(&out.join("002-GET-_api_v1_devices_device_id_runs.json"));
    assert_eq!(me["body"]["id"], runs["body"][0]["creator_id"]);
    assert_eq!(me["body"]["id"], "00000000-0000-4000-8000-000000000001");
}

#[test]
fn shifts_times_with_one_offset_across_files() {
    let tmp = tempdir().expect("create temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw dir");

    // Put the later timestamp in the first file so the first pass must inspect all files.
    write_json(
        &raw,
        "001-a.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/a",
            "status": 200,
            "content_type": "application/json",
            "body": { "created_at": "2026-06-15T10:05:30+02:00" }
        }),
    );
    write_json(
        &raw,
        "002-b.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/b",
            "status": 200,
            "content_type": "application/json",
            "body": { "created_at": "2026-06-15T10:00:00.500Z" }
        }),
    );

    let report = Redactor::new()
        .redact_dir(&raw, &out)
        .expect("redact folder");
    assert!(report.findings.is_empty());

    let first = read_json(&out.join("001-GET-_api_v1_a.json"));
    let second = read_json(&out.join("002-GET-_api_v1_b.json"));
    assert_eq!(second["body"]["created_at"], "2026-01-01T00:00:00.500Z");
    assert_eq!(first["body"]["created_at"], "2026-01-01T00:05:30+02:00");
}

#[test]
fn applies_xml_allow_list_and_keeps_query_apps() {
    let tmp = tempdir().expect("create temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw dir");

    let device_info = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n",
        "<device-info>\n",
        "  <udn>11111111-2222-4333-8444-555555555555</udn>\n",
        "  <serial-number attr=\"secret-attr\">SN999</serial-number>\n",
        "  <model-name extra=\"hide-me\">Roku Ultra</model-name>\n",
        "  <is-tv>false</is-tv>\n",
        "  <software-version>13.0.0</software-version>\n",
        "  <power-mode>PowerOn</power-mode>\n",
        "  <user-device-name>Living Room</user-device-name>\n",
        "</device-info>\n",
    );
    let apps = "<apps><app id=\"dev\" type=\"appl\" version=\"1.0\">Sample</app></apps>";

    write_json(
        &raw,
        "1734460000001-1-0001-GET-info.json",
        &json!({
            "api": "instance",
            "method": "GET",
            "route": "/api/v0/ecp/query/device-info",
            "status": 200,
            "content_type": "text/xml",
            "body": device_info
        }),
    );
    write_json(
        &raw,
        "1734460000002-1-0002-GET-apps.json",
        &json!({
            "api": "instance",
            "method": "GET",
            "route": "/api/v0/ecp/query/apps",
            "status": 200,
            "content_type": "text/xml",
            "body": apps
        }),
    );

    let report = Redactor::new()
        .redact_dir(&raw, &out)
        .expect("redact folder");
    assert!(
        report.findings.is_empty(),
        "findings: {:?}",
        report.findings
    );

    let info_out = read_json(&out.join("001-GET-_api_v0_ecp_query_device-info.json"));
    let info_body = info_out["body"].as_str().expect("xml string");
    assert!(info_body.contains("<?xml version=\"1.0\" encoding=\"UTF-8\" ?>"));
    assert!(info_body.contains("<udn>made-up</udn>"));
    assert!(info_body.contains("<serial-number attr=\"made-up\">made-up</serial-number>"));
    assert!(info_body.contains("<model-name extra=\"made-up\">Roku Ultra</model-name>"));
    assert!(info_body.contains("<is-tv>false</is-tv>"));
    assert!(info_body.contains("<software-version>13.0.0</software-version>"));
    assert!(info_body.contains("<power-mode>PowerOn</power-mode>"));
    assert!(info_body.contains("<user-device-name>made-up</user-device-name>"));
    assert!(!info_body.contains("SN999"));
    assert!(!info_body.contains("Living Room"));
    assert!(!info_body.contains("secret-attr"));
    assert!(!info_body.contains("hide-me"));

    let apps_out = read_json(&out.join("002-GET-_api_v0_ecp_query_apps.json"));
    assert_eq!(apps_out["body"], apps);
}

#[test]
fn keeps_active_app_and_redacts_non_uuid_string_ids() {
    let tmp = tempdir().expect("create temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw dir");

    let active_app = "<active-app><app>Roku</app></active-app>";
    write_json(
        &raw,
        "001-active.json",
        &json!({
            "api": "instance",
            "method": "GET",
            "route": "/api/v0/ecp/query/active-app",
            "status": 200,
            "content_type": "text/xml",
            "body": active_app
        }),
    );
    write_json(
        &raw,
        "002-org.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/user/me",
            "status": 200,
            "content_type": "application/json",
            "body": {
                "idp_id": "auth0|user-42",
                "snapshots": ["snap-id-a"],
                "note": null
            }
        }),
    );

    let report = Redactor::new()
        .redact_dir(&raw, &out)
        .expect("redact folder");
    assert!(
        report.findings.is_empty(),
        "findings: {:?}",
        report.findings
    );

    let active_out = read_json(&out.join("001-GET-_api_v0_ecp_query_active-app.json"));
    assert_eq!(active_out["body"], active_app);

    let org_out = read_json(&out.join("002-GET-_api_v1_user_me.json"));
    assert_eq!(
        org_out["body"]["idp_id"],
        "00000000-0000-4000-8000-000000000001"
    );
    assert_eq!(
        org_out["body"]["snapshots"][0],
        "00000000-0000-4000-8000-000000000002"
    );
    assert!(org_out["body"]["note"].is_null());
}

#[test]
fn second_pass_replaces_name_and_id_in_detail() {
    let tmp = tempdir().expect("create temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw dir");

    write_json(
        &raw,
        "001-device.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/devices/{device_id}",
            "status": 200,
            "content_type": "application/json",
            "body": { "id": 101, "name": "test-player" }
        }),
    );
    write_json(
        &raw,
        "002-error.json",
        &json!({
            "api": "core",
            "method": "POST",
            "route": "/api/v1/devices/{device_id}/start",
            "status": 409,
            "content_type": "application/json",
            "body": { "detail": "device test-player (101) is busy; code 1010 stays" }
        }),
    );

    let report = Redactor::new()
        .redact_dir(&raw, &out)
        .expect("redact folder");
    assert!(
        report.findings.is_empty(),
        "findings: {:?}",
        report.findings
    );

    let err_out = read_json(&out.join("002-POST-_api_v1_devices_device_id_start.json"));
    assert_eq!(
        err_out["body"]["detail"],
        "device made-up-name-1 (1001) is busy; code 1010 stays"
    );
}

#[test]
fn leak_scan_flags_ipv4_jwt_and_private_string_without_value() {
    let tmp = tempdir().expect("create temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw dir");

    let secret_ip = "203.0.113.7";
    let secret_jwt = "eyJhbGciOiJIUzI1NiJ9.payload.sig";
    let secret_name = "hidden-player";

    write_json(
        &raw,
        "001-ip.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/ip",
            "status": 500,
            "content_type": "application/json",
            "body": { "detail": format!("cannot reach {secret_ip}.") }
        }),
    );
    write_json(
        &raw,
        "002-jwt.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/jwt",
            "status": 500,
            "content_type": "application/json",
            "body": { "detail": format!("bad header {secret_jwt}") }
        }),
    );
    write_json(
        &raw,
        "003-name.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": format!("/api/v1/devices/{secret_name}"),
            "status": 200,
            "content_type": "application/json",
            "body": { "name": secret_name }
        }),
    );
    write_json(
        &raw,
        "004-safe.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/safe",
            "status": 200,
            "content_type": "application/json",
            "body": { "detail": "ok from 192.0.2.55 and 127.0.0.1" }
        }),
    );

    let report = Redactor::new()
        .redact_dir(&raw, &out)
        .expect("redact folder");
    assert_eq!(report.files, 4);
    assert_eq!(report.findings.len(), 3, "findings: {:?}", report.findings);

    for finding in &report.findings {
        assert!(!finding.reason.contains(secret_ip));
        assert!(!finding.reason.contains(secret_jwt));
        assert!(!finding.reason.contains(secret_name));
    }

    assert!(
        report
            .findings
            .iter()
            .any(|f| f.file == "001-GET-_api_v1_ip.json"
                && f.reason == "IPv4 address outside 192.0.2.0/24")
    );
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.file == "002-GET-_api_v1_jwt.json" && f.reason == "JWT text")
    );
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.reason == "private string value of key \"name\"")
    );
}

#[test]
fn names_output_files_in_sorted_order() {
    let tmp = tempdir().expect("create temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw dir");

    write_json(
        &raw,
        "1734460000020-99-0001-WS-state.json",
        &json!({
            "api": "core",
            "method": "WS",
            "route": "/api/v1/devices/ws",
            "status": 101,
            "content_type": "application/json",
            "body": { "state_version": 1 }
        }),
    );
    write_json(
        &raw,
        "1734460000010-12-0001-GET-me.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/user/me",
            "status": 200,
            "content_type": "application/json",
            "body": { "status": "ok" }
        }),
    );
    fs::write(raw.join("notes.txt"), "ignore").expect("write non-json");

    let report = Redactor::new()
        .redact_dir(&raw, &out)
        .expect("redact folder");
    assert_eq!(report.files, 2);
    assert_eq!(
        list_names(&out),
        vec![
            "001-GET-_api_v1_user_me.json",
            "002-WS-_api_v1_devices_ws.json",
        ]
    );
}

#[test]
fn refuses_non_empty_output_folder() {
    let tmp = tempdir().expect("create temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw dir");
    fs::create_dir(&out).expect("create out dir");
    fs::write(out.join("keep.json"), "{}").expect("write file");

    let err = Redactor::new()
        .redact_dir(&raw, &out)
        .expect_err("non-empty output must fail");
    assert!(matches!(err, RedactError::OutputNotEmpty { .. }));
    assert_eq!(
        fs::read_to_string(out.join("keep.json")).expect("read file"),
        "{}"
    );
}

fn run_example(args: &[&std::ffi::OsStr]) -> std::process::Output {
    Command::new(env!("CARGO"))
        .args([
            "run",
            "--quiet",
            "--locked",
            "-p",
            "rv-testkit",
            "--example",
            "redact",
            "--",
        ])
        .args(args)
        .output()
        .expect("run redact example")
}

#[test]
fn example_binary_exit_codes_and_cleanup() {
    let tmp = tempdir().expect("create temp dir");
    let raw_ok = tmp.path().join("raw-ok");
    let out_ok = tmp.path().join("out-ok");
    fs::create_dir(&raw_ok).expect("create raw dir");

    let bad_args = run_example(&[raw_ok.as_os_str()]);
    assert_eq!(bad_args.status.code(), Some(2));

    write_json(
        &raw_ok,
        "001-ok.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/ok",
            "status": 200,
            "content_type": "application/json",
            "body": { "status": "ok" }
        }),
    );
    let ok = run_example(&[raw_ok.as_os_str(), out_ok.as_os_str()]);
    assert_eq!(ok.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&ok.stdout);
    assert!(stdout.contains('1'), "stdout: {stdout}");
    assert!(out_ok.join("001-GET-_api_v1_ok.json").is_file());

    let raw_leak = tmp.path().join("raw-leak");
    let out_leak = tmp.path().join("out-leak");
    fs::create_dir(&raw_leak).expect("create raw dir");
    write_json(
        &raw_leak,
        "001-leak.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/leak",
            "status": 500,
            "content_type": "application/json",
            "body": { "detail": "host 203.0.113.7 failed" }
        }),
    );

    let leak = run_example(&[raw_leak.as_os_str(), out_leak.as_os_str()]);
    assert_eq!(leak.status.code(), Some(1));
    assert!(
        !out_leak.exists(),
        "output folder must be removed on findings"
    );
    let stderr = String::from_utf8_lossy(&leak.stderr);
    assert!(stderr.contains("IPv4 address outside 192.0.2.0/24"));
    assert!(!stderr.contains("203.0.113.7"));
}

#[test]
fn maps_id_lists_and_flags_a_private_id_number() {
    let tmp = tempdir().expect("create temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw dir");

    write_json(
        &raw,
        "001-snapshots.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/devices/{device_id}/snapshots",
            "status": 200,
            "content_type": "application/json",
            "body": [
                { "id": 301, "children": [302], "parent_id": null },
                { "id": 302, "children": [], "parent_id": 301, "member_ids": [303] }
            ]
        }),
    );
    let report = Redactor::new()
        .redact_dir(&raw, &out)
        .expect("redact folder");
    assert!(
        report.findings.is_empty(),
        "findings: {:?}",
        report.findings
    );
    let body = &read_json(&out.join("001-GET-_api_v1_devices_device_id_snapshots.json"))["body"];
    assert_eq!(body[0]["children"][0], body[1]["id"]);
    assert_ne!(body[0]["children"][0], json!(302));
    assert_ne!(body[1]["member_ids"][0], json!(303));

    let tmp2 = tempdir().expect("create temp dir");
    let raw2 = tmp2.path().join("raw");
    let out2 = tmp2.path().join("out");
    fs::create_dir(&raw2).expect("create raw dir");
    write_json(
        &raw2,
        "001-device.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/devices/{device_id}",
            "status": 200,
            "content_type": "application/json",
            "body": { "id": 4242, "unknown_count": 4242, "runtime": 4242 }
        }),
    );
    let report = Redactor::new()
        .redact_dir(&raw2, &out2)
        .expect("redact folder");
    assert_eq!(report.findings.len(), 1, "findings: {:?}", report.findings);
    assert_eq!(
        report.findings[0].reason,
        "private ID number in a JSON number"
    );
    assert!(!report.findings[0].reason.contains("4242"));
}

#[test]
fn made_up_id_from_short_private_id_is_not_flagged() {
    let tmp = tempfile::TempDir::new().expect("temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw dir");
    write_json(
        &raw,
        "001-me.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/user/me",
            "status": 200,
            "content_type": "application/json",
            "body": { "id": 1 }
        }),
    );
    write_json(
        &raw,
        "002-device.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/devices/{device_id}",
            "status": 200,
            "content_type": "application/json",
            "body": { "id": 1001 }
        }),
    );
    let report = Redactor::new()
        .redact_dir(&raw, &out)
        .expect("redact folder");
    assert!(
        report.findings.is_empty(),
        "findings: {:?}",
        report.findings
    );
}
