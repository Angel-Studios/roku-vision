//! Shell integration tests for `logs` and `console` commands.
#![forbid(unsafe_code)]

mod common;

use std::io::Write as _;
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::{TestEnv, json, run, wait_child};
use serde_json::Value;

async fn start_ready_device(env: &TestEnv, name: &str) -> i64 {
    let id = env.standin.add_device(name, "stb");
    let mut cmd = env.with_token();
    cmd.args(["devices", "start", name]);
    assert_eq!(run(cmd).await.status.code(), Some(0));
    env.standin.advance(id);
    env.standin.set_instance_ready(id, true);
    id
}

async fn wait_for_port_request(env: &TestEnv, uuid: &str, port: u16, before: usize) {
    let path = format!("/instance/{uuid}/api/v0/ports/{port}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while env.standin.request_count("GET", &path) <= before {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for port request {path}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Give the upgrade handler time to subscribe to the port broadcast channel.
    tokio::time::sleep(Duration::from_millis(30)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logs_brightscript_and_firmware() {
    let env = TestEnv::new().await;
    let _ = start_ready_device(&env, "box-1").await;

    let mut bs = env.with_token();
    bs.args(["logs", "brightscript", "--lines", "1"]);
    let bs_out = run(bs).await;
    assert_eq!(bs_out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(bs_out.stdout).expect("UTF-8"),
        "made-up console banner\n"
    );

    let mut bs_json = env.with_token();
    bs_json.args(["logs", "brightscript", "--lines", "1", "--json"]);
    let bs_json_out = run(bs_json).await;
    assert_eq!(bs_json_out.status.code(), Some(0));
    let body = json(&bs_json_out);
    assert_eq!(body["source"], "brightscript");
    assert_eq!(body["port"], 8085);
    assert_eq!(body["text"], "made-up console banner");

    let mut fw = env.with_token();
    fw.args(["logs", "firmware", "--from-start", "--lines", "2", "--json"]);
    let fw_out = run(fw).await;
    assert_eq!(fw_out.status.code(), Some(0));
    let fw_text = String::from_utf8(fw_out.stdout).expect("UTF-8");
    let lines: Vec<Value> = fw_text
        .lines()
        .map(|line| serde_json::from_str(line).expect("JSON line"))
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["text"], "made-up log line 1");
    assert_eq!(lines[1]["text"], "made-up log line 2");

    let mut fw_dur = env.with_token();
    fw_dur.args(["logs", "firmware", "--duration", "1s"]);
    let fw_dur_out = run(fw_dur).await;
    assert_eq!(fw_dur_out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&fw_dur_out.stdout).contains("made-up log line 2"));

    let mut zero_lines = env.with_token();
    zero_lines.args(["logs", "firmware", "--lines", "0"]);
    assert_eq!(run(zero_lines).await.status.code(), Some(2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logs_scenegraph_push_and_socket_close() {
    let env = TestEnv::new().await;
    let id = start_ready_device(&env, "box-1").await;
    let uuid = env.standin.instance_uuid(id).expect("instance uuid");
    let port_path = format!("/instance/{uuid}/api/v0/ports/8080");

    let before = env.standin.request_count("GET", &port_path);
    let mut cmd = env.std_with_token();
    cmd.args(["logs", "scenegraph", "--lines", "2"]);
    let child = cmd.spawn().expect("spawn logs scenegraph");
    wait_for_port_request(&env, &uuid, 8080, before).await;

    env.standin.push_port_data(id, 8080, b"ab");
    env.standin.push_port_data(id, 8080, b"c\r\nd\n");
    let out = tokio::time::timeout(Duration::from_secs(5), wait_child(child))
        .await
        .expect("child finishes");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8(out.stdout).expect("UTF-8"), "abc\nd\n");

    let before_close = env.standin.request_count("GET", &port_path);
    let mut close_cmd = env.std_with_token();
    close_cmd.args(["logs", "scenegraph"]);
    let close_child = close_cmd.spawn().expect("spawn logs for close");
    wait_for_port_request(&env, &uuid, 8080, before_close).await;

    env.standin.close_port_sockets(id);
    let close_out = tokio::time::timeout(Duration::from_secs(5), wait_child(close_child))
        .await
        .expect("child finishes on socket close");
    assert_eq!(close_out.status.code(), Some(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn console_send_raw_stdin_and_errors() {
    let env = TestEnv::new().await;
    let _ = start_ready_device(&env, "box-1").await;

    let mut send_cmd = env.with_token();
    send_cmd.args([
        "console", "8080", "--send", "hello", "--lines", "1", "--json",
    ]);
    let send_out = run(send_cmd).await;
    assert_eq!(send_out.status.code(), Some(0));
    let body = json(&send_out);
    assert_eq!(body["source"], "console");
    assert_eq!(body["port"], 8080);
    assert_eq!(body["text"], "echo:hello");

    let mut raw_cmd = env.with_token();
    raw_cmd.args(["console", "8085", "--duration", "1s"]);
    let raw_out = run(raw_cmd).await;
    assert_eq!(raw_out.status.code(), Some(0));
    assert_eq!(raw_out.stdout, b"made-up console banner\r\n");

    let mut stdin_cmd = env.std_with_token();
    stdin_cmd
        .args(["console", "8080", "--stdin", "--lines", "1"])
        .stdin(Stdio::piped());
    let mut child = stdin_cmd.spawn().expect("spawn console stdin");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"ping\n")
        .expect("write stdin");
    let stdin_out = tokio::time::timeout(Duration::from_secs(5), wait_child(child))
        .await
        .expect("console stdin finishes");
    assert_eq!(stdin_out.status.code(), Some(0));
    assert_eq!(stdin_out.stdout, b"echo:ping\r\n");

    let mut bad_port = env.with_token();
    bad_port.args(["console", "1234"]);
    assert_eq!(run(bad_port).await.status.code(), Some(2));

    let mut closed_port = env.with_token();
    closed_port.args(["console", "8081"]);
    assert_eq!(run(closed_port).await.status.code(), Some(8));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logs_no_device_returns_exit_4() {
    let env = TestEnv::new().await;
    let mut cmd = env.with_token();
    cmd.args(["logs", "firmware"]);
    assert_eq!(run(cmd).await.status.code(), Some(4));
}
