//! Handlers for `auth login`, `auth logout`, and `auth status`.

use std::time::SystemTime;

use rv_engine::Result;
use rv_engine::auth::{self, check_token};

use crate::cli::AuthCommand;
use crate::context::Context;
use crate::output::{LoginOutput, Output};
use crate::prompt::read_token;

/// Run an `auth` subcommand.
pub(crate) async fn run(ctx: &Context, command: AuthCommand, output: &Output) -> Result<()> {
    let now = SystemTime::now();
    match command {
        AuthCommand::Login => {
            let token = read_token(ctx.token_file.as_deref())?;
            if let Some(notice) = check_token(&token, now)? {
                output.notice(&notice);
            }
            let store = ctx.token_store();
            let options = ctx.config.account_options();
            let status = auth::login(token, store.as_ref(), &options, now).await?;
            output.result(&LoginOutput(status))
        }
        AuthCommand::Status => {
            let resolved = ctx.resolve_token()?;
            if let Some(notice) = check_token(&resolved.token, now)? {
                output.notice(&notice);
            }
            let options = ctx.config.account_options();
            let status = auth::status(resolved, &options, now).await?;
            output.result(&status)
        }
        AuthCommand::Logout => {
            let store = ctx.token_store();
            let outcome = auth::logout(store.as_ref(), &ctx.config.profile)?;
            output.result(&outcome)
        }
    }
}
