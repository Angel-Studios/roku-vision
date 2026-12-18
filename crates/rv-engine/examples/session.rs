//! Drive one `rv-engine` session for the live check script and emit NDJSON on stdout.
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::auth::read_token_file;
use rv_engine::time::parse_span;
use rv_engine::{
    Account, AccountOptions, CloseOptions, DEFAULT_STABLE_QUIET, DEFAULT_STABLE_THRESHOLD,
    Endpoints, Error, ErrorKind, LogSource, OpenMode, ProtectList, Result, Session, SessionEvent,
    SessionOptions, SessionState, StartOptions, StateName, StillOptions, StopChoice, WaitFor,
    install_crypto_provider, parse_key,
};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use url::Url;

const MAX_ALLOWED_RUNTIME: Duration = Duration::from_secs(10 * 60);
const DEFAULT_SETTLE: Duration = Duration::from_secs(25);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_secs(1);
const RUN_ID_WAIT_LIMIT: Duration = Duration::from_secs(180);
const READY_WAIT_LIMIT: Duration = Duration::from_secs(180);
const VIDEO_WAIT_LIMIT: Duration = Duration::from_secs(60);
const STABLE_WAIT_LIMIT: Duration = Duration::from_secs(10);
const EVENT_DRAIN_LIMIT: Duration = Duration::from_secs(2);
const LOG_PAGE_LIMIT: usize = 1_000;

const LOG_SOURCES: [LogSource; 4] = [
    LogSource::Firmware,
    LogSource::Brightscript,
    LogSource::Scenegraph,
    LogSource::Screensaver,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Start,
    Attach,
}

struct Args {
    token_file: PathBuf,
    state_dir: PathBuf,
    device: String,
    out: PathBuf,
    server_url: Option<Url>,
    mode: Mode,
    snapshot: Option<String>,
    max_runtime: Option<Duration>,
    settle: Duration,
}

enum ParseOutcome {
    Help,
    Parsed(Box<Args>),
}

fn usage() -> &'static str {
    "Usage: session --token-file <path> --state-dir <dir> --device <id|name> --out <dir>\n\
     \x20              [--server-url <url>] [--mode start|attach] [--snapshot <name|id>]\n\
     \x20              [--max-runtime <span>] [--settle <span>]\n\
     \n\
     --max-runtime is required for start mode and must be 10m at most.\n\
     --settle defaults to 25s and accepts 0s."
}

fn next_value(
    iter: &mut impl Iterator<Item = String>,
    flag: &str,
) -> std::result::Result<String, String> {
    iter.next()
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn parse_zero_or_span(raw: &str) -> std::result::Result<Duration, String> {
    if matches!(raw, "0s" | "0m" | "0h") {
        return Ok(Duration::ZERO);
    }
    parse_span(raw).map_err(|err| err.to_string())
}

fn parse_args<I>(iter: I) -> std::result::Result<ParseOutcome, String>
where
    I: IntoIterator<Item = String>,
{
    let mut token_file = None;
    let mut state_dir = None;
    let mut device = None;
    let mut out = None;
    let mut server_url = None;
    let mut mode = Mode::Start;
    let mut snapshot = None;
    let mut max_runtime = None;
    let mut settle = DEFAULT_SETTLE;

    let mut it = iter.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(ParseOutcome::Help),
            "--token-file" => {
                token_file = Some(PathBuf::from(next_value(&mut it, "--token-file")?))
            }
            "--state-dir" => state_dir = Some(PathBuf::from(next_value(&mut it, "--state-dir")?)),
            "--device" => device = Some(next_value(&mut it, "--device")?),
            "--out" => out = Some(PathBuf::from(next_value(&mut it, "--out")?)),
            "--server-url" => {
                let raw = next_value(&mut it, "--server-url")?;
                let parsed =
                    Url::parse(&raw).map_err(|err| format!("--server-url is not valid: {err}"))?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err(String::from("--server-url must use http or https"));
                }
                server_url = Some(parsed);
            }
            "--mode" => {
                let raw = next_value(&mut it, "--mode")?;
                mode = match raw.as_str() {
                    "start" => Mode::Start,
                    "attach" => Mode::Attach,
                    _ => return Err(format!("--mode must be start or attach, got '{raw}'")),
                };
            }
            "--snapshot" => snapshot = Some(next_value(&mut it, "--snapshot")?),
            "--max-runtime" => {
                let raw = next_value(&mut it, "--max-runtime")?;
                let span = parse_span(&raw).map_err(|err| format!("--max-runtime: {err}"))?;
                if span > MAX_ALLOWED_RUNTIME {
                    return Err(String::from("--max-runtime must be 10m at most"));
                }
                max_runtime = Some(span);
            }
            "--settle" => {
                let raw = next_value(&mut it, "--settle")?;
                settle = parse_zero_or_span(&raw).map_err(|err| format!("--settle: {err}"))?;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    let token_file = token_file.ok_or_else(|| String::from("--token-file is required"))?;
    let state_dir = state_dir.ok_or_else(|| String::from("--state-dir is required"))?;
    let device = device.ok_or_else(|| String::from("--device is required"))?;
    let out = out.ok_or_else(|| String::from("--out is required"))?;
    if mode == Mode::Start && max_runtime.is_none() {
        return Err(String::from("--max-runtime is required for start mode"));
    }

    Ok(ParseOutcome::Parsed(Box::new(Args {
        token_file,
        state_dir,
        device,
        out,
        server_url,
        mode,
        snapshot,
        max_runtime,
        settle,
    })))
}

fn emit(value: &Value) {
    let encoded = match serde_json::to_string(value) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("cannot encode JSON: {err}");
            return;
        }
    };
    let stdout = io::stdout();
    let mut handle = stdout.lock();
    let _ = writeln!(handle, "{encoded}");
    let _ = handle.flush();
}

