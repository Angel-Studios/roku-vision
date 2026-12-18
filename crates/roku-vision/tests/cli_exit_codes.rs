//! Shell integration tests for the exit code table and token redaction.
#![forbid(unsafe_code)]

mod common;

use std::fs;
use std::net::TcpListener;

use common::{TestEnv, json, run};
use serde_json::json as json_value;

fn assert_json_error(output: &std::process::Output, code: i32, kind: &str) {
    assert_eq!(output.status.code(), Some(code));
    let body = json(output);
    assert_eq!(body["error"]["kind"], kind);
    assert_eq!(body["error"]["exit_code"], code);
    assert!(String::from_utf8_lossy(&output.stderr).contains("error:"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_code_0_me() {
    let env = TestEnv::new().await;
    let mut cmd = env.with_token();
    cmd.args(["me", "--json"]);
    let out = run(cmd).await;
    assert_eq!(out.status.code(), Some(0));
    assert!(json(&out).get("error").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_code_1_delete_live_snapshot() {
    let env = TestEnv::new().await;
    env.standin.add_device("box-1", "stb");
    let mut cmd = env.with_token();
    cmd.args(["snapshots", "delete", "box-1", "live", "--json"]);
    let out = run(cmd).await;
    assert_json_error(&out, 1, "invalid");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_code_2_ambiguous_and_clap_error() {
    let env = TestEnv::new().await;
    env.standin.add_device("dup", "stb");
    env.standin.add_device("dup", "stb");

    let mut cmd = env.with_token();
    cmd.args(["devices", "show", "dup", "--json"]);
    let ambiguous = run(cmd).await;
    assert_json_error(&ambiguous, 2, "ambiguous");

    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "--json"]);
    let clap_err = run(cmd).await;
    assert_eq!(clap_err.status.code(), Some(2));
    assert!(clap_err.stdout.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_code_3_no_token() {
    let env = TestEnv::new().await;
    let mut cmd = env.command();
    cmd.args(["me", "--json"]);
    let out = run(cmd).await;
    assert_json_error(&out, 3, "auth");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_code_4_unknown_device() {
    let env = TestEnv::new().await;
    let mut cmd = env.with_token();
    cmd.args(["devices", "show", "no-such-device", "--json"]);
    let out = run(cmd).await;
    assert_json_error(&out, 4, "not_found");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_code_5_start_conflict() {
    let env = TestEnv::new().await;
    let id = env.standin.add_device("busy-box", "stb");
    env.standin.fail_next(
        "POST",
        &format!("/api/v1/devices/{id}/start"),
        409,
        json_value!({ "detail": "busy" }),
        1,
    );
    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "busy-box", "--json"]);
    let out = run(cmd).await;
    assert_json_error(&out, 5, "busy");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_code_6_rate_limit() {
    let env = TestEnv::new().await;
    env.standin.fail_next(
        "GET",
        "/api/v1/devices",
        429,
        json_value!({ "detail": "rate limit" }),
        1,
    );
    let mut cmd = env.with_token();
    cmd.args(["devices", "list", "--json"]);
    let out = run(cmd).await;
    assert_json_error(&out, 6, "account_limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_code_7_wait_time_limit() {
    let env = TestEnv::new().await;
    env.standin.add_device("idle-box", "stb");
    let mut cmd = env.with_token();
    cmd.args(["devices", "wait", "idle-box", "--timeout", "1s", "--json"]);
    let out = run(cmd).await;
    assert_json_error(&out, 7, "time_limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_code_7_wait_ready_time_limit() {
    let env = TestEnv::new().await;
    let id = env.standin.add_device("ready-timeout", "stb");
    let mut start = env.with_token();
    start.args(["devices", "start", "ready-timeout"]);
    assert_eq!(run(start).await.status.code(), Some(0));
    env.standin.advance(id);

    let mut cmd = env.with_token();
    cmd.args([
        "devices",
        "wait",
        &id.to_string(),
        "--ready",
        "--timeout",
        "1s",
        "--json",
    ]);
    let out = run(cmd).await;
    assert_json_error(&out, 7, "time_limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_code_9_ecp_device_refused() {
    let env = TestEnv::new().await;
    let id = env.standin.add_device("ecp-refused", "stb");
    let mut start = env.with_token();
    start.args(["devices", "start", "ecp-refused"]);
    assert_eq!(run(start).await.status.code(), Some(0));
    env.standin.advance(id);
    env.standin.set_instance_ready(id, true);
    env.standin.set_ecp_refused(id, true);

    let mut cmd = env.with_token();
    cmd.args(["ecp", "get", "query/device-info", "--json"]);
    let out = run(cmd).await;
    assert_json_error(&out, 9, "device_refused");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_code_8_closed_server_port() {
    let env = TestEnv::new().await;
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind port");
    let port = listener.local_addr().expect("local addr").port();
    drop(listener);

    let cfg =
        format!("[developer]\nserver_url = \"http://127.0.0.1:{port}\"\nkey_store = \"file\"\n");
    fs::write(env.config.join("config.toml"), cfg).expect("write closed-port config");

    let mut cmd = env.with_token();
    cmd.args(["me", "--json"]);
    let out = run(cmd).await;
    assert_json_error(&out, 8, "unavailable");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_output_contains_token() {
    let env = TestEnv::new().await;
    let token = env.standin.token().to_owned();
    env.standin.add_device("box-1", "stb");

    for json_flag in [false, true] {
        let mut login = env.command();
        login.args(["auth", "login"]);
        if json_flag {
            login.arg("--json");
        }
        login.write_stdin(format!("{token}\n"));
        let out = run(login).await;
        assert_eq!(out.status.code(), Some(0));
        assert!(!String::from_utf8_lossy(&out.stdout).contains(&token));
        assert!(!String::from_utf8_lossy(&out.stderr).contains(&token));

        for args in [
            &["auth", "status"][..],
            &["me"][..],
            &["devices", "list"][..],
        ] {
            let mut cmd = env.command();
            cmd.args(args);
            if json_flag {
                cmd.arg("--json");
            }
            let out = run(cmd).await;
            assert_eq!(
                out.status.code(),
                Some(0),
                "args: {args:?} json={json_flag}"
            );
            assert!(!String::from_utf8_lossy(&out.stdout).contains(&token));
            assert!(!String::from_utf8_lossy(&out.stderr).contains(&token));
        }
    }
}
