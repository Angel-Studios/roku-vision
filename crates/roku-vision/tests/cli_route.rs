//! Shell integration tests for routing control commands and `screenshot` through a host.
#![forbid(unsafe_code)]

mod common;

use std::fs;
use std::time::Duration;

use common::{TestEnv, json, run};
use rv_api::{ApiToken, INSTANCE_FILE_VERSION, InstanceDir, InstanceFile};
use rv_engine::Secret;
use rv_testkit::media::live_clip_packets;
use rv_testkit::rce::MediaStandInConfig;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::time::timeout;

const TEST_LIMIT: Duration = Duration::from_secs(60);
const WAIT_LIMIT: Duration = Duration::from_secs(20);
const DEV_PASSWORD: &str = "route-dev-pass";

fn assert_no_secrets(stdout: &str, stderr: &str, secrets: &[&str]) {
    for secret in secrets {
        assert!(!stdout.contains(secret), "stdout leaked secret");
        assert!(!stderr.contains(secret), "stderr leaked secret");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_commands_route_through_host_and_respect_no_host() {
    timeout(TEST_LIMIT, async {
        rv_engine::install_crypto_provider();
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(50)));
        let id = env.standin.add_device("box-1", "stb");
        env.standin.set_dev_password(id, DEV_PASSWORD);
        let rce_token = env.standin.token().to_owned();

        let _media = env
            .standin
            .enable_media(MediaStandInConfig {
                clip: live_clip_packets(),
                speed: 1.0,
                repeat: true,
                rtx: true,
                ..Default::default()
            })
            .await;

        let mut child = env.spawn_serve(&["box-1", "--api-listen", "127.0.0.1:0"]);
        let _ = child.host_line(WAIT_LIMIT);
        let _ = child.wait_event(WAIT_LIMIT, |v| {
            v["event"] == "state" && v["state"]["state"] == "ready"
        });
        let _ = child.wait_event(WAIT_LIMIT, |v| {
            v["event"] == "video" && v["video"]["state"] == "live"
        });

        let dir = InstanceDir::new(&env.state);
        let api_token = dir
            .read(id)
            .expect("read")
            .expect("present")
            .token
            .expose()
            .to_owned();
        let secrets = [rce_token.as_str(), api_token.as_str(), DEV_PASSWORD];

        // key press/down/up
        let mut cmd = env.with_token();
        cmd.args(["key", "press", "Home", "--json"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(0));
        assert_no_secrets(
            &String::from_utf8_lossy(&out.stdout),
            &String::from_utf8_lossy(&out.stderr),
            &secrets,
        );
        child.wait_stderr_contains(WAIT_LIMIT, "api: POST /v1/session/keys 200");
        assert!(
            env.standin
                .keys(id)
                .iter()
                .any(|(k, v)| k == "keypress" && v == "Home")
        );

        let mut cmd = env.with_token();
        cmd.args(["key", "down", "Down", "--json"]);
        assert_eq!(run(cmd).await.status.code(), Some(0));
        let mut cmd = env.with_token();
        cmd.args(["key", "up", "Down", "--json"]);
        assert_eq!(run(cmd).await.status.code(), Some(0));

        // text
        let mut cmd = env.with_token();
        cmd.args(["text", "ok", "--json"]);
        assert_eq!(run(cmd).await.status.code(), Some(0));
        child.wait_stderr_contains(WAIT_LIMIT, "api: POST /v1/session/text 200");

        // app list, active, launch
        let mut cmd = env.with_token();
        cmd.args(["app", "list", "--json"]);
        assert_eq!(run(cmd).await.status.code(), Some(0));
        let mut cmd = env.with_token();
        cmd.args(["app", "active", "--json"]);
        assert_eq!(run(cmd).await.status.code(), Some(0));
        let mut cmd = env.with_token();
        cmd.args(["app", "launch", "dev", "--param", "a=1", "--json"]);
        assert_eq!(run(cmd).await.status.code(), Some(0));
        assert!(
            env.standin
                .ecp_launches(id)
                .iter()
                .any(|p| p == "launch/dev?a=1")
        );

        // ecp get and post
        let mut cmd = env.with_token();
        cmd.args(["ecp", "get", "query/device-info", "--json"]);
        assert_eq!(run(cmd).await.status.code(), Some(0));
        let mut cmd = env.with_token();
        cmd.args(["ecp", "post", "keypress/Home", "--json"]);
        assert_eq!(run(cmd).await.status.code(), Some(0));

        // sideload install and delete (with RCE_DEV_PASSWORD)
        let zip_path = env.work.join("chan.zip");
        fs::write(&zip_path, b"PK\x03\x04payload").expect("write zip");
        let mut cmd = env.with_token();
        cmd.env("RCE_DEV_PASSWORD", DEV_PASSWORD);
        cmd.args(["sideload", "install", zip_path.to_str().unwrap(), "--json"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(0));
        assert_no_secrets(
            &String::from_utf8_lossy(&out.stdout),
            &String::from_utf8_lossy(&out.stderr),
            &secrets,
        );

        let mut cmd = env.with_token();
        cmd.env("RCE_DEV_PASSWORD", DEV_PASSWORD);
        cmd.args(["sideload", "delete", "--json"]);
        assert_eq!(run(cmd).await.status.code(), Some(0));

        // Wait for stable frame, then screenshot through host.
        let mut wait_cmd = env.with_token();
        wait_cmd.args([
            "session",
            "wait",
            "--stable",
            "--quiet",
            "150ms",
            "--timeout",
            "15s",
        ]);
        assert_eq!(run(wait_cmd).await.status.code(), Some(0));

        let still_path = env.work.join("out.png");
        let mut cmd = env.with_token();
        cmd.args(["screenshot", "-o", still_path.to_str().unwrap(), "--json"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(0));
        let shot = json(&out);
        assert_eq!(shot["path"], still_path.to_str().unwrap());
        assert!(still_path.exists());
        child.wait_stderr_contains(WAIT_LIMIT, "api: GET /v1/session/screenshot 200");

        // logs firmware --after 0 --lines 2 --json
        tokio::time::sleep(Duration::from_millis(200)).await;
        env.standin.push_firmware_log(id, "route-log-1\n");
        env.standin.push_firmware_log(id, "route-log-2\n");
        let mut cmd = env.with_token();
        cmd.args([
            "logs",
            "firmware",
            "--after",
            "0",
            "--lines",
            "2",
            "--duration",
            "5s",
            "--json",
        ]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(0));
        let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| serde_json::from_str(l).expect("log line json"))
            .collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0]["cursor"].is_u64());
        assert!(lines[1]["cursor"].is_u64());

        // --no-host goes directly (no new request line in host stderr).
        let stderr_before = child.stderr_text().len();
        let mut cmd = env.with_token();
        cmd.args([
            "key",
            "press",
            "Back",
            "--no-host",
            "--device",
            "box-1",
            "--json",
        ]);
        assert_eq!(run(cmd).await.status.code(), Some(0));
        assert_eq!(child.stderr_text().len(), stderr_before);
        assert!(
            env.standin
                .keys(id)
                .iter()
                .any(|(k, v)| k == "keypress" && v == "Back")
        );

        // Close via session close.
        let mut cmd = env.with_token();
        cmd.args(["session", "close", "--json"]);
        assert_eq!(run(cmd).await.status.code(), Some(0));
        assert_eq!(child.wait_exit(WAIT_LIMIT).code(), Some(0));
        assert_no_secrets(&child.stdout_text(), &child.stderr_text(), &secrets);

        // --after with no host gives exit code 2.
        let mut cmd = env.with_token();
        cmd.args(["logs", "firmware", "--after", "0"]);
        assert_eq!(run(cmd).await.status.code(), Some(2));
    })
    .await
    .expect("test finished in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn route_handles_stale_file_and_two_hosts_ambiguity() {
    timeout(TEST_LIMIT, async {
        rv_engine::install_crypto_provider();
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(50)));
        let id1 = env.standin.add_device("box-1", "stb");
        let _id2 = env.standin.add_device("box-2", "stb");

        // Start box-1 directly on stand-in, write a stale instance file, run key press.
        env.standin
            .start_foreign_run(id1, &env.standin.user_id(), "user");
        env.standin.set_instance_ready(id1, true);
        let closed = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let closed_addr = closed.local_addr().expect("addr");
        drop(closed);
        let dir = InstanceDir::new(&env.state);
        let stale = InstanceFile {
            version: INSTANCE_FILE_VERSION,
            pid: 12_345,
            profile: String::from("default"),
            device_id: id1,
            device_name: String::from("box-1"),
            api_url: format!("http://{closed_addr}"),
            token: ApiToken::from_secret(Secret::new("stale-secret")),
            started_at: String::from("2026-12-17T20:00:00Z"),
            window: false,
        };
        let _g = dir.write(&stale).expect("write stale");

        let mut cmd = env.with_token();
        cmd.args(["key", "press", "Home", "--device", "box-1", "--json"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(0));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("removed the instance file of device"));
        assert!(!dir.file_path(id1).exists());

        // Two hosts with no --device gives exit code 2.
        let mut c1 = env.spawn_serve(&["box-1", "--no-video"]);
        let _ = c1.host_line(WAIT_LIMIT);
        let mut c2 = env.spawn_serve(&["box-2", "--no-video"]);
        let _ = c2.host_line(WAIT_LIMIT);

        let mut cmd = env.with_token();
        cmd.args(["key", "press", "Home"]);
        assert_eq!(run(cmd).await.status.code(), Some(2));

        let mut close1 = env.with_token();
        close1.args(["session", "close", "--device", "box-1", "--stop"]);
        let _ = run(close1).await;
        let mut close2 = env.with_token();
        close2.args(["session", "close", "--device", "box-2", "--stop"]);
        let _ = run(close2).await;
        let _ = c1.wait_exit(WAIT_LIMIT);
        let _ = c2.wait_exit(WAIT_LIMIT);
    })
    .await
    .expect("test finished in time");
}
