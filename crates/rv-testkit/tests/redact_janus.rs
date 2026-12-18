//! Integration tests for Janus signaling redaction in `rv_testkit::redact`.
#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;
use std::process::Command;

use rv_testkit::redact::Redactor;
use serde_json::{Value, json};
use tempfile::tempdir;

fn write_json(dir: &Path, name: &str, value: &Value) {
    let text = serde_json::to_string(value).expect("encode record");
    fs::write(dir.join(name), text).expect("write record");
}

fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path).expect("read record");
    serde_json::from_str(&text).expect("decode record")
}

fn list_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read folder")
        .map(|entry| {
            entry
                .expect("read entry")
                .file_name()
                .into_string()
                .expect("UTF-8 name")
        })
        .collect();
    names.sort();
    names
}

fn sample_fingerprint() -> String {
    (0..32u8)
        .map(|i| format!("{:02X}", i.wrapping_mul(7).wrapping_add(0xa1)))
        .collect::<Vec<_>>()
        .join(":")
}

#[test]
fn redacts_janus_session_and_sdp_rules() {
    let tmp = tempdir().expect("temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw");

    let api_secret = "super-secret-janus-key";
    let pin = "987654-secret-pin";
    let tx_create = "rv-1-deadbeef";
    let tx_attach = "rv-2-cafebabe";
    let tx_watch = "rv-3-11223344";
    let tx_start = "rv-4-55667788";
    let tx_trickle = "rv-5-99aabbcc";
    let session_id: u64 = 8_123_456_789;
    let handle_id: u64 = 4_987_654_321;
    let mountpoint_id: u64 = 777_888;
    let orig_sess_id = "6543210987654321";
    let orig_sess_ver = "424242";
    let host_ip = "10.24.56.78";
    let relay_ip = "198.51.100.42";
    let rel_addr = "172.16.9.5";
    let mdns_host = "device-abc123.local";
    let ufrag = "ufragPrivateXYZ";
    let pwd = "pwdPrivateSecretValue123456";
    let fp = sample_fingerprint();
    let ssrc_main: u64 = 3_111_222_333;
    let ssrc_rtx: u64 = 3_444_555_666;
    let cname = "private-cname-host";
    let stream_id = "private-stream-uuid";
    let track_id = "private-track-uuid";
    let foundation_host = "9988776655";
    let foundation_relay = "1122334455";
    let extra_note = "internal-camera-label";

    let offer_sdp = [
        "v=0".to_owned(),
        format!("o=- {orig_sess_id} {orig_sess_ver} IN IP4 {host_ip}"),
        "s=Mountpoint Stream".to_owned(),
        "t=0 0".to_owned(),
        "m=video 9 UDP/TLS/RTP/SAVPF 126".to_owned(),
        format!("c=IN IP4 {host_ip}"),
        format!("a=ice-ufrag:{ufrag}"),
        format!("a=ice-pwd:{pwd}"),
        format!("a=fingerprint:sha-256 {fp}"),
        format!("a=candidate:{foundation_host} 1 udp 2122260223 {host_ip} 5004 typ host"),
        format!(
            "a=candidate:{foundation_relay} 1 udp 16777215 {relay_ip} 60000 typ relay raddr {rel_addr} rport 54321 generation 0"
        ),
        format!("a=msid:{stream_id} {track_id}"),
        format!("a=ssrc-group:FID {ssrc_main} {ssrc_rtx}"),
        format!("a=ssrc:{ssrc_main} cname:{cname}"),
        format!("a=ssrc:{ssrc_main} msid:{stream_id} {track_id}"),
        format!("a=ssrc:{ssrc_main} mslabel:{stream_id}"),
        format!("a=ssrc:{ssrc_main} label:{track_id}"),
        "a=rtpmap:126 H264/90000".to_owned(),
        "a=sendonly".to_owned(),
    ]
    .join("\r\n")
        + "\r\n";

    let answer_sdp = [
        "v=0".to_owned(),
        format!("o=- 111222333444 98765 IN IP4 {rel_addr}"),
        "s=-".to_owned(),
        format!("c=IN IP4 {rel_addr}"),
        "a=ice-ufrag:ansUfragPrivate".to_owned(),
        "a=ice-pwd:ansPwdPrivateSecret999999".to_owned(),
        format!("a=fingerprint:sha-256 {fp}"),
        "a=recvonly".to_owned(),
    ]
    .join("\r\n")
        + "\r\n";

    write_json(
        &raw,
        "1700000000001-999-0001-janus-out-create.json",
        &json!({
            "api": "janus",
            "direction": "out",
            "body": {
                "janus": "create",
                "transaction": tx_create,
                "apisecret": api_secret
            }
        }),
    );
    write_json(
        &raw,
        "1700000000002-999-0002-janus-in-success.json",
        &json!({
            "api": "janus",
            "direction": "in",
            "body": {
                "janus": "success",
                "transaction": tx_create,
                "data": { "id": session_id }
            }
        }),
    );
    write_json(
        &raw,
        "1700000000003-999-0003-janus-out-attach.json",
        &json!({
            "api": "janus",
            "direction": "out",
            "body": {
                "janus": "attach",
                "session_id": session_id,
                "plugin": "janus.plugin.streaming",
                "transaction": tx_attach,
                "apisecret": api_secret
            }
        }),
    );
    write_json(
        &raw,
        "1700000000004-999-0004-janus-out-watch.json",
        &json!({
            "api": "janus",
            "direction": "out",
            "body": {
                "janus": "message",
                "session_id": session_id,
                "handle_id": handle_id,
                "transaction": tx_watch,
                "apisecret": api_secret,
                "body": {
                    "request": "watch",
                    "id": mountpoint_id,
                    "pin": pin,
                    "description": extra_note
                }
            }
        }),
    );
    write_json(
        &raw,
        "1700000000005-999-0005-janus-in-event.json",
        &json!({
            "api": "janus",
            "direction": "in",
            "body": {
                "janus": "event",
                "session_id": session_id,
                "sender": handle_id,
                "transaction": tx_watch,
                "plugindata": {
                    "plugin": "janus.plugin.streaming",
                    "data": {
                        "streaming": "event",
                        "result": { "status": "preparing" }
                    }
                },
                "jsep": {
                    "type": "offer",
                    "sdp": offer_sdp
                }
            }
        }),
    );
    write_json(
        &raw,
        "1700000000006-999-0006-janus-out-start.json",
        &json!({
            "api": "janus",
            "direction": "out",
            "body": {
                "janus": "message",
                "session_id": session_id,
                "handle_id": handle_id,
                "transaction": tx_start,
                "apisecret": api_secret,
                "body": { "request": "start" },
                "jsep": {
                    "type": "answer",
                    "sdp": answer_sdp
                }
            }
        }),
    );
    write_json(
        &raw,
        "1700000000007-999-0007-janus-out-trickle.json",
        &json!({
            "api": "janus",
            "direction": "out",
            "body": {
                "janus": "trickle",
                "session_id": session_id,
                "handle_id": handle_id,
                "transaction": tx_trickle,
                "apisecret": api_secret,
                "candidate": {
                    "sdpMid": "v",
                    "sdpMLineIndex": 0,
                    "candidate": format!("candidate:{foundation_host} 1 udp 2122260223 {mdns_host} 51234 typ host")
                }
            }
        }),
    );
    write_json(
        &raw,
        "1700000000008-999-0008-janus-in-trickle.json",
        &json!({
            "api": "janus",
            "direction": "in",
            "body": {
                "janus": "trickle",
                "session_id": session_id,
                "sender": handle_id,
                "candidate": { "completed": true }
            }
        }),
    );
    write_json(
        &raw,
        "1700000000009-999-0009-janus-in-error.json",
        &json!({
            "api": "janus",
            "direction": "in",
            "body": {
                "janus": "error",
                "error": {
                    "code": 403,
                    "reason": format!("Unauthorized for session {session_id} from {host_ip}")
                }
            }
        }),
    );

    let mut redactor = Redactor::new();
    let report = redactor
        .redact_janus_dir(&raw, &out)
        .expect("redact janus dir");
    assert_eq!(report.files, 9);
    assert!(
        report.findings.is_empty(),
        "findings: {:?}",
        report.findings
    );

    assert_eq!(
        list_names(&out),
        vec![
            "001-janus-out-create.json",
            "002-janus-in-success.json",
            "003-janus-out-attach.json",
            "004-janus-out-watch.json",
            "005-janus-in-event.json",
            "006-janus-out-start.json",
            "007-janus-out-trickle.json",
            "008-janus-in-trickle.json",
            "009-janus-in-error.json",
        ]
    );

    let create = read_json(&out.join("001-janus-out-create.json"));
    let success = read_json(&out.join("002-janus-in-success.json"));
    let attach = read_json(&out.join("003-janus-out-attach.json"));
    let watch = read_json(&out.join("004-janus-out-watch.json"));
    let event = read_json(&out.join("005-janus-in-event.json"));
    let trickle_out = read_json(&out.join("007-janus-out-trickle.json"));
    let trickle_in = read_json(&out.join("008-janus-in-trickle.json"));
    let error = read_json(&out.join("009-janus-in-error.json"));

    assert_eq!(create["body"]["apisecret"], "made-up-secret");
    assert_eq!(create["body"]["janus"], "create");
    assert_eq!(
        create["body"]["transaction"],
        success["body"]["transaction"]
    );
    assert_eq!(create["body"]["transaction"], "made-up-transaction-1");

    let mapped_session = success["body"]["data"]["id"].as_u64().expect("mapped id");
    assert_ne!(mapped_session, session_id);
    assert_eq!(attach["body"]["session_id"], mapped_session);
    assert_eq!(watch["body"]["session_id"], mapped_session);
    assert_eq!(watch["body"]["handle_id"], event["body"]["sender"]);

    assert_eq!(watch["body"]["body"]["request"], "watch");
    assert_eq!(watch["body"]["body"]["pin"], "made-up-secret");
    assert_eq!(watch["body"]["body"]["description"], "made-up-description");
    assert_ne!(watch["body"]["body"]["id"], mountpoint_id);

    assert_eq!(
        event["body"]["plugindata"]["plugin"],
        "janus.plugin.streaming"
    );
    assert_eq!(event["body"]["plugindata"]["data"]["streaming"], "event");
    assert_eq!(
        event["body"]["plugindata"]["data"]["result"]["status"],
        "preparing"
    );
    assert_eq!(event["body"]["jsep"]["type"], "offer");

    let out_sdp = event["body"]["jsep"]["sdp"].as_str().expect("sdp string");
    assert!(out_sdp.ends_with("\r\n"));
    let lines: Vec<&str> = out_sdp.trim_end_matches("\r\n").split("\r\n").collect();
    assert_eq!(lines[2], "s=Mountpoint Stream");
    assert!(lines[1].ends_with("IN IP4 192.0.2.1"));
    assert_eq!(lines[5], "c=IN IP4 192.0.2.1");
    assert_eq!(lines[6], "a=ice-ufrag:mufrag1");
    assert_eq!(lines[7], "a=ice-pwd:madeuppassword1000000000");
    assert_eq!(lines[7].trim_start_matches("a=ice-pwd:").len(), 24);

    let fp_out = lines[8].strip_prefix("a=fingerprint:sha-256 ").expect("fp");
    assert_eq!(fp_out.len(), fp.len());
    assert!(fp_out.starts_with("00:01:02:03:"));

    assert_eq!(
        lines[9],
        "a=candidate:1 1 udp 2122260223 192.0.2.1 5004 typ host"
    );
    assert_eq!(
        lines[10],
        "a=candidate:2 1 udp 16777215 192.0.2.2 60000 typ relay raddr 192.0.2.3 rport 54321 generation 0"
    );
    assert_eq!(lines[11], "a=msid:made-up-stream made-up-track-1");
    assert!(lines[12].starts_with("a=ssrc-group:FID "));
    assert!(lines[13].contains(" cname:made-up-1"));
    assert!(lines[14].contains(" msid:made-up-2"));
    assert!(lines[15].contains(" mslabel:made-up-3"));
    assert!(lines[16].contains(" label:made-up-4"));

    let trickle_cand = trickle_out["body"]["candidate"]["candidate"]
        .as_str()
        .expect("trickle candidate");
    assert_eq!(
        trickle_cand,
        "candidate:1 1 udp 2122260223 host-1.example.invalid 51234 typ host"
    );
    assert_eq!(trickle_in["body"]["candidate"]["completed"], true);

    assert_eq!(error["body"]["error"]["code"], 403);
    let reason = error["body"]["error"]["reason"].as_str().expect("reason");
    assert_eq!(
        reason,
        format!("Unauthorized for session {mapped_session} from 192.0.2.1")
    );

    let private_values = [
        api_secret,
        pin,
        tx_create,
        tx_attach,
        tx_watch,
        tx_start,
        tx_trickle,
        &session_id.to_string(),
        &handle_id.to_string(),
        &mountpoint_id.to_string(),
        orig_sess_id,
        orig_sess_ver,
        host_ip,
        relay_ip,
        rel_addr,
        mdns_host,
        ufrag,
        pwd,
        "ansUfragPrivate",
        "ansPwdPrivateSecret999999",
        &fp,
        &ssrc_main.to_string(),
        &ssrc_rtx.to_string(),
        cname,
        stream_id,
        track_id,
        foundation_host,
        foundation_relay,
        extra_note,
    ];

    for name in list_names(&out) {
        let text = fs::read_to_string(out.join(&name)).expect("read output");
        for secret in private_values {
            assert!(
                !text.contains(secret),
                "output file {name} contains private value"
            );
        }
    }
}

