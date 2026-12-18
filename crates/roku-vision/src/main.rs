//! The Roku Vision desktop and shell program.
#![forbid(unsafe_code)]

mod cli;
mod commands;
mod context;
mod host;
mod launch_args;
mod output;
mod prompt;

#[cfg(not(feature = "gui"))]
use std::io::{self, Write as _};
use std::process::ExitCode;

#[cfg(not(feature = "gui"))]
use clap::CommandFactory as _;
use clap::Parser as _;
use rv_engine::{Error, ErrorKind, Result};

use cli::{Cli, Command};
use context::Context;
use output::Output;

fn main() -> ExitCode {
    let cli = Cli::parse_from(launch_args::args());
    let output = Output::new(cli.global.json);
    rv_engine::install_crypto_provider();

    let result = match cli.command {
        #[cfg(feature = "gui")]
        None => commands::open::run(cli.global, commands::open::OpenArgs::default(), &output)
            .map(|()| ExitCode::SUCCESS),
        #[cfg(not(feature = "gui"))]
        None => {
            let mut cmd = Cli::command();
            let _ = cmd.write_help(&mut io::stderr());
            let _ = writeln!(io::stderr());
            return ExitCode::from(2);
        }
        #[cfg(feature = "gui")]
        Some(Command::Open(args)) => {
            commands::open::run(cli.global, args, &output).map(|()| ExitCode::SUCCESS)
        }
        Some(Command::Completions { shell }) => {
            commands::care::completions(shell);
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Version) => commands::care::version(&output).map(|()| ExitCode::SUCCESS),
        Some(Command::Doctor) => commands::doctor::run(&output).map(|()| ExitCode::SUCCESS),
        Some(Command::Screenshot(args)) if args.clip.is_some() => {
            commands::screenshot::run_clip(args, &output).map(|()| ExitCode::SUCCESS)
        }
        Some(async_command) => run_async(cli.global, async_command, &output),
    };

    match result {
        Ok(code) => code,
        Err(err) => {
            output.error(&err);
            ExitCode::from(err.kind().exit_code())
        }
    }
}

fn run_async(global: cli::GlobalArgs, command: Command, output: &Output) -> Result<ExitCode> {
    let mut builder = if matches!(command, Command::Serve(_) | Command::Mcp(_)) {
        let mut b = tokio::runtime::Builder::new_multi_thread();
        b.worker_threads(2);
        b
    } else {
        tokio::runtime::Builder::new_current_thread()
    };
    let runtime = builder.enable_all().build().map_err(|err| {
        Error::new(
            ErrorKind::Failed,
            format!("cannot start the async runtime: {err}"),
        )
    })?;
    runtime.block_on(async {
        let ctx = Context::load(global, output)?;
        commands::dispatch(&ctx, command, output).await
    })
}
