//! Handler for `roku-vision serve`.

use std::env;
use std::io::{self, Write as _};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use rv_engine::control::DEV_PASSWORD_ENV;
use rv_engine::{
    ActionKind, Config, Error, ErrorKind, Notice, Result, SessionEvent, SessionState, VideoState,
};
use serde::Serialize;
use tokio::sync::broadcast::error::RecvError;

use crate::cli::ServeArgs;
use crate::context::Context;
use crate::host::{Host, HostOptions, HostView, stderr_request_log};
use crate::output::Output;

#[derive(Serialize)]
struct HostEventLine<'a> {
    event: &'static str,
    #[serde(flatten)]
    view: &'a HostView,
}

#[derive(Serialize)]
struct HostEndLine<'a> {
    event: &'static str,
    state: &'a SessionState,
    notices: &'a [Notice],
}

/// Run `roku-vision serve` and return the final exit code.
pub(crate) async fn run(ctx: &Context, args: ServeArgs, output: &Output) -> Result<ExitCode> {
    let options = build_options(&args, &ctx.config)?;
    let account = Arc::new(ctx.account(output)?);
    let host = Host::start(account, &ctx.config, options, Some(stderr_request_log())).await?;
    output.notices(host.startup_notices());

    if output.is_json() {
        output.line(&HostEventLine {
            event: "host",
            view: host.view(),
        })?;
    } else {
        output.result(host.view())?;
    }

    let mut rx = host.session().subscribe();
    let json_mode = output.is_json();
    let printer = tokio::spawn(async move {
        let mut printed_closed = false;
        loop {
            match rx.recv().await {
                Ok(SessionEvent::Log { .. }) => {}
                Ok(event) => {
                    let is_closed = matches!(event, SessionEvent::Closed { .. });
                    if json_mode {
                        if let Ok(encoded) = serde_json::to_string(&event) {
                            let mut stdout = io::stdout();
                            let _ = stdout.write_all(encoded.as_bytes());
                            let _ = stdout.write_all(b"\n");
                            let _ = stdout.flush();
                        }
                        if is_closed {
                            printed_closed = true;
                            break;
                        }
                    } else if is_closed {
                        break;
                    } else if let Some(line) = format_text_event(&event) {
                        let mut stdout = io::stdout();
                        let _ = stdout.write_all(line.as_bytes());
                        let _ = stdout.write_all(b"\n");
                        let _ = stdout.flush();
                    }
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
        printed_closed
    });

    let shutdown = async {
        wait_for_signal().await;
        tokio::spawn(async {
            wait_for_signal().await;
            let _ = writeln!(
                io::stderr(),
                "warning: the host ended before the close finished; run roku-vision reap"
            );
            std::process::exit(1);
        });
    };

    let end = host.run(shutdown).await?;
    let mut printer = printer;
    let printed_closed = match tokio::time::timeout(Duration::from_secs(1), &mut printer).await {
        Ok(Ok(flag)) => flag,
        Ok(Err(_)) => false,
        Err(_) => {
            printer.abort();
            let _ = printer.await;
            false
        }
    };

    if output.is_json() {
        if !printed_closed {
            if let Some(outcome) = &end.outcome {
                output.line(&SessionEvent::Closed {
                    outcome: outcome.clone(),
                })?;
            } else {
                output.line(&HostEndLine {
                    event: "host_end",
                    state: &end.state,
                    notices: &end.notices,
                })?;
            }
        }
    } else {
        if let Some(outcome) = &end.outcome {
            output.result(outcome)?;
        }
        output.notices(&end.notices);
    }

    let code = match &end.state {
        SessionState::Stopped { .. } | SessionState::Closed => 0,
        SessionState::Failed { kind, .. } => {
            ErrorKind::from_name(kind).map_or(1, ErrorKind::exit_code)
        }
        _ => 0,
    };
    Ok(ExitCode::from(code))
}

fn build_options(args: &ServeArgs, config: &Config) -> Result<HostOptions> {
    let raw = args
        .device
        .as_deref()
        .ok_or_else(|| Error::new(ErrorKind::Usage, "give a device or @PRESET"))?;
    let env_pw = env::var(DEV_PASSWORD_ENV).ok();
    args.host.to_options(raw, config, env_pw)
}

fn format_text_event(event: &SessionEvent) -> Option<String> {
    match event {
        SessionEvent::State { state } => Some(format!("state: {}", state.name().as_str())),
        SessionEvent::Video { video } => Some(match video {
            VideoState::Off => String::from("video: off"),
            VideoState::Connecting { .. } => String::from("video: connecting"),
            VideoState::Live { transport } => format!("video: live ({transport})"),
            VideoState::Retry { .. } => String::from("video: retry"),
            VideoState::Failed { .. } => String::from("video: failed"),
        }),
        SessionEvent::Notice { notice } => Some(format!("notice: {}", notice.message)),
        SessionEvent::Action { action } => {
            let kind = match action.action {
                ActionKind::Sideload => "sideload",
                ActionKind::Launch => "launch",
                ActionKind::Press => "press",
                ActionKind::Type => "type",
            };
            if action.ok {
                Some(format!("action: {kind} ok"))
            } else {
                let detail = action.message.as_deref().unwrap_or("failed");
                Some(format!("action: {kind} failed: {detail}"))
            }
        }
        SessionEvent::Log { .. } | SessionEvent::Closed { .. } => None,
    }
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