fn emit_error(step: &str, err: &Error) {
    emit(&json!({
        "step": step,
        "kind": err.kind().as_str(),
        "message": err.message(),
    }));
}

fn spawn_event_printer(session: &Session) -> JoinHandle<()> {
    let mut rx = session.subscribe();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(event) => match &event {
                    SessionEvent::State { .. }
                    | SessionEvent::Video { .. }
                    | SessionEvent::Notice { .. }
                    | SessionEvent::Action { .. } => {
                        emit(&json!({ "step": "event", "event": event }));
                    }
                    SessionEvent::Log { .. } => {}
                    SessionEvent::Closed { .. } => break,
                },
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    })
}

async fn wait_for_run_id(session: &Session) -> Result<(i64, i64)> {
    tokio::time::timeout(RUN_ID_WAIT_LIMIT, async {
        loop {
            let status = session.status();
            if let Some(run_id) = status.run_id {
                return Ok((status.device_id, run_id));
            }
            if status.state.is_end() {
                return Err(match status.state {
                    SessionState::Failed { message, .. } => Error::new(ErrorKind::Failed, message),
                    other => Error::new(
                        ErrorKind::Unavailable,
                        format!("the session ended (state: {})", other.name().as_str()),
                    ),
                });
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .map_err(|_| {
        Error::new(
            ErrorKind::TimeLimit,
            "the wait for the run ID reached its time limit",
        )
    })?
}

async fn capture_still(session: &Session, out_dir: &Path, name: &str) -> Result<()> {
    let rendered = session.still(StillOptions::default()).await?;
    let path = out_dir.join(format!("{name}.png"));
    fs::write(&path, &rendered.bytes).map_err(|err| {
        Error::new(
            ErrorKind::Failed,
            format!("cannot write {}: {err}", path.display()),
        )
    })?;
    let path_text = path.display().to_string();
    let mut view = rendered.view;
    view.path = Some(path_text.clone());
    emit(&json!({
        "step": "still",
        "name": name,
        "path": path_text,
        "view": view,
    }));
    Ok(())
}

/// Wait for a stable picture. A time limit is data, not a failure, because a screen with
/// motion (for example a home screen with a moving banner) never becomes stable.
async fn wait_stable(session: &Session, step: &str) -> Result<()> {
    let result = session
        .wait(
            WaitFor::Stable {
                quiet: DEFAULT_STABLE_QUIET,
                threshold: DEFAULT_STABLE_THRESHOLD,
            },
            Some(STABLE_WAIT_LIMIT),
        )
        .await;
    match result {
        Ok(outcome) => emit(&json!({ "step": step, "outcome": outcome })),
        Err(err) if err.kind() == ErrorKind::TimeLimit => emit(&json!({
            "step": step,
            "stable": false,
            "message": err.message(),
        })),
        Err(err) => return Err(err),
    }
    Ok(())
}

async fn run_steps(session: &Session, args: &Args) -> Result<()> {
    let (device_id, run_id) = wait_for_run_id(session).await?;
    emit(&json!({
        "step": "open",
        "device_id": device_id,
        "run_id": run_id,
    }));

    let ready = session
        .wait(WaitFor::State(StateName::Ready), Some(READY_WAIT_LIMIT))
        .await?;
    emit(&json!({ "step": "wait_ready", "outcome": ready }));

    let video = session
        .wait(WaitFor::VideoLive, Some(VIDEO_WAIT_LIMIT))
        .await?;
    emit(&json!({ "step": "wait_video_live", "outcome": video }));

    if !args.settle.is_zero() {
        tokio::time::sleep(args.settle).await;
    }
    emit(&json!({ "step": "settle", "seconds": args.settle.as_secs() }));

    match args.mode {
        Mode::Start => {
            capture_still(session, &args.out, "1-start").await?;

            let down = parse_key("Down")?;
            let press_down = session.press(&[down], Duration::ZERO).await?;
            emit(&json!({ "step": "press_down", "outcome": press_down }));
            wait_stable(session, "wait_stable_down").await?;
            capture_still(session, &args.out, "2-down").await?;

            let up = parse_key("Up")?;
            let press_up = session.press(&[up], Duration::ZERO).await?;
            emit(&json!({ "step": "press_up", "outcome": press_up }));
            wait_stable(session, "wait_stable_up").await?;
            capture_still(session, &args.out, "3-up").await?;

            for source in LOG_SOURCES {
                let page = session.logs(source, None, LOG_PAGE_LIMIT)?;
                emit(&json!({
                    "step": "logs",
                    "source": source.as_str(),
                    "lines": page.lines.len(),
                    "dropped": page.dropped,
                    "connected": page.connected,
                }));
            }
        }
        Mode::Attach => {
            capture_still(session, &args.out, "1-attach").await?;
        }
    }

    emit(&json!({ "step": "status", "status": session.status() }));
    Ok(())
}

async fn finish_session(session: &Session, event_task: JoinHandle<()>) -> bool {
    let close_res = session
        .close(CloseOptions {
            stop: StopChoice::Default,
        })
        .await;
    let _ = tokio::time::timeout(EVENT_DRAIN_LIMIT, event_task).await;
    match close_res {
        Ok(outcome) => {
            emit(&json!({ "step": "close", "outcome": outcome }));
            true
        }
        Err(err) => {
            emit_error("close_error", &err);
            false
        }
    }
}

async fn run(args: Args) -> ExitCode {
    install_crypto_provider();
    if let Err(err) = fs::create_dir_all(&args.out) {
        let wrapped = Error::new(
            ErrorKind::Failed,
            format!("cannot create {}: {err}", args.out.display()),
        );
        emit_error("error", &wrapped);
        return ExitCode::from(1);
    }

    let token = match read_token_file(&args.token_file) {
        Ok(secret) => secret,
        Err(err) => {
            emit_error("error", &err);
            return ExitCode::from(1);
        }
    };

    let endpoints = args
        .server_url
        .clone()
        .map_or_else(Endpoints::production, Endpoints::test_server);
    let account_options = AccountOptions {
        endpoints,
        profile: String::from("default"),
        protect: ProtectList::default(),
        default_max_runtime: DEFAULT_MAX_RUNTIME,
        journal_path: args.state_dir.join("journal.json"),
        request_timeout: REQUEST_TIMEOUT,
        poll_interval: POLL_INTERVAL,
        start_run_wait: START_RUN_WAIT,
        record_dir: None,
    };
    let account = match Account::new(token, account_options) {
        Ok(account) => Arc::new(account),
        Err(err) => {
            emit_error("error", &err);
            return ExitCode::from(1);
        }
    };

    let session_options = match args.mode {
        Mode::Start => SessionOptions {
            device: args.device.clone(),
            mode: OpenMode::Auto,
            start: StartOptions {
                snapshot: args.snapshot.clone(),
                max_runtime: args.max_runtime,
                ..StartOptions::default()
            },
            ..SessionOptions::default()
        },
        Mode::Attach => SessionOptions {
            device: args.device.clone(),
            mode: OpenMode::AttachOnly,
            ..SessionOptions::default()
        },
    };

    let session = match Session::open(account, session_options).await {
        Ok(session) => session,
        Err(err) => {
            emit_error("error", &err);
            return ExitCode::from(1);
        }
    };

    let event_task = spawn_event_printer(&session);
    match run_steps(&session, &args).await {
        Ok(()) => {
            if finish_session(&session, event_task).await {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(err) => {
            emit_error("error", &err);
            let _ = finish_session(&session, event_task).await;
            ExitCode::from(1)
        }
    }
}

fn main() -> ExitCode {
    let args = match parse_args(env::args().skip(1)) {
        Ok(ParseOutcome::Help) => {
            eprintln!("{}", usage());
            return ExitCode::SUCCESS;
        }
        Ok(ParseOutcome::Parsed(parsed)) => *parsed,
        Err(message) => {
            eprintln!("error: {message}\n{}", usage());
            return ExitCode::from(2);
        }
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: cannot start the async runtime: {err}");
            return ExitCode::from(1);
        }
    };
    runtime.block_on(run(args))
}
