//! The `roku-vision mcp` subcommand that serves the MCP tools on stdio.

use std::env;
use std::ffi::OsString;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use clap::Args;
use rv_engine::auth::{TOKEN_ENV, TokenInputs, check_token, resolve_token};
use rv_engine::{
    Account, DEV_PASSWORD_ENV, DevPasswordInputs, Error, ErrorKind, Result, resolve_dev_password,
};
use rv_mcp::{AccountSource, HostLauncher, McpOptions, McpServer, serve_stdio};

use crate::cli::parse_duration;
use crate::context::Context;

/// Options for `roku-vision mcp`.
#[derive(Debug, Args)]
pub(crate) struct McpArgs {
    /// Path to a file that holds the developer password.
    #[arg(long, value_name = "PATH")]
    pub(crate) dev_password_file: Option<PathBuf>,
    /// Close a started session host after this idle duration (default `15m`).
    #[arg(
        long,
        value_name = "TIME",
        default_value = "15m",
        value_parser = parse_duration
    )]
    pub(crate) idle_stop: Duration,
}

fn make_absolute(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    let cwd = env::current_dir().map_err(|err| {
        Error::new(
            ErrorKind::Failed,
            format!("cannot read the current folder: {err}"),
        )
    })?;
    Ok(cwd.join(path))
}

/// Build the MCP server from `ctx` and `args` and serve it on stdio.
pub(crate) async fn run(ctx: &Context, args: McpArgs) -> Result<()> {
    let env_pw = env::var(DEV_PASSWORD_ENV).ok();
    let has_pw_source = args.dev_password_file.is_some()
        || env_pw
            .as_deref()
            .is_some_and(|value| !value.trim_end_matches(['\r', '\n']).is_empty());
    let dev_password = if has_pw_source {
        Some(resolve_dev_password(&DevPasswordInputs {
            file: args.dev_password_file.as_deref(),
            env: env_pw,
        })?)
    } else {
        None
    };

    let config = ctx.config.clone();
    let token_file = ctx.token_file.clone();
    let account: AccountSource = Arc::new(move || {
        let store = config.token_store();
        let inputs = TokenInputs {
            token_file: token_file.as_deref(),
            env_token: env::var(TOKEN_ENV).ok(),
        };
        let resolved = resolve_token(&inputs, store.as_ref(), &config.profile)?;
        if let Some(notice) = check_token(&resolved.token, SystemTime::now())? {
            let _ = writeln!(io::stderr(), "warning: {}", notice.message);
        }
        Account::new(resolved.token, config.account_options())
    });

    let program = env::current_exe().map_err(|err| {
        Error::new(
            ErrorKind::Failed,
            format!("cannot locate the roku-vision binary: {err}"),
        )
    })?;
    let mut global_args = vec![
        OsString::from("--profile"),
        OsString::from(&ctx.config.profile),
    ];
    if let Some(path) = ctx.token_file.as_deref() {
        let abs = make_absolute(path)?;
        global_args.push(OsString::from("--token-file"));
        global_args.push(abs.into_os_string());
    }
    let dev_password_file = match args.dev_password_file.as_deref() {
        Some(path) => Some(make_absolute(path)?),
        None => None,
    };

    let launcher = HostLauncher {
        program,
        global_args,
        dev_password_file,
        idle_stop: args.idle_stop,
        window_available: cfg!(feature = "gui"),
    };

    let options = McpOptions {
        profile: ctx.config.profile.clone(),
        state_dir: ctx.config.paths.state_dir.clone(),
        account,
        launcher,
        dev_password,
        default_max_runtime: ctx.config.default_max_runtime,
        version: String::from(env!("CARGO_PKG_VERSION")),
    };

    serve_stdio(McpServer::new(options)).await
}
