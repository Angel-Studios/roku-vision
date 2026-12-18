//! Process integration tests for `roku-vision mcp` over stdio.
#![forbid(unsafe_code)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{TestEnv, json as parse_json, run};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, Implementation,
};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use rmcp::{ClientHandler, ServiceExt};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::Command as TokioCommand;
use tokio::task::JoinHandle;
use tokio::time::timeout;

const TEST_LIMIT: Duration = Duration::from_secs(120);

#[derive(Clone, Default)]
struct TestClient;

impl ClientHandler for TestClient {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("roku-vision-cli-mcp-test", "0.0.0"),
        )
    }
}

struct McpProc {
    client: Option<RunningService<RoleClient, TestClient>>,
    mcp_pid: u32,
    host_pids: Vec<u32>,
    token: String,
    stderr: Arc<Mutex<String>>,
    stderr_task: Option<JoinHandle<()>>,
}

impl McpProc {
    async fn spawn(env: &TestEnv, with_token: bool) -> Self {
        let mut cmd = TokioCommand::new(assert_cmd::cargo::cargo_bin!("roku-vision"));
        cmd.current_dir(&env.work)
            .env("ROKU_VISION_CONFIG_DIR", &env.config)
            .env("ROKU_VISION_STATE_DIR", &env.state)
            .env("ROKU_VISION_DATA_DIR", &env.data)
            .env("HOME", &env.home)
            .env_remove("RCE_TOKEN")
            .env_remove("ROKU_VISION_PROFILE")
            .env_remove("ROKU_VISION_MAX_RUNTIME")
            .env_remove("ROKU_VISION_DEVICE")
            .env_remove("RCE_DEV_PASSWORD")
            .arg("mcp");
        if with_token {
            cmd.env("RCE_TOKEN", env.standin.token());
        }
        let (transport, stderr_pipe) = TokioChildProcess::builder(cmd)
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn roku-vision mcp");
        let mcp_pid = transport.id().expect("mcp child pid");
        let stderr = Arc::new(Mutex::new(String::new()));
        let stderr_buf = Arc::clone(&stderr);
        let stderr_task = stderr_pipe.map(|mut pipe| {
            tokio::spawn(async move {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes).await;
                let text = String::from_utf8_lossy(&bytes);
                stderr_buf.lock().expect("stderr lock").push_str(&text);
            })
        });
        let client = TestClient
            .serve(transport)
            .await
            .expect("initialize mcp client");
        Self {
            client: Some(client),
            mcp_pid,
            host_pids: Vec::new(),
            token: env.standin.token().to_owned(),
            stderr,
            stderr_task,
        }
    }

    fn client(&self) -> &RunningService<RoleClient, TestClient> {
        self.client.as_ref().expect("client active")
    }

    async fn call(&self, name: &str, args: Value) -> CallToolResult {
        let params = match args {
            Value::Object(map) => CallToolRequestParams::new(name.to_owned()).with_arguments(map),
            Value::Null => CallToolRequestParams::new(name.to_owned()),
            other => panic!("tool arguments must be an object or null, got {other}"),
        };
        let result = self.client().call_tool(params).await.unwrap_or_else(|err| {
            panic!(
                "protocol error for {name}: {err}\nstderr:\n{}",
                self.stderr_text()
            )
        });
        self.assert_no_token_in_result(&result);
        result
    }

    fn stderr_text(&self) -> String {
        self.stderr.lock().expect("stderr lock").clone()
    }

    fn assert_no_token_in_result(&self, result: &CallToolResult) {
        let text = serde_json::to_string(result).expect("serialize result");
        assert!(!text.contains(&self.token), "token leaked in tool result");
    }

    fn assert_no_token_in_stderr(&self) {
        let text = self.stderr_text();
        assert!(!text.contains(&self.token), "token leaked in stderr");
    }

    fn track_host_pid(&mut self, pid: u32) {
        self.host_pids.push(pid);
    }

    async fn cancel(&mut self) {
        if let Some(client) = self.client.take() {
            let _ = client.cancel().await;
        }
        if let Some(task) = self.stderr_task.take() {
            let _ = timeout(Duration::from_secs(10), task).await;
        }
        self.assert_no_token_in_stderr();
    }
}

