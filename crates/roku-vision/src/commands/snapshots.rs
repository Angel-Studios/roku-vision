//! Handlers for `snapshots` subcommands.

use rv_engine::Result;

use crate::cli::SnapshotsCommand;
use crate::context::Context;
use crate::output::Output;

/// Run a `snapshots` subcommand.
pub(crate) async fn run(ctx: &Context, command: SnapshotsCommand, output: &Output) -> Result<()> {
    let account = ctx.account(output)?;
    match command {
        SnapshotsCommand::List { device } => {
            let snapshots = account.snapshots(&device).await?;
            output.result(&snapshots)
        }
        SnapshotsCommand::Create { device, name, note } => {
            let view = account
                .create_snapshot(&device, &name, note.as_deref())
                .await?;
            output.result(&view)
        }
        SnapshotsCommand::Rename {
            device,
            snapshot,
            name,
        } => {
            let view = account.rename_snapshot(&device, &snapshot, &name).await?;
            output.result(&view)
        }
        SnapshotsCommand::Delete { device, snapshot } => {
            let outcome = account.delete_snapshot(&device, &snapshot).await?;
            output.result(&outcome)
        }
        SnapshotsCommand::Wait {
            device,
            snapshot,
            timeout,
        } => {
            let view = account.wait_snapshot(&device, &snapshot, timeout).await?;
            output.result(&view)
        }
    }
}
