//! Shell integration tests for `me`, `usage`, and `firmware list`.
#![forbid(unsafe_code)]

mod common;

use common::{TestEnv, json, run};
use serde_json::json as json_value;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn me_usage_and_firmware_commands() {
    let env = TestEnv::new().await;

    let mut cmd = env.with_token();
    cmd.args(["me", "--json"]);
    let me_json = run(cmd).await;
    assert_eq!(me_json.status.code(), Some(0));
    let me_body = json(&me_json);
    assert_eq!(me_body["user"]["id"], env.standin.user_id());
    assert_eq!(me_body["organisation"]["max_project_runtime_secs"], 14_400);
    assert_eq!(me_body["trial"]["mins_used"], 42);

    let mut cmd = env.with_token();
    cmd.args(["me"]);
    let me_text = run(cmd).await;
    assert_eq!(me_text.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&me_text.stdout).contains("Example Org"));

    let mut cmd = env.with_token();
    cmd.args(["usage", "--json"]);
    let usage = run(cmd).await;
    assert_eq!(usage.status.code(), Some(0));
    assert_eq!(json(&usage)["total_minutes"], 420);

    let mut cmd = env.with_token();
    cmd.args(["usage", "--org", "--json"]);
    let org_usage = run(cmd).await;
    assert_eq!(org_usage.status.code(), Some(0));
    assert_eq!(json(&org_usage)["scope"], "organisation");

    let mut cmd = env.with_token();
    cmd.args(["usage", "--days", "0"]);
    let bad_days = run(cmd).await;
    assert_eq!(bad_days.status.code(), Some(2));

    let mut cmd = env.with_token();
    cmd.args(["firmware", "list", "--json"]);
    let fw_all = run(cmd).await;
    assert_eq!(fw_all.status.code(), Some(0));
    assert_eq!(json(&fw_all).as_array().expect("array").len(), 4);

    let mut cmd = env.with_token();
    cmd.args(["firmware", "list", "--type", "tv", "--json"]);
    let fw_tv = run(cmd).await;
    assert_eq!(fw_tv.status.code(), Some(0));
    assert_eq!(json(&fw_tv).as_array().expect("array").len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_503_returns_exit_code_8_and_json_error() {
    let env = TestEnv::new().await;
    env.standin.fail_next(
        "GET",
        "/api/v1/user/me",
        503,
        json_value!({ "detail": "down" }),
        2,
    );

    let mut cmd = env.with_token();
    cmd.args(["me", "--json"]);
    let out = run(cmd).await;
    assert_eq!(out.status.code(), Some(8));
    let body = json(&out);
    assert_eq!(body["error"]["kind"], "unavailable");
    assert_eq!(body["error"]["exit_code"], 8);
    assert!(String::from_utf8_lossy(&out.stderr).contains("error:"));
}
