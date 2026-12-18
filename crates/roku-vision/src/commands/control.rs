//! Handlers for `key`, `text`, `app`, and `ecp` commands.

use std::fs;
use std::io::{self, Read as _};

use rv_engine::{EcpView, Error, ErrorKind, Result};

use crate::cli::{AppCommand, EcpCommand, KeyCommand, TextArgs};
use crate::context::Context;
use crate::output::Output;

/// Run a `key` subcommand.
pub(crate) async fn key(ctx: &Context, command: KeyCommand, output: &Output) -> Result<()> {
    match command {
        KeyCommand::Press {
            keys,
            delay,
            target,
        } => {
            let outcome = if let Some(client) = ctx.host(&target, output).await? {
                client.press(&keys, delay).await?
            } else {
                let control = ctx.control(&target, output).await?;
                control.press(&keys, delay).await?
            };
            output.result(&outcome)
        }
        KeyCommand::Down { key, target } => {
            let outcome = if let Some(client) = ctx.host(&target, output).await? {
                client.key_down(&key).await?
            } else {
                let control = ctx.control(&target, output).await?;
                control.key_down(&key).await?
            };
            output.result(&outcome)
        }
        KeyCommand::Up { key, target } => {
            let outcome = if let Some(client) = ctx.host(&target, output).await? {
                client.key_up(&key).await?
            } else {
                let control = ctx.control(&target, output).await?;
                control.key_up(&key).await?
            };
            output.result(&outcome)
        }
    }
}

/// Run the `text` command.
pub(crate) async fn text(ctx: &Context, args: TextArgs, output: &Output) -> Result<()> {
    let value = if args.stdin {
        read_stdin_text()?
    } else {
        args.text.unwrap_or_default()
    };
    let outcome = if let Some(client) = ctx.host(&args.target, output).await? {
        client.text(&value, args.delay).await?
    } else {
        let control = ctx.control(&args.target, output).await?;
        control.text(&value, args.delay).await?
    };
    output.result(&outcome)
}

/// Run an `app` subcommand.
pub(crate) async fn app(ctx: &Context, command: AppCommand, output: &Output) -> Result<()> {
    match command {
        AppCommand::List { target } => {
            let apps = if let Some(client) = ctx.host(&target, output).await? {
                client.apps().await?
            } else {
                let control = ctx.control(&target, output).await?;
                control.apps().await?
            };
            output.result(&apps)
        }
        AppCommand::Active { target } => {
            let active = if let Some(client) = ctx.host(&target, output).await? {
                client.active_app().await?
            } else {
                let control = ctx.control(&target, output).await?;
                control.active_app().await?
            };
            output.result(&active)
        }
        AppCommand::Launch {
            app,
            params,
            target,
        } => {
            let outcome = if let Some(client) = ctx.host(&target, output).await? {
                client.launch(&app, &params).await?
            } else {
                let control = ctx.control(&target, output).await?;
                control.launch(&app, &params).await?
            };
            output.result(&outcome)
        }
    }
}

/// Run an `ecp` subcommand.
pub(crate) async fn ecp(ctx: &Context, command: EcpCommand, output: &Output) -> Result<()> {
    match command {
        EcpCommand::Get { path, target } => {
            let view = if let Some(client) = ctx.host(&target, output).await? {
                client.ecp_get(&path).await?
            } else {
                let control = ctx.control(&target, output).await?;
                control.ecp_get(&path).await?
            };
            emit_ecp(&view, output)
        }
        EcpCommand::Post {
            path,
            body_file,
            target,
        } => {
            let body = match body_file {
                Some(file) => Some(fs::read(&file).map_err(|err| {
                    Error::new(
                        ErrorKind::Usage,
                        format!("cannot read the body file '{}': {err}", file.display()),
                    )
                })?),
                None => None,
            };
            let view = if let Some(client) = ctx.host(&target, output).await? {
                client.ecp_post(&path, body).await?
            } else {
                let control = ctx.control(&target, output).await?;
                control.ecp_post(&path, body).await?
            };
            emit_ecp(&view, output)
        }
    }
}

fn emit_ecp(view: &EcpView, output: &Output) -> Result<()> {
    if output.is_json() {
        output.result(view)
    } else {
        output.raw(view.body.as_bytes())
    }
}

fn read_stdin_text() -> Result<String> {
    let mut buf = String::new();
    io::stdin().read_to_string(&mut buf).map_err(|err| {
        Error::new(
            ErrorKind::Usage,
            format!("cannot read UTF-8 text from stdin: {err}"),
        )
    })?;
    if let Some(stripped) = buf.strip_suffix("\r\n") {
        Ok(stripped.to_owned())
    } else if let Some(stripped) = buf.strip_suffix('\n') {
        Ok(stripped.to_owned())
    } else {
        Ok(buf)
    }
}
