//! Child session host launch settings, argument assembly, and supervision.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rv_api::ErrorEnvelope;
use rv_engine::{Error, ErrorKind, Result};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

const MAX_OUTPUT_LINES: usize = 50;
const PIPE_DRAIN_LIMIT: Duration = Duration::from_secs(2);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Settings to start a `roku-vision` session host as a child process.
#[derive(Debug, Clone)]
pub struct HostLauncher {
    /// The `roku-vision` binary path.
    pub program: PathBuf,
    /// Global options for each child, such as `--profile` and `--token-file`.
    pub global_args: Vec<OsString>,
    /// The `--dev-password-file` option of the `mcp` command, given to each child.
    pub dev_password_file: Option<PathBuf>,
    /// The idle stop duration of each child host.
    pub idle_stop: Duration,
    /// True when the binary includes the `gui` feature and the `open` command.
    pub window_available: bool,
}

/// Start options for one child session host.
#[derive(Debug, Clone, Default)]
pub(crate) struct LaunchSpec {
    pub(crate) device: String,
    pub(crate) snapshot: Option<String>,
    pub(crate) firmware: Option<String>,
    pub(crate) max_runtime_minutes: Option<u32>,
    pub(crate) allow_base: bool,
    pub(crate) allow_foreign: bool,
    pub(crate) allow_protected: bool,
    pub(crate) attach_only: bool,
    pub(crate) keep_running: bool,
    pub(crate) show_window: bool,
    pub(crate) no_video: bool,
}

/// Build the command-line arguments for a child session host.
pub(crate) fn launch_args(spec: &LaunchSpec, launcher: &HostLauncher) -> Vec<OsString> {
    let mut args = launcher.global_args.clone();
    args.push(OsString::from("--json"));
    args.push(OsString::from(if spec.show_window {
        "open"
    } else {
        "serve"
    }));
    args.push(OsString::from(&spec.device));
    args.push(OsString::from("--idle-stop"));
    args.push(OsString::from(format!("{}s", launcher.idle_stop.as_secs())));
    if let Some(snapshot) = &spec.snapshot {
        args.push(OsString::from("--snapshot"));
        args.push(OsString::from(snapshot));
    }
    if let Some(firmware) = &spec.firmware {
        args.push(OsString::from("--firmware"));
        args.push(OsString::from(firmware));
    }
    if let Some(minutes) = spec.max_runtime_minutes {
        args.push(OsString::from("--max-runtime"));
        args.push(OsString::from(format!("{minutes}m")));
    }
    if spec.allow_base {
        args.push(OsString::from("--allow-base"));
    }
    if spec.allow_foreign {
        args.push(OsString::from("--allow-foreign"));
    }
    if spec.allow_protected {
        args.push(OsString::from("--allow-protected"));
    }
    if spec.attach_only {
        args.push(OsString::from("--attach"));
    }
    if spec.keep_running {
        args.push(OsString::from("--keep-running"));
    }
    if spec.no_video {
        args.push(OsString::from("--no-video"));
    }
    if let Some(path) = &launcher.dev_password_file {
        args.push(OsString::from("--dev-password-file"));
        args.push(path.as_os_str().to_os_string());
    }
    args
}

/// Map a child exit code to an engine [`ErrorKind`].
pub(crate) fn exit_kind(code: Option<i32>) -> ErrorKind {
    match code {
        Some(2) => ErrorKind::Usage,
        Some(3) => ErrorKind::Auth,
        Some(4) => ErrorKind::NotFound,
        Some(5) => ErrorKind::Busy,
        Some(6) => ErrorKind::AccountLimit,
        Some(7) => ErrorKind::TimeLimit,
        Some(8) => ErrorKind::Unavailable,
        Some(9) => ErrorKind::DeviceRefused,
        _ => ErrorKind::Failed,
    }
}

/// Parse a stdout line as `rv_api::ErrorEnvelope` and convert it to an engine [`Error`].
pub(crate) fn parse_error_line(line: &str) -> Option<Error> {
    let envelope: ErrorEnvelope = serde_json::from_str(line).ok()?;
    let kind = ErrorKind::from_name(&envelope.error.kind).unwrap_or(ErrorKind::Failed);
    let mut err = Error::new(kind, envelope.error.message);
    if let Some(code) = envelope.error.api_code {
        err = err.with_api_code(code);
    }
    Some(err)
}

#[derive(Default)]
struct OutputBuffer {
    stdout: VecDeque<String>,
    stderr: VecDeque<String>,
    error: Option<Error>,
}

