//! Handlers for `sideload` subcommands.

use std::env;
use std::path::Path;

use rv_engine::control::{DEV_PASSWORD_ENV, DevPasswordInputs, read_archive, resolve_dev_password};
use rv_engine::{Result, Secret};

use crate::cli::SideloadCommand;
use crate::context::Context;
use crate::output::Output;

/// Run a `sideload` subcommand.
pub(crate) async fn run(ctx: &Context, command: SideloadCommand, output: &Output) -> Result<()> {
    match command {
        SideloadCommand::Install {
            zip,
            dev_password_file,
            target,
        } => {
            if let Some(client) = ctx.host(&target, output).await? {
                let password = load_optional_password(dev_password_file.as_deref())?;
                let archive = read_archive(&zip)?;
                let view = client.sideload_install(&archive, password.as_ref()).await?;
                return output.result(&view);
            }
            let password = load_password(dev_password_file.as_deref())?;
            let archive = read_archive(&zip)?;
            let control = ctx.control(&target, output).await?;
            let view = control.sideload_install(archive, &password).await?;
            output.result(&view)
        }
        SideloadCommand::Delete {
            dev_password_file,
            target,
        } => {
            if let Some(client) = ctx.host(&target, output).await? {
                let password = load_optional_password(dev_password_file.as_deref())?;
                let view = client.sideload_delete(password.as_ref()).await?;
                return output.result(&view);
            }
            let password = load_password(dev_password_file.as_deref())?;
            let control = ctx.control(&target, output).await?;
            let view = control.sideload_delete(&password).await?;
            output.result(&view)
        }
    }
}

fn load_password(file: Option<&Path>) -> Result<Secret> {
    let inputs = DevPasswordInputs {
        file,
        env: env::var(DEV_PASSWORD_ENV).ok(),
    };
    resolve_dev_password(&inputs)
}

fn load_optional_password(file: Option<&Path>) -> Result<Option<Secret>> {
    let env_pw = env::var(DEV_PASSWORD_ENV).ok();
    let has_source = file.is_some() || env_pw.as_deref().is_some_and(|value| !value.is_empty());
    if !has_source {
        return Ok(None);
    }
    let inputs = DevPasswordInputs { file, env: env_pw };
    resolve_dev_password(&inputs).map(Some)
}
