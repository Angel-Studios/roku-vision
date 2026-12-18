//! Shared test harness for `roku-vision` shell integration tests.
#![allow(dead_code)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command as StdCommand, ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use assert_cmd::Command;
use rv_testkit::rce::RceStandIn;
use serde_json::Value;
use tempfile::TempDir;

/// Return the path of the `roku-vision` binary for the current test run.
pub(crate) fn roku_vision_bin() -> PathBuf {
    rv_testkit::bin_path("roku-vision", env!("CARGO_BIN_EXE_roku-vision"))
}

/// Isolated temporary folders and an in-process [`RceStandIn`].
pub(crate) struct TestEnv {
    pub(crate) standin: RceStandIn,
    _root: TempDir,
    pub(crate) config: PathBuf,
    pub(crate) state: PathBuf,
    pub(crate) data: PathBuf,
    pub(crate) home: PathBuf,
    pub(crate) work: PathBuf,
}

impl TestEnv {
    /// Start a stand-in and create isolated folders with `config/config.toml`.
    pub(crate) async fn new() -> Self {
        let standin = RceStandIn::start().await;
        let root = TempDir::new().expect("temp root");
        let config = root.path().join("config");
        let state = root.path().join("state");
        let data = root.path().join("data");
        let home = root.path().join("home");
        let work = root.path().join("work");
        for dir in [&config, &state, &data, &home, &work] {
            fs::create_dir_all(dir).expect("create test dir");
        }
        let body = format!(
            "[developer]\nserver_url = \"{}\"\nkey_store = \"file\"\n",
            standin.base_url()
        );
        fs::write(config.join("config.toml"), body).expect("write config");
        Self {
            standin,
            _root: root,
            config,
            state,
            data,
            home,
            work,
        }
    }

    /// Build a `roku-vision` command with isolated folders and clean environment variables.
    pub(crate) fn command(&self) -> Command {
        let mut cmd = Command::new(roku_vision_bin());
        cmd.current_dir(&self.work)
            .env("ROKU_VISION_CONFIG_DIR", &self.config)
            .env("ROKU_VISION_STATE_DIR", &self.state)
            .env("ROKU_VISION_DATA_DIR", &self.data)
            .env("HOME", &self.home)
            .env_remove("RCE_TOKEN")
            .env_remove("ROKU_VISION_PROFILE")
            .env_remove("ROKU_VISION_MAX_RUNTIME")
            .env_remove("ROKU_VISION_DEVICE")
            .env_remove("RCE_DEV_PASSWORD");
        cmd
    }

    /// Build a `roku-vision` command with `RCE_TOKEN` set to the stand-in token.
    pub(crate) fn with_token(&self) -> Command {
        let mut cmd = self.command();
        cmd.env("RCE_TOKEN", self.standin.token());
        cmd
    }

