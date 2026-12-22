//! Handler for the `open` command and the bare window command.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use clap::Args;
use rv_engine::auth::check_token;
use rv_engine::control::DEV_PASSWORD_ENV;
use rv_engine::{
    Account, CancellationToken, CloseOptions, CloseOutcome, Config, Error, ErrorKind, Result,
    Secret, Session, SessionOptions, StopChoice,
};
use rv_gui::layout::{PanelSide, parse_position, parse_window_size};
use rv_gui::script::{Script, ScriptReport, parse_script};
use rv_gui::stats::{WindowStatsView, stats_line};
use rv_gui::status::{close_may_stop_run, close_text};
use rv_gui::{GuiInputs, PendingOpens, WindowOptions};
use serde::Serialize;

use crate::cli::{GlobalArgs, parse_duration};
use crate::context::Context;
use crate::host::args::{HostArgs, resolve_preset, with_window_audio};
use crate::host::window::{WindowHostOptions, WindowHosts};
use crate::host::{ApiChoice, ApiPrep, stderr_request_log};
use crate::output::{Output, Render};

const WORKER_THREADS: usize = 2;

/// Maximum wait time for the local API host tasks after the session closes.
const HOST_FINISH_LIMIT: Duration = Duration::from_secs(10);

/// Arguments for `open`.
#[derive(Debug, Default, Args)]
pub(crate) struct OpenArgs {
    /// Device ID, device name, or `@preset` from the project file.
    pub(crate) device: Option<String>,
    /// Shared session host options.
    #[command(flatten)]
    pub(crate) host: HostArgs,
    /// Initial inner size as `<width>x<height>` (for example `1280x720`). It applies to the
    /// device window, or to the Devices window when no device is set.
    #[arg(long, value_name = "WIDTHxHEIGHT", value_parser = parse_window_size)]
    pub(crate) window: Option<[f32; 2]>,
    /// Initial position as `<x>,<y>` (for example `100,50`). It applies to the device
    /// window, or to the Devices window when no device is set.
    #[arg(long, value_name = "X,Y", value_parser = parse_position)]
    pub(crate) position: Option<[f32; 2]>,
    /// Keep the device window, or the Devices window when no device is set, above other
    /// windows.
    #[arg(long)]
    pub(crate) always_on_top: bool,
    /// Side of the remote panel in each device window (`right`, `left`, or `hidden`).
    #[arg(long, default_value = "right", value_parser = PanelSide::from_str)]
    pub(crate) remote: PanelSide,
    /// Start with the sound of each device window off.
    #[arg(long)]
    pub(crate) mute: bool,
    /// Hidden path to a window script file.
    #[arg(long, hide = true)]
    pub(crate) script: Option<PathBuf>,
    /// Hidden interval for stderr stats lines.
    #[arg(long, hide = true, value_parser = parse_duration)]
    pub(crate) stats: Option<Duration>,
}

/// Output written by `open` after the window closes.
#[derive(Serialize)]
pub(crate) struct OpenOutput {
    /// The close result of the first device window.
    pub(crate) close: Option<CloseOutcome>,
    /// The close result of each device window, in the sequence of the close.
    pub(crate) closes: Vec<CloseOutcome>,
    /// The device name of each entry in `closes`, for the text output.
    #[serde(skip)]
    pub(crate) names: Vec<String>,
    pub(crate) window: WindowStatsView,
    pub(crate) script: Option<ScriptReport>,
}

impl OpenOutput {
    /// Make the output from the close results of [`close_all`].
    fn new(
        close: Option<CloseOutcome>,
        closes: Vec<(String, CloseOutcome)>,
        window: WindowStatsView,
        script: Option<ScriptReport>,
    ) -> Self {
        let (names, closes) = closes.into_iter().unzip();
        Self {
            close,
            closes,
            names,
            window,
            script,
        }
    }
}

impl Render for OpenOutput {
    fn render(&self, out: &mut String) {
        if self.closes.len() > 1 {
            for (name, outcome) in self.names.iter().zip(&self.closes) {
                let _ = writeln!(out, "{name}: {}", close_text(outcome));
            }
        } else {
            match self.close.as_ref().or(self.closes.first()) {
                Some(outcome) => {
                    let _ = writeln!(out, "{}", close_text(outcome));
                }
                None => {
                    let _ = writeln!(out, "No session.");
                }
            }
        }
        let _ = writeln!(out, "{}", stats_line(&self.window));
    }
}

