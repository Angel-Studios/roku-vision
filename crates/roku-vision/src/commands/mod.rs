//! Command dispatch for `roku-vision`.

pub(crate) mod account;
pub(crate) mod auth;
pub(crate) mod care;
pub(crate) mod control;
pub(crate) mod devices;
pub(crate) mod doctor;
pub(crate) mod instances;
pub(crate) mod logs;
pub(crate) mod mcp;
#[cfg(feature = "gui")]
pub(crate) mod open;
pub(crate) mod screenshot;
pub(crate) mod serve;
pub(crate) mod session;
pub(crate) mod sideload;
pub(crate) mod snapshots;
pub(crate) mod video;

use std::process::ExitCode;

use rv_engine::Result;

use crate::cli::Command;
use crate::context::Context;
use crate::output::Output;

/// Run a parsed subcommand against `ctx`.
pub(crate) async fn dispatch(ctx: &Context, command: Command, output: &Output) -> Result<ExitCode> {
    match command {
        #[cfg(feature = "gui")]
        Command::Open(_) => {
            // `main` runs `open` directly on the main thread outside `run_async`.
            unreachable!("Command::Open runs on the main thread outside dispatch")
        }
        Command::Serve(args) => return serve::run(ctx, args, output).await,
        Command::Mcp(args) => mcp::run(ctx, args).await?,
        Command::Instances => instances::run(ctx, output).await?,
        Command::Session { command } => session::run(ctx, command, output).await?,
        Command::Auth { command } => auth::run(ctx, command, output).await?,
        Command::Me => account::me(ctx, output).await?,
        Command::Usage(args) => account::usage(ctx, args, output).await?,
        Command::Firmware { command } => account::firmware(ctx, command, output).await?,
        Command::Devices { command } => devices::run(ctx, command, output).await?,
        Command::Snapshots { command } => snapshots::run(ctx, command, output).await?,
        Command::Key { command } => control::key(ctx, command, output).await?,
        Command::Text(args) => control::text(ctx, args, output).await?,
        Command::App { command } => control::app(ctx, command, output).await?,
        Command::Ecp { command } => control::ecp(ctx, command, output).await?,
        Command::Sideload { command } => sideload::run(ctx, command, output).await?,
        Command::Logs { command } => logs::logs(ctx, command, output).await?,
        Command::Console(args) => logs::console(ctx, args, output).await?,
        Command::Video { command } => video::run(ctx, command, output).await?,
        Command::Screenshot(args) => screenshot::run(ctx, args, output).await?,
        Command::Reap(args) => care::reap(ctx, args, output).await?,
        Command::Doctor => doctor::run(output)?,
        Command::Completions { shell } => care::completions(shell),
        Command::Version => care::version(output)?,
    }
    Ok(ExitCode::SUCCESS)
}
