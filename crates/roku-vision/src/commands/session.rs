//! Handlers for `roku-vision session` subcommands.

use std::time::Duration;

use rv_api::{CloseRequest, StopField, WaitKind, WaitRequest};
use rv_engine::{Error, ErrorKind, Result};

use crate::cli::{SessionCommand, SessionWaitArgs};
use crate::context::Context;
use crate::output::Output;

const MAX_WAIT_TIMEOUT: Duration = Duration::from_secs(600);

/// Run a `session` subcommand.
pub(crate) async fn run(ctx: &Context, command: SessionCommand, output: &Output) -> Result<()> {
    match command {
        SessionCommand::Status { device } => {
            let client = ctx.require_host(device.as_deref(), output).await?;
            let view = client.session().await?;
            output.result(&view)
        }
        SessionCommand::Wait(args) => wait(ctx, args, output).await,
        SessionCommand::Close {
            stop,
            force,
            keep,
            device,
        } => {
            let stop_field = if stop {
                StopField::Stop
            } else if keep {
                StopField::Keep
            } else {
                StopField::Default
            };
            let client = ctx.require_host(device.as_deref(), output).await?;
            let outcome = client
                .close(&CloseRequest {
                    stop: stop_field,
                    force,
                })
                .await?;
            output.result(&outcome)
        }
    }
}

async fn wait(ctx: &Context, args: SessionWaitArgs, output: &Output) -> Result<()> {
    if args.timeout > MAX_WAIT_TIMEOUT {
        return Err(Error::new(
            ErrorKind::Usage,
            "--timeout must be at most 10m",
        ));
    }
    let timeout_ms = u64::try_from(args.timeout.as_millis()).unwrap_or(u64::MAX);
    if timeout_ms == 0 {
        return Err(Error::new(
            ErrorKind::Usage,
            "--timeout must be greater than 0",
        ));
    }

    let (kind, state) = if let Some(name) = args.state {
        (WaitKind::State, Some(name))
    } else if args.end {
        (WaitKind::End, None)
    } else if args.video_live {
        (WaitKind::VideoLive, None)
    } else {
        (WaitKind::Stable, None)
    };

    let quiet_ms = args
        .quiet
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX));
    let request = WaitRequest {
        kind,
        state,
        quiet_ms,
        threshold: args.threshold,
        timeout_ms: Some(timeout_ms),
    };
    let client = ctx.require_host(args.device.as_deref(), output).await?;
    let outcome = client.wait(&request).await?;
    output.result(&outcome)
}