/// Map the arguments and the config to the session options.
///
/// Return `None` when no device and no preset are set (the device list).
pub(crate) fn session_options(
    args: &OpenArgs,
    config: &Config,
    dev_password: Option<Secret>,
) -> Result<Option<SessionOptions>> {
    let Some(raw_device) = args.device.as_deref() else {
        return Ok(None);
    };
    let (device, preset) = resolve_preset(raw_device, config)?;
    args.host
        .session_options(&device, preset, dev_password.as_ref())
        .map(Some)
}

/// Run the window on the main thread and serve the local API for each session.
///
/// This function prepares the local API listener before the window starts when a device, a
/// token, and the local API are set. After the window closes, it closes the session and
/// waits for each local API host task.
pub(crate) fn run(global: GlobalArgs, args: OpenArgs, output: &Output) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(WORKER_THREADS)
        .enable_all()
        .build()
        .map_err(|err| {
            Error::new(
                ErrorKind::Failed,
                format!("cannot start the async runtime: {err}"),
            )
        })?;
    let ctx = Context::load(global, output)?;

    let token = resolve_optional_token(&ctx, output)?;
    let dev_password = args.host.dev_password(env::var(DEV_PASSWORD_ENV).ok())?;
    let open = session_options(&args, &ctx.config, dev_password.clone())?.map(with_window_audio);
    let defaults = args.host.window_defaults();
    let api = args.host.api_choice()?;
    let script = args.script.as_deref().map(load_script).transpose()?;

    let still_dir = env::current_dir().map_err(|err| {
        Error::new(
            ErrorKind::Failed,
            format!("cannot read the current folder: {err}"),
        )
    })?;

    let prepared = match (api, open.as_ref(), token.as_ref()) {
        (ApiChoice::Listen(addr), Some(options), Some(token)) => {
            let account = Account::new(token.clone(), ctx.config.account_options())?;
            let (prep, notices) = runtime.block_on(async {
                let device = account.device(&options.device).await?;
                ApiPrep::prepare(&ctx.config.paths.state_dir, device.id, &device.name, addr).await
            })?;
            output.notices(&notices);
            Some(prep)
        }
        _ => None,
    };

    let hosts = WindowHosts::new(
        runtime.handle().clone(),
        WindowHostOptions {
            api,
            state_dir: ctx.config.paths.state_dir.clone(),
            profile: ctx.config.profile.clone(),
            dev_password: dev_password.clone(),
            on_request: Some(stderr_request_log()),
        },
        prepared,
    );

    let cancel = CancellationToken::new();
    let session_slot = SessionSlot::default();
    let opens = PendingOpens::default();
    let exit_owner = Arc::new(ExitOwner::default());
    let signal_task = spawn_signal_task(
        runtime.handle(),
        cancel.clone(),
        SignalSessions {
            slot: session_slot.clone(),
            opens: opens.clone(),
            exit_owner: Arc::clone(&exit_owner),
        },
        Arc::clone(&hosts),
        output.is_json(),
    );
    let hook_slot = session_slot.clone();
    let hook_hosts = Arc::clone(&hosts);
    let on_session: rv_gui::SessionHook = Box::new(move |session, account| {
        hook_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(session.clone());
        hook_hosts.on_session(session, account);
    });

    let inputs = GuiInputs {
        runtime: runtime.handle().clone(),
        account_options: ctx.config.account_options(),
        token,
        token_store: ctx.token_store(),
        open,
        defaults,
        dev_password,
        still_dir,
        on_session: Some(on_session),
        cancel,
        opens: opens.clone(),
    };
    let window = WindowOptions {
        size: args.window,
        position: args.position,
        always_on_top: args.always_on_top,
        remote: args.remote,
        stats_interval: args.stats,
        script,
        mute: args.mute,
    };

    let gui_result = rv_gui::run(inputs, window);
    if !exit_owner.take() {
        // The signal task closes each session, writes the output, and ends the process.
        let _ = runtime.block_on(signal_task);
        return Err(Error::new(
            ErrorKind::Failed,
            "the close after the signal did not end",
        ));
    }
    signal_task.abort();
    session_slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
    let outcome = gui_result?;

    // An open that did not end before the exit gives a session that no window took.
    let mut sessions = outcome.sessions;
    add_new_sessions(&mut sessions, opens.sessions());
    let first_index = outcome
        .session
        .as_ref()
        .and_then(|first| sessions.iter().position(|session| session.same_as(first)));
    let results = runtime.block_on(close_sessions(sessions, &opens, output.is_json()));
    // Stop each local API host before a close error ends `open`.
    runtime.block_on(hosts.finish(HOST_FINISH_LIMIT));
    let (close, closes, failures) = split_closes(results, first_index);
    for (_, close_outcome) in &closes {
        output.notices(&close_outcome.notices);
    }

    let open_output = OpenOutput::new(close, closes, outcome.stats, outcome.script);
    output.result(&open_output)?;
    if let Some(err) = close_failure_error(failures) {
        return Err(err);
    }

    if let Some(report) = &open_output.script
        && !report.ok
    {
        return Err(script_failure_error(report));
    }

    Ok(())
}

