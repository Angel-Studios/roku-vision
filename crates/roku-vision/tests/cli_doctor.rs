//! Shell integration tests for `doctor`.
#![forbid(unsafe_code)]

mod common;

use common::{TestEnv, json, run};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_text_and_json_require_no_token() {
    let env = TestEnv::new().await;

    let mut text_cmd = env.command();
    text_cmd.arg("doctor");
    let text_out = run(text_cmd).await;
    assert_eq!(text_out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&text_out.stdout);
    assert!(
        stdout.lines().any(|line| line.starts_with("decoder: ok")),
        "stdout:\n{stdout}"
    );
    assert!(
        stdout.lines().any(|line| line.starts_with("audio: ")),
        "stdout:\n{stdout}"
    );

    let mut json_cmd = env.command();
    json_cmd.args(["doctor", "--json"]);
    let json_out = run(json_cmd).await;
    assert_eq!(json_out.status.code(), Some(0));
    let body = json(&json_out);
    assert_eq!(body["ok"], true);
    assert_eq!(body["checks"][0]["name"], "decoder");
    assert_eq!(body["checks"][0]["status"], "ok");
    let audio = body["checks"]
        .as_array()
        .expect("checks array")
        .iter()
        .find(|check| check["name"] == "audio")
        .expect("audio check");
    assert!(
        audio["status"] == "ok" || audio["status"] == "warn",
        "audio check: {audio}"
    );
}