fn push_line(buf: &mut VecDeque<String>, line: String) {
    if buf.len() == MAX_OUTPUT_LINES {
        buf.pop_front();
    }
    buf.push_back(line);
}

fn spawn_reader<R: AsyncRead + Unpin + Send + 'static>(
    reader: R,
    buffer: Arc<Mutex<OutputBuffer>>,
    is_stdout: bool,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut reader = BufReader::new(reader);
        let mut raw = Vec::new();
        loop {
            raw.clear();
            match reader.read_until(b'\n', &mut raw).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&raw);
                    let line = text.trim_end_matches(['\r', '\n']).to_owned();
                    let mut guard = buffer.lock().unwrap_or_else(|poison| poison.into_inner());
                    if is_stdout {
                        if guard.error.is_none()
                            && let Some(err) = parse_error_line(&line)
                        {
                            guard.error = Some(err);
                        }
                        push_line(&mut guard.stdout, line);
                    } else {
                        push_line(&mut guard.stderr, line);
                    }
                }
            }
        }
    })
}

/// A spawned child session host with buffered stdout and stderr readers.
pub(crate) struct ChildHost {
    pid: u32,
    child: Child,
    output: Arc<Mutex<OutputBuffer>>,
    stdout_task: Option<JoinHandle<()>>,
    stderr_task: Option<JoinHandle<()>>,
}

impl fmt::Debug for ChildHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChildHost")
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

