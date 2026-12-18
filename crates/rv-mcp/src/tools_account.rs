//! Account MCP tools that call `rv_engine::Account` in the MCP process.

use std::time::{Duration, SystemTime};

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{ErrorData, tool, tool_router};
use rv_engine::{
    DeviceView, Error, ErrorKind, FirmwareView, MeView, NewDevice, RunView, SnapshotView,
    StartOptions, StopOptions, UsageRequest, UsageScope, UsageStep, UsageView,
};
use serde::Serialize;

use crate::params::{
    DeviceCreateParams, DeviceStartParams, DeviceStopParams, DeviceUpdateParams, EmptyParams,
    FirmwareListParams, RunsListParams, SnapshotCreateParams, SnapshotDeleteParams,
    SnapshotUpdateParams, SnapshotsListParams,
};
use crate::result::{tool_outcome, usage_error};
use crate::server::McpServer;

const USAGE_DAYS: u32 = 30;
const MIN_MAX_RUNTIME_MINUTES: u32 = 1;
const MAX_MAX_RUNTIME_MINUTES: u32 = 1440;
const MAX_WAIT_SECS: u32 = 600;
const MIN_RUNS_LIMIT: usize = 1;
const MAX_RUNS_LIMIT: usize = 100;

#[derive(Serialize)]
struct AccountInfoOutput {
    me: MeView,
    usage: UsageView,
}

#[derive(Serialize)]
struct DevicesListOutput {
    devices: Vec<DeviceView>,
}

#[derive(Serialize)]
struct RunsListOutput {
    runs: Vec<RunView>,
}

#[derive(Serialize)]
struct SnapshotsListOutput {
    snapshots: Vec<SnapshotView>,
}

#[derive(Serialize)]
struct FirmwareListOutput {
    firmware: Vec<FirmwareView>,
}