#[test]
fn leak_scan_flags_disallowed_candidate_without_leaking_value() {
    let tmp = tempdir().expect("temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw");

    let bad_ip = "203.0.113.99";
    let bad_host = "secret-box.local";
    let bad_raddr = "127.0.0.1";

    write_json(
        &raw,
        "1700000000001-1-0001-janus-in-error.json",
        &json!({
            "api": "janus",
            "direction": "in",
            "body": {
                "janus": "error",
                "error": {
                    "code": 500,
                    "reason": format!("a=candidate:1 1 udp 123 {bad_ip} 5000 typ host")
                }
            }
        }),
    );
    write_json(
        &raw,
        "1700000000002-1-0002-janus-in-error.json",
        &json!({
            "api": "janus",
            "direction": "in",
            "body": {
                "janus": "error",
                "error": {
                    "code": 500,
                    "reason": format!("candidate:1 1 udp 123 {bad_host} 5000 typ host")
                }
            }
        }),
    );
    write_json(
        &raw,
        "1700000000003-1-0003-janus-in-error.json",
        &json!({
            "api": "janus",
            "direction": "in",
            "body": {
                "janus": "error",
                "error": {
                    "code": 500,
                    "reason": format!("candidate:1 1 udp 123 192.0.2.1 5000 typ relay raddr {bad_raddr} rport 9")
                }
            }
        }),
    );

    let mut redactor = Redactor::new();
    let report = redactor.redact_janus_dir(&raw, &out).expect("redact");
    assert!(
        report
            .findings
            .iter()
            .filter(|f| f.reason.contains("candidate address"))
            .count()
            == 3,
        "findings: {:?}",
        report.findings
    );
    for finding in &report.findings {
        assert!(!finding.reason.contains(bad_ip));
        assert!(!finding.reason.contains(bad_host));
        assert!(!finding.reason.contains(bad_raddr));
    }
}

