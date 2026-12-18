//! Handlers for `devices` subcommands.

use rv_engine::{DeviceKind, DeviceState, NewDevice, Result, StartOptions, StopOptions};

use crate::cli::DevicesCommand;
use crate::context::Context;
use crate::output::Output;

/// Run a `devices` subcommand.
pub(crate) async fn run(ctx: &Context, command: DevicesCommand, output: &Output) -> Result<()> {
    let account = ctx.account(output)?;
    match command {
        DevicesCommand::List => {
            let devices = account.devices().await?;
            output.result(&devices)
        }
        DevicesCommand::Show { device } => {
            let view = account.device(&device).await?;
            output.result(&view)
        }
        DevicesCommand::Create(args) => {
            let view = account
                .create_device(NewDevice {
                    name: args.name,
                    kind: DeviceKind::from(args.kind),
                    note: args.note,
                })
                .await?;
            output.result(&view)
        }
        DevicesCommand::Rename { device, name } => {
            let view = account.rename_device(&device, &name).await?;
            output.result(&view)
        }
        DevicesCommand::Note(args) => {
            let note = if args.clear {
                None
            } else {
                args.text.as_deref()
            };
            let view = account.set_device_note(&args.device, note).await?;
            output.result(&view)
        }
        DevicesCommand::Start(args) => {
            let outcome = account
                .start_device(
                    &args.device,
                    StartOptions {
                        snapshot: args.snapshot,
                        firmware: args.firmware,
                        max_runtime: args.max_runtime,
                        allow_base: args.allow_base,
                        allow_protected: args.allow_protected,
                        wait: args.wait.then_some(args.timeout),
                    },
                )
                .await?;
            output.notices(&outcome.notices);
            output.result(&outcome)
        }
        DevicesCommand::Stop(args) => {
            let outcome = account
                .stop_device(
                    &args.device,
                    StopOptions {
                        expected_run: args.run,
                        force: args.force,
                        allow_protected: args.allow_protected,
                        wait: args.wait,
                    },
                )
                .await?;
            output.notices(&outcome.notices);
            output.result(&outcome)
        }
        DevicesCommand::Wait(args) => {
            if args.ready {
                let view = account.wait_ready(&args.device, args.timeout).await?;
                output.result(&view)
            } else {
                let view = account
                    .wait_device(&args.device, DeviceState::from(args.status), args.timeout)
                    .await?;
                output.result(&view)
            }
        }
        DevicesCommand::Runs { device, limit } => {
            let runs = account.runs(&device, limit).await?;
            output.result(&runs)
        }
    }
}
