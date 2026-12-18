//! Handler for the `open` command and the bare window command.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use clap::Args;
use rv_engine::auth::check_token;
use rv_engine::control::DEV_PASSWORD_ENV;
use rv_engine::{
    Account, CancellationToken, CloseOptions, CloseOutcome, Config, Error, ErrorKind, Result,
    Secret, SessionOptions, SessionView, StopChoice,
};
use rv_gui::layout::{PanelSide, parse_position, parse_window_size};
use rv_gui::script::{Script, ScriptReport, parse_script};
use rv_gui::stats::{WindowStatsView, stats_line};
use rv_gui::status::close_text;
use rv_gui::{GuiInputs, WindowOptions};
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
    /// Initial inner window size as `<width>x<height>` (for example `1280x720`).
    #[arg(long, value_name = "WIDTHxHEIGHT", value_parser = parse_window_size)]
    pub(crate) window: Option<[f32; 2]>,
    /// Initial window position as `<x>,<y>` (for example `100,50`).
    #[arg(long, value_name = "X,Y", value_parser = parse_position)]
    pub(crate) position: Option<[f32; 2]>,
    /// Keep the window above other windows.
    #[arg(long)]
    pub(crate) always_on_top: bool,
    /// Side of the remote panel (`right`, `left`, or `hidden`).
    #[arg(long, default_value = "right", value_parser = PanelSide::from_str)]
    pub(crate) remote: PanelSide,
    /// Start with the sound of the window off.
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
    pub(crate) close: Option<CloseOutcome>,
    pub(crate) window: WindowStatsView,
    pub(crate) script: Option<ScriptReport>,
}

impl Render for OpenOutput {
    fn render(&self, out: &mut String) {
        match &self.close {
            Some(outcome) => {
                let _ = writeln!(out, "{}", close_text(outcome));
            }
            None => {
                let _ = writeln!(out, "No session.");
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
    let signal_task = spawn_signal_task(
        runtime.handle(),
        cancel.clone(),
        session_slot.clone(),
        Arc::clone(&hosts),
        output.is_json(),
    );
    let hook_slot = session_slot.clone();
    let hook_hosts = Arc::clone(&hosts);
    let on_session: rv_gui::SessionHook = Box::new(move |session, account| {
        *hook_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(session.clone());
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
    signal_task.abort();
    session_slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let outcome = gui_result?;

    let close = match outcome.session {
        Some(session) => {
            if !output.is_json()
                && let Some(run_id) = close_may_stop_run(&session.status())
            {
                let _ = writeln!(io::stderr(), "Stopping run {run_id} ...");
            }
            let close_result = runtime.block_on(session.close(CloseOptions {
                stop: StopChoice::Default,
            }));
            // Stop each local API host before a close error ends `open`.
            runtime.block_on(hosts.finish(HOST_FINISH_LIMIT));
            let close_outcome = close_result?;
            output.notices(&close_outcome.notices);
            Some(close_outcome)
        }
        None => {
            runtime.block_on(hosts.finish(HOST_FINISH_LIMIT));
            None
        }
    };

    let open_output = OpenOutput {
        close,
        window: outcome.stats,
        script: outcome.script,
    };
    output.result(&open_output)?;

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

fn close_may_stop_run(view: &SessionView) -> Option<i64> {
    if !view.attached && !view.keep_running && !view.state.is_end() {
        view.run_id
    } else {
        None
    }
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
    session_slot: SessionSlot,
    hosts: Arc<WindowHosts>,
    json: bool,
) -> tokio::task::JoinHandle<()> {
    runtime.spawn(async move {
        wait_for_signal().await;
        cancel.cancel();
        tokio::time::sleep(SIGNAL_CLOSE_LIMIT).await;
        let session = session_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let close = match session {
            Some(session) => {
                let _ = writeln!(
                    io::stderr(),
                    "the window did not close after the signal; the program closes the session"
                );
                session
                    .close(CloseOptions {
                        stop: StopChoice::Default,
                    })
                    .await
                    .ok()
            }
            None => None,
        };
        hosts.finish(HOST_FINISH_LIMIT).await;
        let output = Output::new(json);
        let _ = output.result(&OpenOutput {
            close,
            window: WindowStatsView::default(),
            script: None,
        });
        std::process::exit(SIGNAL_EXIT_CODE);
    })
}

/// The newest session of the window, for the close after a signal.
type SessionSlot = Arc<std::sync::Mutex<Option<rv_engine::Session>>>;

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
        RunClassView, SessionState, SessionView, VideoState,
    };
    use rv_gui::stats::WindowStatsView;
    use tempfile::TempDir;

    use super::{OpenArgs, OpenOutput, close_may_stop_run, session_options};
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
    fn open_output_render_formats_close_and_stats() {
        let empty = OpenOutput {
            close: None,
            window: WindowStatsView::default(),
            script: None,
        };
        let mut empty_text = String::new();
        empty.render(&mut empty_text);
        let lines: Vec<&str> = empty_text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "No session.");
        assert!(lines[1].starts_with("window: frames 0"));

        let closed = OpenOutput {
            close: Some(CloseOutcome {
                device_id: 1,
                run_id: Some(9),
                class: Some(RunClassView::Owned),
                reason: CloseReason::Attached,
                stop_sent: false,
                shutdown: false,
                proof: None,
                notices: Vec::new(),
            }),
            window: WindowStatsView::default(),
            script: None,
        };
        let mut closed_text = String::new();
        closed.render(&mut closed_text);
        let lines: Vec<&str> = closed_text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "Run 9 still runs (attached).");
        assert!(lines[1].starts_with("window: frames 0"));
    }

    #[test]
    fn close_may_stop_run_matches_default_stop_rules() {
        let mut view = SessionView {
            device_id: 1,
            device_name: String::from("player"),
            run_id: Some(42),
            class: Some(RunClassView::Owned),
            attached: false,
            keep_running: false,
            state: SessionState::Ready,
            video: VideoState::Off,
            max_runtime_secs: Some(600),
            runtime_secs: Some(10),
            remaining_secs: Some(590),
            cost_usd: Some(0.01),
            idle_stop_secs: None,
            idle_secs: 0,
            held_keys: Vec::new(),
            first_actions: Vec::new(),
            notices: Vec::new(),
        };
        assert_eq!(close_may_stop_run(&view), Some(42));

        view.attached = true;
        assert_eq!(close_may_stop_run(&view), None);

        view.attached = false;
        view.keep_running = true;
        assert_eq!(close_may_stop_run(&view), None);

        view.keep_running = false;
        view.state = SessionState::Stopped { proof: None };
        assert_eq!(close_may_stop_run(&view), None);

        view.state = SessionState::Ready;
        view.run_id = None;
        assert_eq!(close_may_stop_run(&view), None);
    }
}
