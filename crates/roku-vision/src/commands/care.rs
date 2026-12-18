//! Handlers for `completions`, `version`, and `reap`.

use std::fmt::Write as _;
use std::io;

use clap::CommandFactory as _;
use clap_complete::{Shell, generate};
use rv_engine::{Notice, NoticeCode, ReapView, Result};
use serde::Serialize;

use crate::cli::{Cli, ReapArgs};
use crate::context::Context;
use crate::output::{self, Output, Render};
use crate::prompt;

/// Generate a shell completion script and write it to stdout.
pub(crate) fn completions(shell: Shell) {
    let mut cmd = Cli::command();
    generate(shell, &mut cmd, "roku-vision", &mut io::stdout());
}

/// Print the program version and window feature status.
pub(crate) fn version(output: &Output) -> Result<()> {
    let info = VersionView {
        name: "roku-vision",
        version: env!("CARGO_PKG_VERSION"),
        gui: cfg!(feature = "gui"),
    };
    output.result(&info)
}

/// List active runs of this user and stop them after approval or `--yes`.
pub(crate) async fn reap(ctx: &Context, args: ReapArgs, output: &Output) -> Result<()> {
    let account = ctx.account(output)?;
    let mut view = account.reap_list().await?;
    if view.runs.is_empty() {
        return output.result(&view);
    }

    if args.yes {
        view = account.reap_stop(view, args.allow_protected).await?;
        emit_reap_notices(&view, output);
        return output.result(&view);
    }

    if !output.is_json() && prompt::is_interactive() {
        let mut list_text = String::new();
        output::render_reap_list(&view, &mut list_text);
        output.raw(list_text.as_bytes())?;
        let question = format!("Stop {} runs? [y/N] ", view.runs.len());
        if prompt::confirm(&question)? {
            view = account.reap_stop(view, args.allow_protected).await?;
            emit_reap_notices(&view, output);
            let mut stop_text = String::new();
            output::render_reap_stopped(&view.stopped, &mut stop_text);
            output.raw(stop_text.as_bytes())?;
        }
        return Ok(());
    }

    view.notices.push(Notice {
        code: NoticeCode::ReapNeedsApproval,
        message: String::from("pass --yes to stop the runs"),
    });
    emit_reap_notices(&view, output);
    output.result(&view)
}

fn emit_reap_notices(view: &ReapView, output: &Output) {
    output.notices(&view.notices);
    for outcome in &view.stopped {
        output.notices(&outcome.notices);
    }
}

#[derive(Serialize)]
struct VersionView {
    name: &'static str,
    version: &'static str,
    gui: bool,
}

impl Render for VersionView {
    fn render(&self, out: &mut String) {
        let state = if self.gui { "on" } else { "off" };
        let _ = writeln!(
            out,
            "{} {} (window feature: {state})",
            self.name, self.version
        );
    }
}