impl ChildHost {
    /// Return the process ID recorded when the child started.
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// Return the exit status if the child already ended.
    pub(crate) fn try_exit(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    /// Wait up to `limit` for the child to exit. Return `true` when it ended.
    pub(crate) async fn wait(&mut self, limit: Duration) -> bool {
        tokio::time::timeout(limit, self.child.wait())
            .await
            .is_ok_and(|res| res.is_ok())
    }

    /// Drain output readers briefly and build the error for a child that ended early.
    pub(crate) async fn failure(&mut self, status: ExitStatus) -> Error {
        if let Some(task) = self.stdout_task.take() {
            let _ = tokio::time::timeout(PIPE_DRAIN_LIMIT, task).await;
        }
        if let Some(task) = self.stderr_task.take() {
            let _ = tokio::time::timeout(PIPE_DRAIN_LIMIT, task).await;
        }
        let mut guard = self
            .output
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(err) = guard.error.take() {
            return err;
        }
        let code = status
            .code()
            .map_or_else(|| String::from("none"), |c| c.to_string());
        let last_stderr = guard.stderr.back().map(String::as_str).unwrap_or("");
        let message = if last_stderr.is_empty() {
            format!("the session host ended with exit code {code}")
        } else {
            format!("the session host ended with exit code {code}: {last_stderr}")
        };
        Error::new(exit_kind(status.code()), message)
    }
}

/// Spawn a child session host with piped stdout and stderr and `kill_on_drop(false)`.
pub(crate) async fn spawn_host(launcher: &HostLauncher, spec: &LaunchSpec) -> Result<ChildHost> {
    let args = launch_args(spec, launcher);
    let mut cmd = Command::new(&launcher.program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|err| {
        Error::new(
            ErrorKind::Failed,
            format!(
                "cannot start the session host {}: {err}",
                launcher.program.display()
            ),
        )
    })?;
    let pid = child.id().ok_or_else(|| {
        Error::new(
            ErrorKind::Failed,
            format!(
                "cannot start the session host {}: no process ID",
                launcher.program.display()
            ),
        )
    })?;
    let output = Arc::new(Mutex::new(OutputBuffer::default()));
    let stdout_task = child
        .stdout
        .take()
        .map(|stdout| spawn_reader(stdout, Arc::clone(&output), true));
    let stderr_task = child
        .stderr
        .take()
        .map(|stderr| spawn_reader(stderr, Arc::clone(&output), false));
    Ok(ChildHost {
        pid,
        child,
        output,
        stdout_task,
        stderr_task,
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use rv_engine::ErrorKind;

    use super::{
        HostLauncher, LaunchSpec, OutputBuffer, exit_kind, launch_args, parse_error_line,
        spawn_reader,
    };

    fn base_launcher() -> HostLauncher {
        HostLauncher {
            program: PathBuf::from("/usr/bin/roku-vision"),
            global_args: vec![OsString::from("--profile"), OsString::from("dev")],
            dev_password_file: None,
            idle_stop: Duration::from_secs(900),
            window_available: true,
        }
    }

    fn as_strings(args: Vec<OsString>) -> Vec<String> {
        args.into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn launch_args_minimal_serve() {
        let spec = LaunchSpec {
            device: String::from("box-1"),
            ..LaunchSpec::default()
        };
        let args = as_strings(launch_args(&spec, &base_launcher()));
        assert_eq!(
            args,
            vec![
                "--profile",
                "dev",
                "--json",
                "serve",
                "box-1",
                "--idle-stop",
                "900s"
            ]
        );
    }

    #[test]
    fn launch_args_all_options_and_open() {
        let mut launcher = base_launcher();
        launcher.global_args.push(OsString::from("--token-file"));
        launcher.global_args.push(OsString::from("/tmp/tok"));
        launcher.dev_password_file = Some(PathBuf::from("/tmp/pw"));
        let spec = LaunchSpec {
            device: String::from("42"),
            snapshot: Some(String::from("dev-snap")),
            firmware: Some(String::from("16.1")),
            max_runtime_minutes: Some(10),
            allow_base: true,
            allow_foreign: true,
            allow_protected: true,
            attach_only: true,
            keep_running: true,
            show_window: true,
            no_video: true,
        };
        let args = as_strings(launch_args(&spec, &launcher));
        assert_eq!(
            args,
            vec![
                "--profile",
                "dev",
                "--token-file",
                "/tmp/tok",
                "--json",
                "open",
                "42",
                "--idle-stop",
                "900s",
                "--snapshot",
                "dev-snap",
                "--firmware",
                "16.1",
                "--max-runtime",
                "10m",
                "--allow-base",
                "--allow-foreign",
                "--allow-protected",
                "--attach",
                "--keep-running",
                "--no-video",
                "--dev-password-file",
                "/tmp/pw",
            ]
        );
    }

    #[test]
    fn exit_kind_maps_known_and_unknown_codes() {
        assert_eq!(exit_kind(Some(2)), ErrorKind::Usage);
        assert_eq!(exit_kind(Some(3)), ErrorKind::Auth);
        assert_eq!(exit_kind(Some(4)), ErrorKind::NotFound);
        assert_eq!(exit_kind(Some(5)), ErrorKind::Busy);
        assert_eq!(exit_kind(Some(6)), ErrorKind::AccountLimit);
        assert_eq!(exit_kind(Some(7)), ErrorKind::TimeLimit);
        assert_eq!(exit_kind(Some(8)), ErrorKind::Unavailable);
        assert_eq!(exit_kind(Some(9)), ErrorKind::DeviceRefused);
        assert_eq!(exit_kind(Some(1)), ErrorKind::Failed);
        assert_eq!(exit_kind(Some(99)), ErrorKind::Failed);
        assert_eq!(exit_kind(None), ErrorKind::Failed);
    }

    #[test]
    fn parse_error_line_handles_envelope_event_and_text() {
        let line = r#"{"error":{"kind":"not_found","exit_code":4,"message":"missing","api_code":"no_dev"}}"#;
        let err = parse_error_line(line).expect("envelope error");
        assert_eq!(err.kind(), ErrorKind::NotFound);
        assert_eq!(err.message(), "missing");
        assert_eq!(err.api_code(), Some("no_dev"));

        let unknown_kind =
            r#"{"error":{"kind":"mystery","exit_code":1,"message":"oops","api_code":null}}"#;
        let err = parse_error_line(unknown_kind).expect("unknown kind envelope");
        assert_eq!(err.kind(), ErrorKind::Failed);
        assert_eq!(err.message(), "oops");
        assert_eq!(err.api_code(), None);

        let event = r#"{"event":"ready","device_id":1}"#;
        assert!(parse_error_line(event).is_none());

        assert!(parse_error_line("plain text line").is_none());
    }

    #[tokio::test]
    async fn spawn_reader_survives_invalid_utf8_and_keeps_envelope() {
        let input: &[u8] = b"bad \xff\xfe utf8\n{\"error\":{\"kind\":\"not_found\",\"exit_code\":4,\"message\":\"missing\",\"api_code\":null}}\nlast line\r\n";
        let buffer = Arc::new(Mutex::new(OutputBuffer::default()));
        spawn_reader(input, Arc::clone(&buffer), true)
            .await
            .expect("reader task");
        let guard = buffer.lock().expect("buffer lock");
        let err = guard.error.as_ref().expect("kept envelope error");
        assert_eq!(err.kind(), ErrorKind::NotFound);
        assert_eq!(err.message(), "missing");
        assert_eq!(guard.stdout.back().map(String::as_str), Some("last line"));
        assert_eq!(guard.stdout.len(), 3);
    }
}
