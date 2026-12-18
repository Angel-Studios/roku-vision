//! Shell integration tests for `open` arguments, local API checks, and `version`.
#![forbid(unsafe_code)]
#![cfg(feature = "gui")]

mod common;

use std::fs;
use std::net::TcpListener;
use std::time::Duration;

use common::{TestEnv, json, run};
use rv_api::{ApiClient, CloseRequest, InstanceDir};
use rv_engine::config::PROJECT_FILE_NAME;
use tokio::time::timeout;

const TEST_TIMEOUT: Duration = Duration::from_secs(60);
const WAIT_LIMIT: Duration = Duration::from_secs(15);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_help_lists_window_options() {
    timeout(TEST_TIMEOUT, async {
        let env = TestEnv::new().await;
        let mut cmd = env.command();
        cmd.args(["open", "--help"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(0));
        let help = String::from_utf8_lossy(&out.stdout);
        assert!(help.contains("--window"), "stdout: {help}");
        assert!(help.contains("--remote"), "stdout: {help}");
        assert!(help.contains("--always-on-top"), "stdout: {help}");
        assert!(help.contains("--api-listen"), "stdout: {help}");
        assert!(help.contains("--no-api"), "stdout: {help}");
        assert!(help.contains("--press-delay"), "stdout: {help}");
        assert!(!help.contains("--script"), "stdout: {help}");
        assert!(!help.contains("--stats"), "stdout: {help}");
    })
    .await
    .expect("open_help_lists_window_options timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_api_listen_non_loopback_is_usage() {
    timeout(TEST_TIMEOUT, async {
        let env = TestEnv::new().await;
        let mut cmd = env.command();
        cmd.args(["open", "1", "--api-listen", "0.0.0.0:0"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(2));
    })
    .await
    .expect("open_api_listen_non_loopback_is_usage timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_api_listen_with_no_api_is_usage() {
    timeout(TEST_TIMEOUT, async {
        let env = TestEnv::new().await;
        let mut cmd = env.command();
        cmd.args(["open", "1", "--api-listen", "127.0.0.1:0", "--no-api"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(2));
    })
    .await
    .expect("open_api_listen_with_no_api_is_usage timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_bad_window_size_is_usage() {
    timeout(TEST_TIMEOUT, async {
        let env = TestEnv::new().await;
        let mut cmd = env.command();
        cmd.args(["open", "1", "--window", "10x10"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(2));
    })
    .await
    .expect("open_bad_window_size_is_usage timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_bad_remote_is_usage() {
    timeout(TEST_TIMEOUT, async {
        let env = TestEnv::new().await;
        let mut cmd = env.command();
        cmd.args(["open", "1", "--remote", "up"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(2));
    })
    .await
    .expect("open_bad_remote_is_usage timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_bad_script_is_usage() {
    timeout(TEST_TIMEOUT, async {
        let env = TestEnv::new().await;
        let script_path = env.work.join("bad.script");
        fs::write(&script_path, "close\nbogus-step\n").expect("write script");

        let mut cmd = env.command();
        cmd.args([
            "open",
            "1",
            "--script",
            script_path.to_str().expect("script path utf-8"),
            "--json",
        ]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("line 2"), "stderr: {stderr}");
        assert!(stderr.contains("bogus-step"), "stderr: {stderr}");
        let body = json(&out);
        assert_eq!(body["error"]["kind"], "usage");
        assert_eq!(body["error"]["exit_code"], 2);
    })
    .await
    .expect("open_bad_script_is_usage timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_with_live_host_is_busy() {
    timeout(TEST_TIMEOUT, async {
        rv_engine::install_crypto_provider();
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(100)));
        let id = env.standin.add_device("box-1", "stb");

        let mut child = env.spawn_serve(&["box-1", "--api-listen", "127.0.0.1:0", "--no-video"]);
        let host_line = child.host_line(WAIT_LIMIT);
        let api_url = host_line["api_url"]
            .as_str()
            .expect("host api_url")
            .to_owned();
        let _ = child.wait_event(WAIT_LIMIT, |v| {
            v["event"] == "state" && v["state"]["state"] == "ready"
        });

        let mut cmd = env.with_token();
        cmd.args(["open", "box-1"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(5));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("box-1"), "stderr: {stderr}");
        assert!(
            stderr.contains(&child.pid().to_string()),
            "stderr: {stderr}"
        );
        assert!(stderr.contains(&api_url), "stderr: {stderr}");
        assert_eq!(
            env.standin
                .request_count("POST", &format!("/api/v1/devices/{id}/start")),
            1
        );

        let dir = InstanceDir::new(&env.state);
        let file = dir
            .read(id)
            .expect("read instance")
            .expect("instance present");
        let client = ApiClient::from_instance(&file).expect("client");
        let _ = client.close(&CloseRequest::default()).await.expect("close");
        let status = child.wait_exit(WAIT_LIMIT);
        assert_eq!(status.code(), Some(0));
    })
    .await
    .expect("open_with_live_host_is_busy timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_with_port_in_use_is_busy() {
    timeout(TEST_TIMEOUT, async {
        let env = TestEnv::new().await;
        let id = env.standin.add_device("box-1", "stb");
        let occupied = TcpListener::bind("127.0.0.1:0").expect("bind port");
        let addr = occupied.local_addr().expect("local addr");

        let mut cmd = env.with_token();
        cmd.args(["open", "box-1", "--api-listen", &addr.to_string()]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(5));
        assert_eq!(
            env.standin
                .request_count("POST", &format!("/api/v1/devices/{id}/start")),
            0
        );
        drop(occupied);
    })
    .await
    .expect("open_with_port_in_use_is_busy timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_unknown_preset_is_usage() {
    timeout(TEST_TIMEOUT, async {
        let env = TestEnv::new().await;
        let id = env.standin.add_device("box-1", "stb");
        fs::write(
            env.work.join(PROJECT_FILE_NAME),
            "[presets.smoke]\ndevice = \"box-1\"\n",
        )
        .expect("write project file");

        let mut cmd = env.with_token();
        cmd.args(["open", "@nothing"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("no preset 'nothing' in the project file"),
            "stderr: {stderr}"
        );
        assert_eq!(
            env.standin
                .request_count("POST", &format!("/api/v1/devices/{id}/start")),
            0
        );
    })
    .await
    .expect("open_unknown_preset_is_usage timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn version_shows_window_on() {
    timeout(TEST_TIMEOUT, async {
        let env = TestEnv::new().await;
        let mut cmd = env.command();
        cmd.args(["version"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(0));
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("window feature: on"), "stdout: {stdout}");
    })
    .await
    .expect("version_shows_window_on timed out");
}