#[test]
fn c4_redact_dir_skips_janus_files() {
    let tmp = tempdir().expect("temp dir");
    let raw = tmp.path().join("raw");
    let out_rce = tmp.path().join("out-rce");
    let out_janus = tmp.path().join("out-janus");
    fs::create_dir(&raw).expect("create raw");

    write_json(
        &raw,
        "1700000000001-1-0001-core-GET-user_me.json",
        &json!({
            "api": "core",
            "method": "GET",
            "route": "/api/v1/user/me",
            "status": 200,
            "content_type": "application/json",
            "body": { "id": 5001, "username": "alice" }
        }),
    );
    write_json(
        &raw,
        "1700000000002-1-0002-janus-out-create.json",
        &json!({
            "api": "janus",
            "direction": "out",
            "body": {
                "janus": "create",
                "transaction": "rv-1-abcd1234",
                "apisecret": "secret-value"
            }
        }),
    );

    let mut redactor = Redactor::new();
    let rce_report = redactor.redact_dir(&raw, &out_rce).expect("redact rce");
    assert_eq!(rce_report.files, 1);
    assert!(rce_report.findings.is_empty());

    let janus_report = redactor
        .redact_janus_dir(&raw, &out_janus)
        .expect("redact janus");
    assert_eq!(janus_report.files, 1);
    assert!(janus_report.findings.is_empty());
}

