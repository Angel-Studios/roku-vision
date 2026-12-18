//! Handler for the `video probe` command.

use rv_engine::{CancellationToken, ProbeOptions, Result};

use crate::cli::VideoCommand;
use crate::context::Context;
use crate::output::Output;

/// Run a `video` subcommand.
pub(crate) async fn run(ctx: &Context, command: VideoCommand, output: &Output) -> Result<()> {
    match command {
        VideoCommand::Probe(args) => {
            let target = ctx.media(&args.target, output).await?;
            let cancel = CancellationToken::new();
            let options = ProbeOptions {
                duration: args.duration,
                turn: args.turn.into(),
                clip: args.clip,
            };
            let probe_fut = target.probe(options, cancel.clone());
            tokio::pin!(probe_fut);

            let view = tokio::select! {
                res = &mut probe_fut => res?,
                _ = tokio::signal::ctrl_c() => {
                    cancel.cancel();
                    probe_fut.await?
                }
            };
            output.result(&view)
        }
    }
}
