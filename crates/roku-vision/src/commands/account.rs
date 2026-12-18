//! Handlers for `me`, `usage`, and `firmware list`.

use std::time::SystemTime;

use rv_engine::{DeviceKind, Result, UsageRequest, UsageScope, UsageStep};

use crate::cli::{FirmwareCommand, UsageArgs};
use crate::context::Context;
use crate::output::Output;

/// Run `me`.
pub(crate) async fn me(ctx: &Context, output: &Output) -> Result<()> {
    let account = ctx.account(output)?;
    let view = account.me().await?;
    output.result(&view)
}

/// Run `usage`.
pub(crate) async fn usage(ctx: &Context, args: UsageArgs, output: &Output) -> Result<()> {
    let account = ctx.account(output)?;
    let scope = if args.org {
        UsageScope::Organisation
    } else {
        UsageScope::User
    };
    let view = account
        .usage(UsageRequest {
            scope,
            days: args.days,
            step: UsageStep::from(args.interval),
            now: SystemTime::now(),
        })
        .await?;
    output.result(&view)
}

/// Run `firmware list`.
pub(crate) async fn firmware(
    ctx: &Context,
    command: FirmwareCommand,
    output: &Output,
) -> Result<()> {
    let account = ctx.account(output)?;
    match command {
        FirmwareCommand::List { kind } => {
            let list = account.firmware(kind.map(DeviceKind::from)).await?;
            output.result(&list)
        }
    }
}