#[test]
fn example_binary_supports_janus_flag() {
    let tmp = tempdir().expect("temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw");

    write_json(
        &raw,
        "1700000000001-1-0001-janus-out-create.json",
        &json!({
            "api": "janus",
            "direction": "out",
            "body": {
                "janus": "create",
                "transaction": "rv-1-12345678",
                "apisecret": "top-secret"
            }
        }),
    );

    let status = Command::new(env!("CARGO"))
        .args([
            "run",
            "--quiet",
            "-p",
            "rv-testkit",
            "--example",
            "redact",
            "--",
            "--janus",
        ])
        .arg(&raw)
        .arg(&out)
        .status()
        .expect("run example");
    assert!(status.success());
    assert_eq!(list_names(&out), vec!["001-janus-out-create.json"]);
}

#[test]
fn keeps_fixed_janus_stream_labels() {
    let tmp = tempdir().expect("temp dir");
    let raw = tmp.path().join("raw");
    let out = tmp.path().join("out");
    fs::create_dir(&raw).expect("create raw");

    let sdp = [
        "v=0",
        "o=- 1234567890 2 IN IP4 10.20.30.40",
        "s=Mountpoint 0",
        "t=0 0",
        "a=msid-semantic: WMS *",
        "m=video 9 UDP/TLS/RTP/SAVPF 126",
        "c=IN IP4 10.20.30.40",
        "a=msid:janus janusv",
        "a=ssrc:111222333 cname:janus",
        "a=ssrc:444555666 cname:private-cname-value",
        "",
    ]
    .join("\r\n");
    write_json(
        &raw,
        "1700000000001-42-0001-janus-in-event.json",
        &json!({"api": "janus", "direction": "in", "body": {
            "janus": "event", "session_id": 9_876_543_210_u64, "sender": 1_234_567_890_u64,
            "transaction": "rv-1-0a0b0c0d",
            "jsep": {"type": "offer", "sdp": sdp}}}),
    );
    write_json(
        &raw,
        "1700000000002-42-0002-janus-out-keepalive.json",
        &json!({"api": "janus", "direction": "out", "body": {
            "janus": "keepalive", "session_id": 9_876_543_210_u64,
            "transaction": "rv-2-0e0f1011", "apisecret": "private-api-secret"}}),
    );

    let mut redactor = Redactor::new();
    let report = redactor.redact_janus_dir(&raw, &out).expect("redact");
    assert!(
        report.findings.is_empty(),
        "findings: {:?}",
        report.findings
    );

    let names = list_names(&out);
    let event = read_json(&out.join(&names[0]));
    let text = event["body"]["jsep"]["sdp"].as_str().expect("sdp");
    assert!(text.contains("a=msid:janus janusv"));
    assert!(text.contains("a=msid-semantic: WMS *"));
    assert!(text.contains(" cname:janus\r\n"));
    assert!(!text.contains("private-cname-value"));
    assert!(!text.contains("10.20.30.40"));
    assert_eq!(event["body"]["janus"], "event");
    let keepalive = read_json(&out.join(&names[1]));
    assert_eq!(keepalive["body"]["janus"], "keepalive");
    assert_eq!(keepalive["body"]["apisecret"], "made-up-secret");
}