    /// Build a `std::process::Command` with isolated folders and piped output.
    pub(crate) fn std_command(&self) -> StdCommand {
        let mut cmd = StdCommand::new(roku_vision_bin());
        cmd.current_dir(&self.work)
            .env("ROKU_VISION_CONFIG_DIR", &self.config)
            .env("ROKU_VISION_STATE_DIR", &self.state)
            .env("ROKU_VISION_DATA_DIR", &self.data)
            .env("HOME", &self.home)
            .env_remove("RCE_TOKEN")
            .env_remove("ROKU_VISION_PROFILE")
            .env_remove("ROKU_VISION_MAX_RUNTIME")
            .env_remove("ROKU_VISION_DEVICE")
            .env_remove("RCE_DEV_PASSWORD")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    /// Build a `std::process::Command` with `RCE_TOKEN` set to the stand-in token.
    pub(crate) fn std_with_token(&self) -> StdCommand {
        let mut cmd = self.std_command();
        cmd.env("RCE_TOKEN", self.standin.token());
        cmd
    }

    /// Spawn `roku-vision --json serve ...` with `RCE_TOKEN` and background pipe readers.
    pub(crate) fn spawn_serve(&self, args: &[&str]) -> ServeChild {
        let mut cmd = self.std_with_token();
        cmd.arg("--json").arg("serve").args(args);
        let mut child = cmd.spawn().expect("spawn roku-vision serve");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");

        let (tx, rx) = mpsc::channel();
        let all_stdout = Arc::new(Mutex::new(String::new()));
        let stdout_buf = Arc::clone(&all_stdout);
        let stdout_thread = thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                {
                    let mut buf = stdout_buf.lock().expect("stdout lock");
                    buf.push_str(&line);
                    buf.push('\n');
                }
                let _ = tx.send(line);
            }
        });

        let all_stderr = Arc::new(Mutex::new(String::new()));
        let stderr_buf = Arc::clone(&all_stderr);
        let stderr_thread = thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                let mut buf = stderr_buf.lock().expect("stderr lock");
                buf.push_str(&line);
                buf.push('\n');
            }
        });

        ServeChild {
            child: Some(child),
            lines: rx,
            all_stdout,
            all_stderr,
            stdout_thread: Some(stdout_thread),
            stderr_thread: Some(stderr_thread),
        }
    }

    /// Wait until the stand-in records more than `before` WebSocket connects for `device_id`.
    pub(crate) async fn wait_for_ws(&self, device_id: i64, before: usize) {
        let path = format!("/api/v1/devices/{device_id}/ws");
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.standin.request_count("GET", &path) <= before {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for WebSocket request {path}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// Wait for a spawned child process on a blocking thread.
pub(crate) async fn wait_child(child: Child) -> Output {
    tokio::task::spawn_blocking(move || child.wait_with_output().expect("wait child"))
        .await
        .expect("join child")
}

/// Run `cmd` on a blocking thread so the stand-in task stays active.
pub(crate) async fn run(mut cmd: Command) -> Output {
    tokio::task::spawn_blocking(move || cmd.output().expect("run roku-vision"))
        .await
        .expect("join command")
}

/// Parse stdout of `output` as JSON.
pub(crate) fn json(output: &Output) -> Value {
    let text = String::from_utf8(output.stdout.clone()).expect("stdout UTF-8");
    serde_json::from_str(&text).unwrap_or_else(|err| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!("invalid JSON on stdout: {err}\nstdout: {text}\nstderr: {stderr}");
    })
}

/// A live `roku-vision --json serve` child process with background stdout/stderr readers.
pub(crate) struct ServeChild {
    child: Option<Child>,
    lines: mpsc::Receiver<String>,
    all_stdout: Arc<Mutex<String>>,
    all_stderr: Arc<Mutex<String>>,
    stdout_thread: Option<thread::JoinHandle<()>>,
    stderr_thread: Option<thread::JoinHandle<()>>,
}

impl ServeChild {
    /// Return the OS process ID of the child.
    pub(crate) fn pid(&self) -> u32 {
        self.child.as_ref().expect("child present").id()
    }

    /// Read the first JSON line (the `host` event) within `limit`.
    pub(crate) fn host_line(&self, limit: Duration) -> Value {
        let line = self.lines.recv_timeout(limit).unwrap_or_else(|err| {
            panic!(
                "timed out waiting for host line: {err}\nstdout:\n{}\nstderr:\n{}",
                self.stdout_text(),
                self.stderr_text()
            )
        });
        serde_json::from_str(&line).unwrap_or_else(|err| {
            panic!("invalid host JSON line: {err}\nline: {line}");
        })
    }

    /// Read JSON lines until `predicate` returns `true` or `limit` expires.
    pub(crate) fn wait_event(
        &self,
        limit: Duration,
        mut predicate: impl FnMut(&Value) -> bool,
    ) -> Value {
        let deadline = Instant::now() + limit;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for event\nstdout:\n{}\nstderr:\n{}",
                self.stdout_text(),
                self.stderr_text()
            );
            let line = self.lines.recv_timeout(remaining).unwrap_or_else(|err| {
                panic!(
                    "event stream ended before match: {err}\nstdout:\n{}\nstderr:\n{}",
                    self.stdout_text(),
                    self.stderr_text()
                )
            });
            let value: Value = serde_json::from_str(&line).unwrap_or_else(|err| {
                panic!("invalid event JSON line: {err}\nline: {line}");
            });
            if predicate(&value) {
                return value;
            }
        }
    }

    /// Wait for the child to exit within `limit`.
    pub(crate) fn wait_exit(&mut self, limit: Duration) -> ExitStatus {
        let deadline = Instant::now() + limit;
        let child = self.child.as_mut().expect("child present");
        let status = loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for serve exit\nstdout:\n{}\nstderr:\n{}",
                self.all_stdout.lock().expect("stdout lock"),
                self.all_stderr.lock().expect("stderr lock")
            );
            thread::sleep(Duration::from_millis(20));
        };
        if let Some(handle) = self.stdout_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
        status
    }

    /// Return all captured stdout text so far.
    pub(crate) fn stdout_text(&self) -> String {
        self.all_stdout.lock().expect("stdout lock").clone()
    }

    /// Return all captured stderr text so far.
    pub(crate) fn stderr_text(&self) -> String {
        self.all_stderr.lock().expect("stderr lock").clone()
    }

    /// Wait until captured stderr contains `needle` or `limit` expires.
    pub(crate) fn wait_stderr_contains(&self, limit: Duration, needle: &str) {
        let deadline = Instant::now() + limit;
        loop {
            if self.stderr_text().contains(needle) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for stderr to contain '{needle}'\nstderr:\n{}",
                self.stderr_text()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for ServeChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take()
            && matches!(child.try_wait(), Ok(None))
        {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(handle) = self.stdout_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
    }
}
