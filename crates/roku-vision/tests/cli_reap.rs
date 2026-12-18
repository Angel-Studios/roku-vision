//! Shell integration tests for `reap`.
#![forbid(unsafe_code)]

mod common;

use std::fs;
use std::process::Output;
use std::time::Duration;

use common::{TestEnv, json, run};
use tokio::time::timeout;

const TEST_LIMIT: Duration = Duration::from_secs(60);
const FOREIGN_USER_ID: &str = "00000000-0000-4000-8000-000000000099";

fn assert_no_token(output: &Output, token: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stdout.contains(token), "token leaked on stdout: {stdout}");
    assert!(!stderr.contains(token), "token leaked on stderr: {stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reap_lists_with_no_runs() {
    timeout(TEST_LIMIT, async {
        let env = TestEnv::new().await;
        env.standin.add_device("idle-1", "stb");

        let mut cmd = env.with_token();
        cmd.args(["reap", "--json"]);
        let out_json = run(cmd).await;
        assert_no_token(&out_json, env.standin.token());
        assert_eq!(out_json.status.code(), Some(0));
        let body = json(&out_json);
        assert_eq!(body["runs"].as_array().expect("runs array").len(), 0);
        assert_eq!(
            body["removed_journal"]
                .as_array()
                .expect("removed array")
                .len(),
            0
        );
        assert_eq!(body["stopped"].as_array().expect("stopped array").len(), 0);
        assert_eq!(body["notices"].as_array().expect("notices array").len(), 0);

        let mut cmd = env.with_token();
        cmd.args(["reap"]);
        let out_text = run(cmd).await;
        assert_no_token(&out_text, env.standin.token());
        assert_eq!(out_text.status.code(), Some(0));
        assert!(String::from_utf8_lossy(&out_text.stdout).contains("No run of this user runs."));
    })
    .await
    .expect("test within 60 s");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reap_without_yes_stops_nothing() {
    timeout(TEST_LIMIT, async {
        let env = TestEnv::new().await;
        let owned_id = env.standin.add_device("owned-1", "stb");
        let user_id = env.standin.add_device("user-1", "stb");
        let foreign_id = env.standin.add_device("foreign-1", "stb");

        let mut start_cmd = env.with_token();
        start_cmd.args(["devices", "start", "owned-1", "--json"]);
        let started = run(start_cmd).await;
        assert_eq!(started.status.code(), Some(0));
        let owned_run_id = json(&started)["run_id"].as_i64().expect("run_id");
        env.standin.advance(owned_id);

        env.standin
            .start_foreign_run(user_id, &env.standin.user_id(), "test-user");
        env.standin
            .start_foreign_run(foreign_id, FOREIGN_USER_ID, "other-user");

        let mut cmd = env.with_token();
        cmd.args(["reap", "--json"]);
        let out_json = run(cmd).await;
        assert_no_token(&out_json, env.standin.token());
        assert_eq!(out_json.status.code(), Some(0));
        let body = json(&out_json);
        let runs = body["runs"].as_array().expect("runs array");
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().all(|item| item["device_id"] != foreign_id));
        assert_eq!(body["stopped"].as_array().expect("stopped array").len(), 0);
        let notices = body["notices"].as_array().expect("notices array");
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0]["code"], "reap_needs_approval");
        assert_eq!(notices[0]["message"], "pass --yes to stop the runs");

        for id in [owned_id, user_id, foreign_id] {
            assert_eq!(
                env.standin
                    .request_count("POST", &format!("/api/v1/devices/{id}/stop")),
                0
            );
            assert_eq!(env.standin.device_status(id), "running");
        }

        let mut cmd = env.with_token();
        cmd.args(["reap"]);
        let out_text = run(cmd).await;
        assert_no_token(&out_text, env.standin.token());
        assert_eq!(out_text.status.code(), Some(0));
        let stdout = String::from_utf8_lossy(&out_text.stdout);
        let stderr = String::from_utf8_lossy(&out_text.stderr);
        assert!(stdout.contains(&format!("owned-1 ({owned_id})  run {owned_run_id}  owned")));
        assert!(stdout.contains(&format!("user-1 ({user_id})")));
        assert!(stderr.contains("pass --yes to stop the runs"));
    })
    .await
    .expect("test within 60 s");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reap_yes_stops_each_run() {
    timeout(TEST_LIMIT, async {
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(50)));
        let id1 = env.standin.add_device("box-1", "stb");
        let id2 = env.standin.add_device("box-2", "stb");
        env.standin
            .start_foreign_run(id1, &env.standin.user_id(), "test-user");
        env.standin
            .start_foreign_run(id2, &env.standin.user_id(), "test-user");

        let mut cmd = env.with_token();
        cmd.args(["reap", "--yes", "--json"]);
        let out = run(cmd).await;
        assert_no_token(&out, env.standin.token());
        assert_eq!(out.status.code(), Some(0));
        let body = json(&out);
        let stopped = body["stopped"].as_array().expect("stopped array");
        assert_eq!(stopped.len(), 2);
        for item in stopped {
            assert_eq!(item["stop_sent"], true);
            assert_eq!(item["status"], "shutdown");
            assert_eq!(item["runtime_secs"], 125);
            assert_eq!(item["cost_usd"], 0.006944);
        }
        assert_eq!(
            env.standin
                .request_count("POST", &format!("/api/v1/devices/{id1}/stop")),
            1
        );
        assert_eq!(
            env.standin
                .request_count("POST", &format!("/api/v1/devices/{id2}/stop")),
            1
        );
        assert_eq!(env.standin.device_status(id1), "shutdown");
        assert_eq!(env.standin.device_status(id2), "shutdown");
    })
    .await
    .expect("test within 60 s");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reap_skips_protected_device() {
    timeout(TEST_LIMIT, async {
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(50)));
        fs::write(
            env.work.join(".roku-vision.toml"),
            "protect = [\"prod-*\"]\n",
        )
        .expect("write project file");

        let prod_id = env.standin.add_device("prod-1", "stb");
        let dev_id = env.standin.add_device("dev-1", "stb");
        env.standin
            .start_foreign_run(prod_id, &env.standin.user_id(), "test-user");
        env.standin
            .start_foreign_run(dev_id, &env.standin.user_id(), "test-user");

        let mut cmd = env.with_token();
        cmd.args(["reap", "--yes", "--json"]);
        let out = run(cmd).await;
        assert_no_token(&out, env.standin.token());
        assert_eq!(out.status.code(), Some(0));
        let body = json(&out);
        let stopped = body["stopped"].as_array().expect("stopped array");
        assert_eq!(stopped.len(), 1);
        assert_eq!(stopped[0]["device_id"], dev_id);
        let notices = body["notices"].as_array().expect("notices array");
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0]["code"], "protected_skipped");
        assert_eq!(
            notices[0]["message"],
            "the device 'prod-1' matches the protect list; pass --allow-protected"
        );
        assert_eq!(env.standin.device_status(prod_id), "running");
        assert_eq!(env.standin.device_status(dev_id), "shutdown");

        let mut cmd = env.with_token();
        cmd.args(["reap", "--yes", "--allow-protected"]);
        let out_text = run(cmd).await;
        assert_no_token(&out_text, env.standin.token());
        assert_eq!(out_text.status.code(), Some(0));
        let stdout = String::from_utf8_lossy(&out_text.stdout);
        assert!(stdout.contains(&format!("Stopped prod-1 ({prod_id})")));
        assert!(stdout.contains("USD 0.01"));
        assert_eq!(env.standin.device_status(prod_id), "shutdown");
    })
    .await
    .expect("test within 60 s");
}