fn resolve_optional_token(ctx: &Context, output: &Output) -> Result<Option<Secret>> {
    match ctx.resolve_token() {
        Ok(resolved) => {
            if let Some(notice) = check_token(&resolved.token, SystemTime::now())? {
                output.notice(&notice);
            }
            Ok(Some(resolved.token))
        }
        Err(err) if ctx.token_file.is_none() && err.kind() == ErrorKind::Auth => Ok(None),
        Err(err) => Err(err),
    }
}

fn load_script(path: &Path) -> Result<Script> {
    let raw = fs::read_to_string(path).map_err(|err| {
        Error::new(
            ErrorKind::Usage,
            format!("cannot read the window script '{}': {err}", path.display()),
        )
    })?;
    parse_script(&raw).map_err(|err| {
        Error::new(
            ErrorKind::Usage,
            format!(
                "the window script '{}' line {}: {}",
                path.display(),
                err.line,
                err.message
            ),
        )
    })
}

fn script_failure_error(report: &ScriptReport) -> Error {
    let message = match report.failed_line {
        Some(line) => {
            let detail = report.message.as_deref().unwrap_or("unknown error");
            format!("the window script failed at line {line}: {detail}")
        }
        None => format!(
            "the window script ended before all steps completed ({} of {})",
            report.steps_done, report.steps
        ),
    };
    Error::new(ErrorKind::Failed, message)
}

/// The time that the window gets to close after a signal, before the host closes the
/// session itself.
const SIGNAL_CLOSE_LIMIT: Duration = Duration::from_secs(10);

/// The exit code after a signal when the window did not close in time (128 + SIGINT).
const SIGNAL_EXIT_CODE: i32 = 130;

