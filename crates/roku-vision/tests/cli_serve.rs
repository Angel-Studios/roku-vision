//! Integration tests for `roku-vision serve` and the session host.
#![forbid(unsafe_code)]

mod common;

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use common::{TestEnv, run};
use rv_api::{
    ApiClient, ApiToken, CloseRequest, INSTANCE_FILE_VERSION, InstanceDir, InstanceFile, StopField,
};
use rv_engine::Secret;
use tokio::net::TcpListener;
use tokio::time::timeout;

const TEST_LIMIT: Duration = Duration::from_secs(60);
const WAIT_LIMIT: Duration = Duration::from_secs(15);

fn assert_no_secrets(stdout: &str, stderr: &str, secrets: &[&str]) {
    for secret in secrets {
        if secret.is_empty() {
            continue;
        }
        assert!(!stdout.contains(secret), "stdout leaked secret");
        assert!(!stderr.contains(secret), "stderr leaked secret");
    }
}

#[cfg(unix)]
fn send_sigterm(pid: u32) {
    let status = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .expect("run kill -TERM");
    assert!(status.success(), "kill -TERM failed with {status}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_starts_writes_instance_and_closes_via_api() {
    timeout(TEST_LIMIT, async {
        rv_engine::install_crypto_provider();
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(100)));
        let id = env.standin.add_device("box-1", "stb");
        let rce_token = env.standin.token().to_owned();

        let mut child = env.spawn_serve(&["box-1", "--api-listen", "127.0.0.1:0", "--no-video"]);
        let host_line = child.host_line(WAIT_LIMIT);
        assert_eq!(host_line["event"], "host");
        assert_eq!(host_line["device_id"], id);
        assert_eq!(host_line["device_name"], "box-1");
        assert!(
            host_line["api_url"]
                .as_str()
                .unwrap()
                .starts_with("http://127.0.0.1:")
        );

        let ready = child.wait_event(WAIT_LIMIT, |v| {
            v["event"] == "state" && v["state"]["state"] == "ready"
        });
        assert_eq!(ready["state"]["state"], "ready");

        let dir = InstanceDir::new(&env.state);
        let file = dir
            .read(id)
            .expect("read instance")
            .expect("instance present");
        let api_token = file.token.expose().to_owned();
        assert_eq!(file.pid, child.pid());

        #[cfg(unix)]
        {
            let mode = fs::metadata(dir.file_path(id))
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Close through the API client (POST /v1/session/close).
        let client = ApiClient::from_instance(&file).expect("client");
        let outcome = client
            .close(&CloseRequest {
                stop: StopField::Default,
                force: false,
            })
            .await
            .expect("close");
        assert!(outcome.stop_sent);
        assert!(outcome.shutdown);

        let closed = child.wait_event(WAIT_LIMIT, |v| v["event"] == "closed");
        assert_eq!(closed["outcome"]["reason"], "stop_at_exit");

        let status = child.wait_exit(WAIT_LIMIT);
        assert_eq!(status.code(), Some(0));
        assert!(!dir.file_path(id).exists());
        assert_no_secrets(
            &child.stdout_text(),
            &child.stderr_text(),
            &[&rce_token, &api_token],
        );
    })
    .await
    .expect("test finished in time");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_sigterm_stops_at_exit_and_no_api_writes_no_file() {
    timeout(TEST_LIMIT, async {
        rv_engine::install_crypto_provider();
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(100)));
        let id = env.standin.add_device("box-1", "stb");
        let rce_token = env.standin.token().to_owned();

        // With API: SIGTERM closes with stop_at_exit and code 0.
        let mut child = env.spawn_serve(&["box-1", "--no-video"]);
        let _ = child.host_line(WAIT_LIMIT);
        let _ = child.wait_event(WAIT_LIMIT, |v| {
            v["event"] == "state" && v["state"]["state"] == "ready"
        });
        let dir = InstanceDir::new(&env.state);
        let api_token = dir
            .read(id)
            .expect("read")
            .expect("present")
            .token
            .expose()
            .to_owned();

        send_sigterm(child.pid());
        let closed = child.wait_event(WAIT_LIMIT, |v| v["event"] == "closed");
        assert_eq!(closed["outcome"]["reason"], "stop_at_exit");
        let status = child.wait_exit(WAIT_LIMIT);
        assert_eq!(status.code(), Some(0));
        assert!(!dir.file_path(id).exists());
        assert_no_secrets(
            &child.stdout_text(),
            &child.stderr_text(),
            &[&rce_token, &api_token],
        );

        // --no-api writes no instance file and exits cleanly on SIGTERM.
        let mut no_api = env.spawn_serve(&["box-1", "--no-api", "--no-video"]);
        let host_line = no_api.host_line(WAIT_LIMIT);
        assert!(host_line["api_url"].is_null());
        assert!(host_line["instance_file"].is_null());
        assert!(!dir.file_path(id).exists());
        let _ = no_api.wait_event(WAIT_LIMIT, |v| {
            v["event"] == "state" && v["state"]["state"] == "ready"
        });
        send_sigterm(no_api.pid());
        let status = no_api.wait_exit(WAIT_LIMIT);
        assert_eq!(status.code(), Some(0));
        assert_no_secrets(&no_api.stdout_text(), &no_api.stderr_text(), &[&rce_token]);
    })
    .await
    .expect("test finished in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_keep_running_busy_port_and_duplicate_host() {
    timeout(TEST_LIMIT, async {
        rv_engine::install_crypto_provider();
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(100)));
        let id = env.standin.add_device("box-1", "stb");
        let spare_id = env.standin.add_device("box-2", "stb");
        let rce_token = env.standin.token().to_owned();

        let mut child = env.spawn_serve(&["box-1", "--keep-running", "--no-video"]);
        let _ = child.host_line(WAIT_LIMIT);
        let _ = child.wait_event(WAIT_LIMIT, |v| {
            v["event"] == "state" && v["state"]["state"] == "ready"
        });

        let dir = InstanceDir::new(&env.state);
        let file = dir.read(id).expect("read").expect("present");
        let api_token = file.token.expose().to_owned();

        // Second serve for the same device fails with busy (5) and sends no start.
        let starts_before = env
            .standin
            .request_count("POST", &format!("/api/v1/devices/{id}/start"));
        let mut dup = env.with_token();
        dup.args(["--json", "serve", "box-1", "--no-video"]);
        let out = run(dup).await;
        assert_eq!(out.status.code(), Some(5));
        assert_eq!(
            env.standin
                .request_count("POST", &format!("/api/v1/devices/{id}/start")),
            starts_before
        );

        // Port in use fails with busy (5) and sends no start.
        let occupied = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let occupied_addr = occupied.local_addr().expect("addr");
        let spare_starts_before = env
            .standin
            .request_count("POST", &format!("/api/v1/devices/{spare_id}/start"));
        let mut busy_cmd = env.with_token();
        busy_cmd.args([
            "--json",
            "serve",
            "box-2",
            "--api-listen",
            &occupied_addr.to_string(),
            "--no-video",
        ]);
        let out = run(busy_cmd).await;
        assert_eq!(out.status.code(), Some(5));
        assert_eq!(
            env.standin
                .request_count("POST", &format!("/api/v1/devices/{spare_id}/start")),
            spare_starts_before
        );
        drop(occupied);

        // Close with default on --keep-running sends no stop.
        let stops_before = env
            .standin
            .request_count("POST", &format!("/api/v1/devices/{id}/stop"));
        let client = ApiClient::from_instance(&file).expect("client");
        let outcome = client.close(&CloseRequest::default()).await.expect("close");
        assert!(!outcome.stop_sent);

        let closed = child.wait_event(WAIT_LIMIT, |v| v["event"] == "closed");
        assert_eq!(closed["outcome"]["reason"], "keep_running");
        let status = child.wait_exit(WAIT_LIMIT);
        assert_eq!(status.code(), Some(0));
        assert_eq!(
            env.standin
                .request_count("POST", &format!("/api/v1/devices/{id}/stop")),
            stops_before
        );
        assert_no_secrets(
            &child.stdout_text(),
            &child.stderr_text(),
            &[&rce_token, &api_token],
        );
    })
    .await
    .expect("test finished in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_preset_first_actions_and_usage_errors() {
    timeout(TEST_LIMIT, async {
        rv_engine::install_crypto_provider();
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(100)));
        let id = env.standin.add_device("box-1", "stb");
        let rce_token = env.standin.token().to_owned();

        fs::write(
            env.work.join(".roku-vision.toml"),
            "[presets.smoke]\ndevice = \"box-1\"\nmax_runtime = \"10m\"\n",
        )
        .expect("write project file");

        // Preset @smoke with first actions --launch dev --press Home.
        let mut child =
            env.spawn_serve(&["@smoke", "--launch", "dev", "--press", "Home", "--no-video"]);
        let _ = child.host_line(WAIT_LIMIT);
        let _ = child.wait_event(WAIT_LIMIT, |v| {
            v["event"] == "action" && v["action"]["action"] == "launch" && v["action"]["ok"] == true
        });
        let _ = child.wait_event(WAIT_LIMIT, |v| {
            v["event"] == "action" && v["action"]["action"] == "press" && v["action"]["ok"] == true
        });

        let dir = InstanceDir::new(&env.state);
        let file = dir.read(id).expect("read").expect("present");
        let api_token = file.token.expose().to_owned();
        let client = ApiClient::from_instance(&file).expect("client");
        let _ = client.close(&CloseRequest::default()).await.expect("close");
        let status = child.wait_exit(WAIT_LIMIT);
        assert_eq!(status.code(), Some(0));

        assert!(
            env.standin
                .ecp_launches(id)
                .iter()
                .any(|p| p == "launch/dev")
        );
        assert!(
            env.standin
                .keys(id)
                .iter()
                .any(|(k, v)| k == "keypress" && v == "Home")
        );
        assert_no_secrets(
            &child.stdout_text(),
            &child.stderr_text(),
            &[&rce_token, &api_token],
        );

        // --attach on a stopped device -> exit code 4.
        let mut cmd = env.with_token();
        cmd.args(["serve", "box-1", "--attach", "--no-video"]);
        assert_eq!(run(cmd).await.status.code(), Some(4));

        // Unknown preset -> exit code 2.
        let mut cmd = env.with_token();
        cmd.args(["serve", "@missing"]);
        assert_eq!(run(cmd).await.status.code(), Some(2));

        // --sideload with no password -> exit code 2.
        let zip_path = env.work.join("app.zip");
        fs::write(&zip_path, b"PK\x03\x04zip").expect("write zip");
        let mut cmd = env.with_token();
        cmd.args(["serve", "box-1", "--sideload", zip_path.to_str().unwrap()]);
        assert_eq!(run(cmd).await.status.code(), Some(2));

        // --api-listen 0.0.0.0:0 -> exit code 2.
        let mut cmd = env.with_token();
        cmd.args(["serve", "box-1", "--api-listen", "0.0.0.0:0"]);
        assert_eq!(run(cmd).await.status.code(), Some(2));
    })
    .await
    .expect("test finished in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_refuses_second_host_when_first_host_times_out() {
    timeout(TEST_LIMIT, async {
        let env = TestEnv::new().await;
        let id = env.standin.add_device("box-1", "stb");
        let rce_token = env.standin.token().to_owned();
        let slow_token = "slow-host-secret-token";

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let accept_task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });

        let dir = InstanceDir::new(&env.state);
        let slow_file = InstanceFile {
            version: INSTANCE_FILE_VERSION,
            pid: 99_999,
            profile: String::from("default"),
            device_id: id,
            device_name: String::from("box-1"),
            api_url: format!("http://{addr}"),
            token: ApiToken::from_secret(Secret::new(slow_token)),
            started_at: String::from("2026-12-17T20:00:00Z"),
            window: false,
        };
        let _guard = dir.write(&slow_file).expect("write slow file");

        let mut cmd = env.with_token();
        cmd.args(["--json", "serve", "box-1", "--no-video"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(5));
        assert_eq!(
            env.standin
                .request_count("POST", &format!("/api/v1/devices/{id}/start")),
            0
        );
        assert!(dir.file_path(id).exists(), "slow host file must stay");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("box-1"));
        assert!(stderr.contains("99999"));
        assert!(stderr.contains(&dir.file_path(id).display().to_string()));
        assert_no_secrets(&stdout, &stderr, &[&rce_token, slow_token]);

        accept_task.abort();
        let _ = accept_task.await;
    })
    .await
    .expect("test finished in time");
}