#[tool_router(vis = "pub(crate)")]
impl McpServer {
    #[tool(
        name = "account_info",
        title = "Account info",
        description = "Read the authenticated RCE user, organisation, trial status, and 30-day usage.",
        annotations(
            title = "Account info",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn account_info(
        &self,
        Parameters(_params): Parameters<EmptyParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let outcome = self
            .account()
            .run(|account| async move {
                let me = account.me().await?;
                let usage = account
                    .usage(UsageRequest {
                        scope: UsageScope::User,
                        days: USAGE_DAYS,
                        step: UsageStep::Day,
                        now: SystemTime::now(),
                    })
                    .await?;
                Ok(AccountInfoOutput { me, usage })
            })
            .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "devices_list",
        title = "List devices",
        description = "List the RCE devices of the account.",
        annotations(
            title = "List devices",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn devices_list(
        &self,
        Parameters(_params): Parameters<EmptyParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let outcome = self
            .account()
            .run(|account| async move {
                let devices = account.devices().await?;
                Ok(DevicesListOutput { devices })
            })
            .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "device_create",
        title = "Create device",
        description = "Create a new virtual RCE device.",
        annotations(
            title = "Create device",
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn device_create(
        &self,
        Parameters(params): Parameters<DeviceCreateParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let request = NewDevice {
            name: params.name,
            kind: params.kind.into(),
            note: params.note,
        };
        let outcome = self
            .account()
            .run(|account| async move { account.create_device(request).await })
            .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "device_update",
        title = "Update device",
        description = "Rename an RCE device or change its note.",
        annotations(
            title = "Update device",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn device_update(
        &self,
        Parameters(params): Parameters<DeviceUpdateParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if params.name.is_none() && params.note.is_none() && !params.clear_note {
            return usage_error("give name, note, or clear_note");
        }
        if params.note.is_some() && params.clear_note {
            return usage_error("do not give note with clear_note: true");
        }
        let outcome = self
            .account()
            .run(|account| async move {
                let mut target = params.device;
                let mut view = None;
                if let Some(name) = params.name {
                    let renamed = account.rename_device(&target, &name).await?;
                    target = renamed.id.to_string();
                    view = Some(renamed);
                }
                if let Some(note) = params.note {
                    view = Some(account.set_device_note(&target, Some(&note)).await?);
                } else if params.clear_note {
                    view = Some(account.set_device_note(&target, None).await?);
                }
                view.ok_or_else(|| Error::new(ErrorKind::Usage, "give name, note, or clear_note"))
            })
            .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "device_start",
        title = "Start device",
        description = "Start an RCE device from a snapshot.",
        annotations(
            title = "Start device",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn device_start(
        &self,
        Parameters(params): Parameters<DeviceStartParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let max_runtime = if let Some(minutes) = params.max_runtime_minutes {
            if !(MIN_MAX_RUNTIME_MINUTES..=MAX_MAX_RUNTIME_MINUTES).contains(&minutes) {
                return usage_error(format!(
                    "max_runtime_minutes must be between {MIN_MAX_RUNTIME_MINUTES} and {MAX_MAX_RUNTIME_MINUTES}"
                ));
            }
            Some(Duration::from_secs(u64::from(minutes) * 60))
        } else {
            None
        };
        if params.wait_secs > MAX_WAIT_SECS {
            return usage_error(format!("wait_secs must be between 0 and {MAX_WAIT_SECS}"));
        }
        let wait = (params.wait_secs > 0).then(|| Duration::from_secs(u64::from(params.wait_secs)));
        let options = StartOptions {
            snapshot: params.snapshot,
            firmware: params.firmware,
            max_runtime,
            allow_base: params.allow_base,
            allow_protected: params.allow_protected,
            wait,
        };
        let device = params.device;
        let outcome = self
            .account()
            .run(|account| async move { account.start_device(&device, options).await })
            .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "device_stop",
        title = "Stop device",
        description = "Stop an active RCE device run.",
        annotations(
            title = "Stop device",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn device_stop(
        &self,
        Parameters(params): Parameters<DeviceStopParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let options = StopOptions {
            expected_run: params.run_id,
            force: params.force,
            allow_protected: params.allow_protected,
            wait: params.wait,
        };
        let device = params.device;
        let outcome = self
            .account()
            .run(|account| async move { account.stop_device(&device, options).await })
            .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "runs_list",
        title = "List runs",
        description = "List the runs of an RCE device, newest first.",
        annotations(
            title = "List runs",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn runs_list(
        &self,
        Parameters(params): Parameters<RunsListParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if let Some(limit) = params.limit
            && !(MIN_RUNS_LIMIT..=MAX_RUNS_LIMIT).contains(&limit)
        {
            return usage_error(format!(
                "limit must be between {MIN_RUNS_LIMIT} and {MAX_RUNS_LIMIT}"
            ));
        }
        let device = params.device;
        let limit = params.limit;
        let outcome = self
            .account()
            .run(|account| async move {
                let runs = account.runs(&device, limit).await?;
                Ok(RunsListOutput { runs })
            })
            .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "snapshots_list",
        title = "List snapshots",
        description = "List the snapshots of an RCE device.",
        annotations(
            title = "List snapshots",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn snapshots_list(
        &self,
        Parameters(params): Parameters<SnapshotsListParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let device = params.device;
        let outcome = self
            .account()
            .run(|account| async move {
                let snapshots = account.snapshots(&device).await?;
                Ok(SnapshotsListOutput { snapshots })
            })
            .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "snapshot_create",
        title = "Create snapshot",
        description = "Create a named snapshot for an RCE device.",
        annotations(
            title = "Create snapshot",
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn snapshot_create(
        &self,
        Parameters(params): Parameters<SnapshotCreateParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let outcome = self
            .account()
            .run(|account| async move {
                account
                    .create_snapshot(&params.device, &params.name, params.note.as_deref())
                    .await
            })
            .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "snapshot_update",
        title = "Update snapshot",
        description = "Rename a snapshot of an RCE device.",
        annotations(
            title = "Update snapshot",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn snapshot_update(
        &self,
        Parameters(params): Parameters<SnapshotUpdateParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let outcome = self
            .account()
            .run(|account| async move {
                account
                    .rename_snapshot(&params.device, &params.snapshot, &params.name)
                    .await
            })
            .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "snapshot_delete",
        title = "Delete snapshot",
        description = "Delete a snapshot of an RCE device.",
        annotations(
            title = "Delete snapshot",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn snapshot_delete(
        &self,
        Parameters(params): Parameters<SnapshotDeleteParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let outcome = self
            .account()
            .run(|account| async move {
                account
                    .delete_snapshot(&params.device, &params.snapshot)
                    .await
            })
            .await;
        tool_outcome(outcome)
    }

    #[tool(
        name = "firmware_list",
        title = "List firmware",
        description = "List available RCE firmware versions, with an optional device type filter.",
        annotations(
            title = "List firmware",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn firmware_list(
        &self,
        Parameters(params): Parameters<FirmwareListParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let kind = params.kind.map(Into::into);
        let outcome = self
            .account()
            .run(|account| async move {
                let firmware = account.firmware(kind).await?;
                Ok(FirmwareListOutput { firmware })
            })
            .await;
        tool_outcome(outcome)
    }
}