impl Drop for McpProc {
    fn drop(&mut self) {
        for pid in &self.host_pids {
            stop_pid(*pid);
        }
    }
}

#[cfg(unix)]
fn stop_pid(pid: u32) {
    let _ = StdCommand::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(unix))]
fn stop_pid(pid: u32) {
    let _ = StdCommand::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn structured(result: &CallToolResult) -> Value {
    result
        .structured_content
        .clone()
        .expect("result has structured_content")
}

fn error_kind(result: &CallToolResult) -> String {
    assert_eq!(result.is_error, Some(true), "expected error tool result");
    structured(result)["error"]["kind"]
        .as_str()
        .expect("error.kind")
        .to_owned()
}

fn instance_files(state: &Path) -> Vec<PathBuf> {
    let dir = state.join("instances");
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect()
}

async fn poll_until(limit: Duration, mut cond: impl FnMut() -> bool, label: &str) {
    let deadline = Instant::now() + limit;
    while !cond() {
        assert!(Instant::now() < deadline, "timed out: {label}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_lists_tools() {
    timeout(TEST_LIMIT, async {
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(10)));
        let mut proc = McpProc::spawn(&env, true).await;
        let tools = proc.client().list_all_tools().await.expect("list tools");
        assert_eq!(tools.len(), 25);
        proc.cancel().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_account_info_in_process() {
    timeout(TEST_LIMIT, async {
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(10)));
        let mut proc = McpProc::spawn(&env, true).await;
        let res = proc.call("account_info", json!({})).await;
        assert_eq!(res.is_error, Some(false));
        let body = structured(&res);
        assert_eq!(body["me"]["user"]["username"], "test-user");
        assert!(instance_files(&env.state).is_empty());
        proc.cancel().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_session_flow_with_real_host() {
    timeout(TEST_LIMIT, async {
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(10)));
        let device_id = env.standin.add_device("box-1", "stb");
        let mut proc = McpProc::spawn(&env, true).await;

        let opened = proc
            .call(
                "session_open",
                json!({ "device": "box-1", "no_video": true }),
            )
            .await;
        assert_eq!(
            opened.is_error,
            Some(false),
            "session_open failed: {opened:?}\nstderr:\n{}",
            proc.stderr_text()
        );
        let body = structured(&opened);
        let host_pid = body["host"]["pid"].as_u64().expect("host pid") as u32;
        proc.track_host_pid(host_pid);
        assert_eq!(body["reused"], false);
        assert_eq!(body["host"]["started_by_mcp"], true);
        assert_ne!(host_pid, proc.mcp_pid);
        assert_eq!(body["host"]["state"], "ready");
        assert_eq!(body["session"]["idle_stop_secs"], 900);

        let mut inst_cmd = env.with_token();
        inst_cmd.args(["--json", "instances"]);
        let inst_out = run(inst_cmd).await;
        assert!(inst_out.status.success(), "instances command failed");
        let inst_json = parse_json(&inst_out);
        let inst_text = serde_json::to_string(&inst_json).expect("serialize instances");
        assert!(!inst_text.contains(&proc.token), "token in instances");
        assert!(inst_text.contains("box-1"), "instances: {inst_text}");
        assert!(
            inst_text.contains(&device_id.to_string()),
            "instances: {inst_text}"
        );

        let pressed = proc.call("press", json!({ "keys": ["Home"] })).await;
        assert_eq!(pressed.is_error, Some(false));
        let keys = env.standin.keys(device_id);
        assert!(
            keys.contains(&(String::from("keypress"), String::from("Home"))),
            "keys: {keys:?}"
        );

        let status = proc.call("session_status", json!({})).await;
        assert_eq!(status.is_error, Some(false));
        assert_eq!(structured(&status)["host"]["started_by_mcp"], true);

        let closed = proc.call("session_close", json!({ "stop": "stop" })).await;
        assert_eq!(closed.is_error, Some(false));
        let close_body = structured(&closed);
        assert_eq!(close_body["outcome"]["reason"], "explicit_stop");
        assert_eq!(close_body["host_ended"], true);
        proc.host_pids.clear();

        poll_until(
            Duration::from_secs(10),
            || instance_files(&env.state).is_empty(),
            "instance file removal after close",
        )
        .await;
        proc.cancel().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_end_closes_started_host() {
    timeout(TEST_LIMIT, async {
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(10)));
        let device_id = env.standin.add_device("box-1", "stb");
        let mut proc = McpProc::spawn(&env, true).await;

        let opened = proc
            .call(
                "session_open",
                json!({ "device": "box-1", "no_video": true }),
            )
            .await;
        assert_eq!(opened.is_error, Some(false));
        let host_pid = structured(&opened)["host"]["pid"].as_u64().expect("pid") as u32;
        proc.track_host_pid(host_pid);

        proc.cancel().await;

        let stop_path = format!("/api/v1/devices/{device_id}/stop");
        poll_until(
            Duration::from_secs(30),
            || {
                env.standin.request_count("POST", &stop_path) >= 1
                    && instance_files(&env.state).is_empty()
            },
            "stop request and instance file cleanup after MCP end",
        )
        .await;
        proc.host_pids.clear();
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_session_open_unknown_device() {
    timeout(TEST_LIMIT, async {
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(10)));
        let mut proc = McpProc::spawn(&env, true).await;
        let res = proc
            .call("session_open", json!({ "device": "no-such-device" }))
            .await;
        assert_eq!(error_kind(&res), "not_found");
        assert!(instance_files(&env.state).is_empty());
        proc.cancel().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_session_open_foreign_run() {
    timeout(TEST_LIMIT, async {
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(10)));
        let device_id = env.standin.add_device("box-1", "stb");
        env.standin
            .start_foreign_run(device_id, "user-other", "other");
        env.standin.set_instance_ready(device_id, true);
        let mut proc = McpProc::spawn(&env, true).await;

        let refused = proc
            .call(
                "session_open",
                json!({ "device": "box-1", "no_video": true }),
            )
            .await;
        assert_eq!(error_kind(&refused), "refused");
        assert!(instance_files(&env.state).is_empty());

        let allowed = proc
            .call(
                "session_open",
                json!({ "device": "box-1", "allow_foreign": true, "no_video": true }),
            )
            .await;
        assert_eq!(allowed.is_error, Some(false));
        let body = structured(&allowed);
        let host_pid = body["host"]["pid"].as_u64().expect("pid") as u32;
        proc.track_host_pid(host_pid);
        assert_eq!(body["reused"], false);
        assert_eq!(body["session"]["class"], "foreign");

        let closed = proc.call("session_close", json!({ "stop": "keep" })).await;
        assert_eq!(closed.is_error, Some(false));
        assert_eq!(structured(&closed)["host_ended"], true);
        proc.host_pids.clear();

        poll_until(
            Duration::from_secs(10),
            || instance_files(&env.state).is_empty(),
            "instance file removal after keep close",
        )
        .await;
        proc.cancel().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_no_token() {
    timeout(TEST_LIMIT, async {
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(10)));
        let mut proc = McpProc::spawn(&env, false).await;
        let res = proc.call("account_info", json!({})).await;
        assert_eq!(error_kind(&res), "auth");
        let msg = structured(&res)["error"]["message"]
            .as_str()
            .expect("message")
            .to_owned();
        assert!(msg.contains("auth login"), "message: {msg}");
        proc.cancel().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_help() {
    timeout(TEST_LIMIT, async {
        let env = TestEnv::new().await;
        let mut cmd = env.command();
        cmd.args(["mcp", "--help"]);
        let out = run(cmd).await;
        assert!(out.status.success(), "mcp --help failed");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("--idle-stop"), "help: {stdout}");
        assert!(stdout.contains("--dev-password-file"), "help: {stdout}");
    })
    .await
    .expect("test time limit");
}
