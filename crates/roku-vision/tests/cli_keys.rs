//! Shell integration tests for `key`, `text`, and `devices wait --ready`.
#![forbid(unsafe_code)]

mod common;

use std::fs;
use std::io::Write as _;
use std::process::Stdio;

use common::{TestEnv, json, run, wait_child};
use serde_json::json as json_val;

const FOREIGN_USER_ID: &str = "00000000-0000-4000-8000-000000000099";

async fn start_ready_device(env: &TestEnv, name: &str) -> i64 {
    let id = env.standin.add_device(name, "stb");
    let mut cmd = env.with_token();
    cmd.args(["devices", "start", name]);
    let started = run(cmd).await;
    assert_eq!(started.status.code(), Some(0));
    env.standin.advance(id);
    env.standin.set_instance_ready(id, true);
    id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn key_press_down_up_and_text_output() {
    let env = TestEnv::new().await;
    let id = start_ready_device(&env, "box-1").await;

    let mut cmd = env.with_token();
    cmd.args([
        "key",
        "press",
        "Home",
        "down",
        "Select",
        "--device",
        &id.to_string(),
        "--json",
    ]);
    let out = run(cmd).await;
    assert_eq!(out.status.code(), Some(0));
    let body = json(&out);
    assert_eq!(body["keys"], json_val!(["Home", "Down", "Select"]));
    assert_eq!(body["action"], "press");
    assert_eq!(body["device_id"], id);

    assert_eq!(
        env.standin.keys(id),
        vec![
            (String::from("keypress"), String::from("Home")),
            (String::from("keypress"), String::from("Down")),
            (String::from("keypress"), String::from("Select")),
        ]
    );

    let mut text_cmd = env.with_token();
    text_cmd.args(["key", "press", "Back"]);
    let text_out = run(text_cmd).await;
    assert_eq!(text_out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&text_out.stdout);
    assert!(
        stdout.lines().any(|line| line.starts_with("keys:")),
        "stdout: {stdout}"
    );

    let mut down = env.with_token();
    down.args(["key", "down", "Up"]);
    assert_eq!(run(down).await.status.code(), Some(0));

    let mut up = env.with_token();
    up.args(["key", "up", "Up"]);
    assert_eq!(run(up).await.status.code(), Some(0));

    let all_keys = env.standin.keys(id);
    assert_eq!(
        &all_keys[all_keys.len() - 2..],
        &[
            (String::from("keydown"), String::from("Up")),
            (String::from("keyup"), String::from("Up")),
        ]
    );

    let mut bad_key = env.with_token();
    bad_key.args(["key", "press", "NoSuchKey"]);
    assert_eq!(run(bad_key).await.status.code(), Some(2));

    let mut bad_delay = env.with_token();
    bad_delay.args(["key", "press", "Home", "--delay", "2m"]);
    assert_eq!(run(bad_delay).await.status.code(), Some(2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn key_press_target_selection_and_env() {
    let env = TestEnv::new().await;
    let first = start_ready_device(&env, "box-1").await;

    let mut auto = env.with_token();
    auto.args(["key", "press", "Home"]);
    assert_eq!(run(auto).await.status.code(), Some(0));
    assert_eq!(env.standin.keys(first).len(), 1);

    let second = start_ready_device(&env, "box-2").await;

    let mut via_env = env.with_token();
    via_env
        .env("ROKU_VISION_DEVICE", second.to_string())
        .args(["key", "press", "Play"]);
    assert_eq!(run(via_env).await.status.code(), Some(0));
    assert_eq!(
        env.standin.keys(second),
        vec![(String::from("keypress"), String::from("Play"))]
    );

    let mut override_cmd = env.with_token();
    override_cmd
        .env("ROKU_VISION_DEVICE", second.to_string())
        .args(["key", "press", "Info", "--device", &first.to_string()]);
    assert_eq!(run(override_cmd).await.status.code(), Some(0));
    assert_eq!(env.standin.keys(first).len(), 2);
    assert_eq!(env.standin.keys(second).len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_argument_and_stdin_hide_secret() {
    let env = TestEnv::new().await;
    let id = start_ready_device(&env, "box-1").await;

    let mut simple = env.with_token();
    simple.args(["text", "a b", "--json"]);
    let simple_out = run(simple).await;
    assert_eq!(simple_out.status.code(), Some(0));
    let simple_body = json(&simple_out);
    assert_eq!(simple_body["characters"], 3);
    assert_eq!(
        env.standin.keys(id),
        vec![
            (String::from("keypress"), String::from("Lit_a")),
            (String::from("keypress"), String::from("Lit_%20")),
            (String::from("keypress"), String::from("Lit_b")),
        ]
    );

    let secret = "made-up-secret-text";
    let mut secret_cmd = env.with_token();
    secret_cmd.args(["text", secret, "--json"]);
    let secret_out = run(secret_cmd).await;
    assert_eq!(secret_out.status.code(), Some(0));
    let secret_body = json(&secret_out);
    assert_eq!(secret_body["characters"], 19);
    assert!(!String::from_utf8_lossy(&secret_out.stdout).contains(secret));
    assert!(!String::from_utf8_lossy(&secret_out.stderr).contains(secret));

    let before_count = env.standin.keys(id).len();
    let mut stdin_cmd = env.std_with_token();
    stdin_cmd
        .args(["text", "--stdin", "--json"])
        .stdin(Stdio::piped());
    let mut child = stdin_cmd.spawn().expect("spawn text --stdin");
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(format!("{secret}\n").as_bytes())
        .expect("write stdin");
    let stdin_out = wait_child(child).await;
    assert_eq!(stdin_out.status.code(), Some(0));
    let stdin_body = json(&stdin_out);
    assert_eq!(stdin_body["characters"], 19);
    assert_eq!(env.standin.keys(id).len() - before_count, 19);
    assert!(!String::from_utf8_lossy(&stdin_out.stdout).contains(secret));
    assert!(!String::from_utf8_lossy(&stdin_out.stderr).contains(secret));

    let mut neither = env.with_token();
    neither.args(["text"]);
    assert_eq!(run(neither).await.status.code(), Some(2));

    let mut both = env.with_token();
    both.args(["text", "hi", "--stdin"]);
    assert_eq!(run(both).await.status.code(), Some(2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_exit_codes_for_target_and_state() {
    let env = TestEnv::new().await;

    let mut none = env.with_token();
    none.args(["key", "press", "Home"]);
    assert_eq!(run(none).await.status.code(), Some(4));

    let foreign_id = env.standin.add_device("foreign-1", "stb");
    env.standin
        .start_foreign_run(foreign_id, FOREIGN_USER_ID, "other-user");
    env.standin.set_instance_ready(foreign_id, true);

    let mut foreign_denied = env.with_token();
    foreign_denied.args(["key", "press", "Home", "--device", "foreign-1"]);
    assert_eq!(run(foreign_denied).await.status.code(), Some(2));

    let mut foreign_ok = env.with_token();
    foreign_ok.args([
        "key",
        "press",
        "Home",
        "--device",
        "foreign-1",
        "--allow-foreign",
    ]);
    assert_eq!(run(foreign_ok).await.status.code(), Some(0));

    let pending_id = env.standin.add_device("pending-1", "stb");
    let mut start_pending = env.with_token();
    start_pending.args(["devices", "start", "pending-1"]);
    assert_eq!(run(start_pending).await.status.code(), Some(0));

    let mut pending_cmd = env.with_token();
    pending_cmd.args(["key", "press", "Home", "--device", &pending_id.to_string()]);
    assert_eq!(run(pending_cmd).await.status.code(), Some(8));

    env.standin.advance(pending_id);
    env.standin.set_instance_ready(pending_id, false);
    let mut not_ready = env.with_token();
    not_ready.args(["key", "press", "Home", "--device", &pending_id.to_string()]);
    assert_eq!(run(not_ready).await.status.code(), Some(8));

    fs::write(
        env.work.join(".roku-vision.toml"),
        "protect = [\"prod-*\"]\n",
    )
    .expect("write project protect");
    let prod_id = env.standin.add_device("prod-1", "stb");
    let mut start_prod = env.with_token();
    start_prod.args(["devices", "start", "prod-1", "--allow-protected"]);
    assert_eq!(run(start_prod).await.status.code(), Some(0));
    env.standin.advance(prod_id);
    env.standin.set_instance_ready(prod_id, true);

    let mut prod_denied = env.with_token();
    prod_denied.args(["key", "press", "Home", "--device", "prod-1"]);
    assert_eq!(run(prod_denied).await.status.code(), Some(2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devices_wait_ready_and_conflicts() {
    let env = TestEnv::new().await;
    let id = env.standin.add_device("box-1", "stb");
    let mut start = env.with_token();
    start.args(["devices", "start", "box-1"]);
    assert_eq!(run(start).await.status.code(), Some(0));
    env.standin.advance(id);
    env.standin.set_instance_ready(id, true);

    let mut ready_cmd = env.with_token();
    ready_cmd.args(["devices", "wait", &id.to_string(), "--ready", "--json"]);
    let ready_out = run(ready_cmd).await;
    assert_eq!(ready_out.status.code(), Some(0));
    let body = json(&ready_out);
    assert_eq!(body["device_id"], id);
    assert_eq!(body["ready"], true);

    env.standin.set_instance_ready(id, false);
    let mut timeout_cmd = env.with_token();
    timeout_cmd.args([
        "devices",
        "wait",
        &id.to_string(),
        "--ready",
        "--timeout",
        "1s",
    ]);
    assert_eq!(run(timeout_cmd).await.status.code(), Some(7));

    let mut conflict_cmd = env.with_token();
    conflict_cmd.args([
        "devices",
        "wait",
        &id.to_string(),
        "--ready",
        "--status",
        "shutdown",
    ]);
    assert_eq!(run(conflict_cmd).await.status.code(), Some(2));
}