/// Cancel the window at Ctrl+C or `SIGTERM`.
///
/// A window that draws no frame (for example on a locked screen) does not see the cancel.
/// When the window stays open after [`SIGNAL_CLOSE_LIMIT`], this task closes the session.
/// It then waits for each local API host task, writes the result, and ends the process.
fn spawn_signal_task(
    runtime: &tokio::runtime::Handle,
    cancel: CancellationToken,
    signal_sessions: SignalSessions,
    hosts: Arc<WindowHosts>,
    json: bool,
) -> tokio::task::JoinHandle<()> {
    runtime.spawn(async move {
        wait_for_signal().await;
        cancel.cancel();
        tokio::time::sleep(SIGNAL_CLOSE_LIMIT).await;
        if !signal_sessions.exit_owner.take() {
            // The window closed, and the main thread closes each session.
            return;
        }
        let mut sessions = std::mem::take(
            &mut *signal_sessions
                .slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        add_new_sessions(&mut sessions, signal_sessions.opens.sessions());
        if !sessions.is_empty() {
            let _ = writeln!(
                io::stderr(),
                "the window did not close after the signal; the program closes each session"
            );
        }
        let results = close_sessions(sessions, &signal_sessions.opens, json).await;
        let first_index = (!results.is_empty()).then_some(0);
        let (close, closes, _) = split_closes(results, first_index);
        hosts.finish(HOST_FINISH_LIMIT).await;
        let output = Output::new(json);
        let _ = output.result(&OpenOutput::new(
            close,
            closes,
            WindowStatsView::default(),
            None,
        ));
        std::process::exit(SIGNAL_EXIT_CODE);
    })
}

/// Each session of the window in the sequence of the open, for the close after a signal.
type SessionSlot = Arc<std::sync::Mutex<Vec<Session>>>;

/// The sessions that the signal task closes: the sessions of the device windows, and the
/// sessions of the opens that no window took.
struct SignalSessions {
    slot: SessionSlot,
    opens: PendingOpens,
    exit_owner: Arc<ExitOwner>,
}

/// The owner of the close at exit: the main thread or the signal task.
///
/// The path that takes the close first closes each session. The other path closes no
/// session, so the main thread does not stop a close of the signal task.
#[derive(Debug, Default)]
struct ExitOwner(AtomicBool);

impl ExitOwner {
    /// Take the close at exit. Return `false` when the other path took it first.
    fn take(&self) -> bool {
        !self.0.swap(true, Ordering::AcqRel)
    }
}

/// Close each session in `sessions` at once, and wait for the opens in `opens` at the same
/// time. Then close each session of the opens that is not in `sessions`.
///
/// Return the close results in the sequence of `sessions`, then the late sessions.
async fn close_sessions(
    sessions: Vec<Session>,
    opens: &PendingOpens,
    json: bool,
) -> Vec<(String, Result<CloseOutcome>)> {
    write_stop_lines(&sessions, json);
    let (mut results, opened) =
        tokio::join!(close_all(sessions.clone()), wait_for_opens(opens, json));
    let mut all = sessions;
    let known = all.len();
    add_new_sessions(&mut all, opened);
    let late = all.split_off(known);
    write_stop_lines(&late, json);
    results.extend(close_all(late).await);
    results
}

/// Write a line for each session in `sessions` whose close can stop a run.
fn write_stop_lines(sessions: &[Session], json: bool) {
    if json {
        return;
    }
    for session in sessions {
        if let Some(run_id) = close_may_stop_run(&session.status()) {
            let _ = writeln!(io::stderr(), "Stopping run {run_id} ...");
        }
    }
}

/// Add each session in `more` that is not in `sessions` to the end of `sessions`.
fn add_new_sessions(sessions: &mut Vec<Session>, more: Vec<Session>) {
    for session in more {
        if !sessions.iter().any(|known| known.same_as(&session)) {
            sessions.push(session);
        }
    }
}

/// The maximum time that `open` waits for the opens in progress at exit.
///
/// An open can wait 90 seconds for the start of its run.
const OPEN_WAIT_LIMIT: Duration = Duration::from_secs(120);

/// Wait for each open in progress, and return each session that an open made.
///
/// The wait ends after [`OPEN_WAIT_LIMIT`] or at a signal. Then the program cannot close the
/// session of an open that did not end, and it writes a warning.
async fn wait_for_opens(opens: &PendingOpens, json: bool) -> Vec<Session> {
    let pending = opens.pending();
    if pending > 0 {
        if !json {
            let _ = writeln!(
                io::stderr(),
                "Waiting for {pending} device open(s) to end. Press Ctrl+C to stop the wait."
            );
        }
        tokio::select! {
            _ = tokio::time::timeout(OPEN_WAIT_LIMIT, opens.wait()) => {}
            () = wait_for_signal() => {}
        }
        let left = opens.pending();
        if left > 0 {
            let _ = writeln!(
                io::stderr(),
                "{left} device open(s) did not end. The program cannot close their sessions."
            );
        }
    }
    opens.sessions()
}

/// The close options of `open`: the stop rules of section 3.9.
const DEFAULT_CLOSE: CloseOptions = CloseOptions {
    stop: StopChoice::Default,
};

/// The close results of [`close_all`]: the result of the first device window, each result
/// that worked, and each failure.
type SplitCloses = (
    Option<CloseOutcome>,
    Vec<(String, CloseOutcome)>,
    Vec<(String, Error)>,
);

/// Split `results` into the close of the first device window at `first_index`, each close
/// that worked, and each close that failed. Keep the sequence of `results`.
fn split_closes(
    results: Vec<(String, Result<CloseOutcome>)>,
    first_index: Option<usize>,
) -> SplitCloses {
    let mut close = None;
    let mut closes = Vec::with_capacity(results.len());
    let mut failures = Vec::new();
    for (index, (name, result)) in results.into_iter().enumerate() {
        match result {
            Ok(outcome) => {
                if Some(index) == first_index {
                    close = Some(outcome.clone());
                }
                closes.push((name, outcome));
            }
            Err(err) => failures.push((name, err)),
        }
    }
    (close, closes, failures)
}

/// Return one error that names each device with a failed close, or `None`.
fn close_failure_error(failures: Vec<(String, Error)>) -> Option<Error> {
    let kind = failures.first()?.1.kind();
    let text = failures
        .iter()
        .map(|(name, err)| format!("cannot close the session of '{name}': {}", err.message()))
        .collect::<Vec<_>>()
        .join("; ");
    Some(Error::new(kind, text))
}

/// Close each session in `sessions` at the same time, with the stop rules.
///
/// Return the device name and the close result of each session, in the sequence of
/// `sessions`.
async fn close_all(sessions: Vec<Session>) -> Vec<(String, Result<CloseOutcome>)> {
    let tasks: Vec<_> = sessions
        .into_iter()
        .map(|session| {
            let name = session.status().device_name;
            (
                name,
                tokio::spawn(async move { session.close(DEFAULT_CLOSE).await }),
            )
        })
        .collect();
    let mut results = Vec::with_capacity(tasks.len());
    for (name, task) in tasks {
        let result = task.await.unwrap_or_else(|err| {
            Err(Error::new(
                ErrorKind::Failed,
                format!("the close task ended with an error: {err}"),
            ))
        });
        results.push((name, result));
    }
    results
}

#[cfg(unix)]
async fn wait_for_signal() {
    use tokio::signal::unix::{SignalKind, signal};

    let ctrl_c = tokio::signal::ctrl_c();
    match signal(SignalKind::terminate()) {
        Ok(mut terminate) => {
            tokio::select! {
                _ = ctrl_c => {}
                _ = terminate.recv() => {}
            }
        }
        Err(_) => {
            let _ = ctrl_c.await;
        }
    }
}

#[cfg(not(unix))]
async fn wait_for_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use clap::Parser as _;
    use rv_engine::{
        CloseOutcome, CloseReason, Config, ConfigInputs, LaunchAction, Paths, RemoteKey,
        RunClassView,
    };
    use rv_gui::stats::WindowStatsView;
    use tempfile::TempDir;

    use super::{OpenArgs, OpenOutput, session_options};
    use crate::cli::{Cli, Command};
    use crate::output::Render as _;

    fn load_config() -> (TempDir, Config) {
        let root = TempDir::new().expect("temp dir");
        let config_dir = root.path().join("config");
        let state_dir = root.path().join("state");
        let data_dir = root.path().join("data");
        let work = root.path().join("work");
        for dir in [&config_dir, &state_dir, &data_dir, &work] {
            fs::create_dir_all(dir).expect("create test folder");
        }
        let paths = Paths {
            config_dir,
            state_dir,
            data_dir,
        };
        let inputs = ConfigInputs {
            cwd: work,
            ..ConfigInputs::default()
        };
        let config = Config::load(paths, &inputs).expect("load config");
        (root, config)
    }

    #[test]
    fn no_device_gives_none() {
        let (_root, config) = load_config();
        let options =
            session_options(&OpenArgs::default(), &config, None).expect("session options");
        assert!(options.is_none());
    }

    #[test]
    fn press_delay_parses_into_host() {
        let (_root, config) = load_config();
        let cli = Cli::try_parse_from(["roku-vision", "open", "1", "--press-delay", "100ms"])
            .expect("parse open args");
        let Some(Command::Open(args)) = cli.command else {
            panic!("expected Command::Open");
        };
        assert_eq!(args.host.press_delay, Duration::from_millis(100));
        let options = session_options(&args, &config, None)
            .expect("session options")
            .expect("some options");
        assert_eq!(
            options.first_actions.press_delay,
            Duration::from_millis(100)
        );
    }

    #[test]
    fn first_actions_fill() {
        let (_root, config) = load_config();
        let cli = Cli::try_parse_from([
            "roku-vision",
            "open",
            "box-1",
            "--launch",
            "dev",
            "--param",
            "a=b",
            "--press",
            "Home,Down",
            "--type",
            "hi",
        ])
        .expect("parse open args");
        let Some(Command::Open(args)) = cli.command else {
            panic!("expected Command::Open");
        };
        let options = session_options(&args, &config, None)
            .expect("session options")
            .expect("some options");
        assert_eq!(
            options.first_actions.launch,
            Some(LaunchAction {
                app: String::from("dev"),
                params: vec![(String::from("a"), String::from("b"))],
            })
        );
        let expected_keys: Vec<RemoteKey> = ["Home", "Down"]
            .into_iter()
            .map(|name| rv_engine::keys::parse_key(name).expect("valid key"))
            .collect();
        assert_eq!(options.first_actions.press, expected_keys);
        assert_eq!(options.first_actions.text.as_deref(), Some("hi"));
    }

    #[test]
    fn exit_owner_gives_the_close_to_one_path_only() {
        let owner = super::ExitOwner::default();
        assert!(owner.take());
        assert!(!owner.take());
    }

    #[test]
    fn split_closes_keeps_each_result_and_names_each_failure() {
        let outcome = |device_id, run_id| CloseOutcome {
            device_id,
            run_id: Some(run_id),
            class: Some(RunClassView::Owned),
            reason: CloseReason::Attached,
            stop_sent: false,
            shutdown: false,
            proof: None,
            notices: Vec::new(),
        };
        let results = vec![
            (
                String::from("box-a"),
                Err(rv_engine::Error::new(
                    rv_engine::ErrorKind::Unavailable,
                    "the stop timed out",
                )),
            ),
            (String::from("box-b"), Ok(outcome(2, 10))),
            (String::from("box-c"), Ok(outcome(3, 11))),
        ];
        let (close, closes, failures) = super::split_closes(results, Some(2));
        assert_eq!(close.map(|c| c.run_id), Some(Some(11)));
        let names: Vec<&str> = closes.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["box-b", "box-c"]);
        let err = super::close_failure_error(failures).expect("one failure");
        assert_eq!(err.kind(), rv_engine::ErrorKind::Unavailable);
        assert_eq!(
            err.message(),
            "cannot close the session of 'box-a': the stop timed out"
        );

        // The first device window failed: no close, and the others stay.
        let results = vec![
            (
                String::from("box-a"),
                Err(rv_engine::Error::new(rv_engine::ErrorKind::Failed, "x")),
            ),
            (String::from("box-b"), Ok(outcome(2, 10))),
        ];
        let (close, closes, _) = super::split_closes(results, Some(0));
        assert!(close.is_none());
        assert_eq!(closes.len(), 1);
        assert!(super::close_failure_error(Vec::new()).is_none());
    }

    #[test]
    fn open_output_render_formats_close_and_stats() {
        let empty = OpenOutput::new(None, Vec::new(), WindowStatsView::default(), None);
        let mut empty_text = String::new();
        empty.render(&mut empty_text);
        let lines: Vec<&str> = empty_text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "No session.");
        assert!(lines[1].starts_with("window: frames 0"));

        let attached = |device_id, run_id| CloseOutcome {
            device_id,
            run_id: Some(run_id),
            class: Some(RunClassView::Owned),
            reason: CloseReason::Attached,
            stop_sent: false,
            shutdown: false,
            proof: None,
            notices: Vec::new(),
        };
        let closed = OpenOutput::new(
            Some(attached(1, 9)),
            vec![(String::from("box-a"), attached(1, 9))],
            WindowStatsView::default(),
            None,
        );
        let mut closed_text = String::new();
        closed.render(&mut closed_text);
        let lines: Vec<&str> = closed_text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "Run 9 still runs (attached).");
        assert!(lines[1].starts_with("window: frames 0"));

        // Two device windows: one line for each close, with the device name.
        let two = OpenOutput::new(
            Some(attached(1, 9)),
            vec![
                (String::from("box-b"), attached(2, 10)),
                (String::from("box-a"), attached(1, 9)),
            ],
            WindowStatsView::default(),
            None,
        );
        let mut two_text = String::new();
        two.render(&mut two_text);
        let lines: Vec<&str> = two_text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "box-b: Run 10 still runs (attached).");
        assert_eq!(lines[1], "box-a: Run 9 still runs (attached).");

        let json = serde_json::to_value(&two).expect("output must serialize");
        assert_eq!(json["close"]["run_id"], 9);
        assert_eq!(json["closes"][0]["run_id"], 10);
        assert_eq!(json["closes"][1]["run_id"], 9);
        assert!(json.get("names").is_none());
    }
}
