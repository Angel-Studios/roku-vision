//! Account, firmware, device, run, and snapshot route handlers.

use std::time::{Duration, SystemTime};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use rv_engine::{
    DeletedSnapshot, DeviceView, Error, ErrorKind, FirmwareView, MeView, NewDevice, RunView,
    SnapshotView, StartOptions, StartOutcome, StopOptions, StopOutcome, UsageRequest, UsageScope,
    UsageStep, UsageView,
};

use crate::error::{ApiError, ApiJson, ApiQuery};
use crate::server::ApiState;
use crate::types::{
    DevicePatch, FirmwareQuery, NewDeviceRequest, NewSnapshotRequest, RunsQuery, SnapshotPatch,
    StartRequest, StopRequest, UsageQuery,
};

const DEFAULT_USAGE_DAYS: u32 = 30;

pub(crate) async fn me(State(state): State<ApiState>) -> Result<Json<MeView>, ApiError> {
    Ok(Json(state.account.me().await?))
}

pub(crate) async fn usage(
    State(state): State<ApiState>,
    ApiQuery(query): ApiQuery<UsageQuery>,
) -> Result<Json<UsageView>, ApiError> {
    let request = UsageRequest {
        scope: query.scope.map_or(UsageScope::User, Into::into),
        days: query.days.unwrap_or(DEFAULT_USAGE_DAYS),
        step: query.interval.map_or(UsageStep::Day, Into::into),
        now: SystemTime::now(),
    };
    Ok(Json(state.account.usage(request).await?))
}

pub(crate) async fn firmware(
    State(state): State<ApiState>,
    ApiQuery(query): ApiQuery<FirmwareQuery>,
) -> Result<Json<Vec<FirmwareView>>, ApiError> {
    Ok(Json(
        state.account.firmware(query.kind.map(Into::into)).await?,
    ))
}

pub(crate) async fn list_devices(
    State(state): State<ApiState>,
) -> Result<Json<Vec<DeviceView>>, ApiError> {
    Ok(Json(state.account.devices().await?))
}

pub(crate) async fn create_device(
    State(state): State<ApiState>,
    ApiJson(req): ApiJson<NewDeviceRequest>,
) -> Result<(StatusCode, Json<DeviceView>), ApiError> {
    let view = state
        .account
        .create_device(NewDevice {
            name: req.name,
            kind: req.kind.into(),
            note: req.note,
        })
        .await?;
    Ok((StatusCode::CREATED, Json(view)))
}

pub(crate) async fn get_device(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<DeviceView>, ApiError> {
    Ok(Json(state.account.device(&id).await?))
}

pub(crate) async fn patch_device(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    ApiJson(patch): ApiJson<DevicePatch>,
) -> Result<Json<DeviceView>, ApiError> {
    if patch.name.is_none() && patch.note.is_none() {
        return Err(ApiError(Error::new(ErrorKind::Usage, "give name or note")));
    }
    let mut current = None;
    if let Some(name) = patch.name {
        current = Some(state.account.rename_device(&id, &name).await?);
    }
    if let Some(note) = patch.note {
        let target = current.as_ref().map_or(id, |view| view.id.to_string());
        current = Some(
            state
                .account
                .set_device_note(&target, note.as_deref())
                .await?,
        );
    }
    Ok(Json(current.expect("patch has name or note")))
}

pub(crate) async fn start_device(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<StartRequest>,
) -> Result<Json<StartOutcome>, ApiError> {
    let options = StartOptions {
        snapshot: req.snapshot,
        firmware: req.firmware,
        max_runtime: req.max_runtime_secs.map(Duration::from_secs),
        allow_base: req.allow_base,
        allow_protected: req.allow_protected,
        wait: req
            .wait_secs
            .filter(|&secs| secs > 0)
            .map(Duration::from_secs),
    };
    Ok(Json(state.account.start_device(&id, options).await?))
}

pub(crate) async fn stop_device(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<StopRequest>,
) -> Result<Json<StopOutcome>, ApiError> {
    let options = StopOptions {
        expected_run: req.run_id,
        force: req.force,
        allow_protected: req.allow_protected,
        wait: req.wait,
    };
    Ok(Json(state.account.stop_device(&id, options).await?))
}

pub(crate) async fn list_runs(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    ApiQuery(query): ApiQuery<RunsQuery>,
) -> Result<Json<Vec<RunView>>, ApiError> {
    Ok(Json(state.account.runs(&id, query.limit).await?))
}

pub(crate) async fn list_snapshots(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<SnapshotView>>, ApiError> {
    Ok(Json(state.account.snapshots(&id).await?))
}

pub(crate) async fn create_snapshot(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<NewSnapshotRequest>,
) -> Result<(StatusCode, Json<SnapshotView>), ApiError> {
    let view = state
        .account
        .create_snapshot(&id, &req.name, req.note.as_deref())
        .await?;
    Ok((StatusCode::CREATED, Json(view)))
}

pub(crate) async fn rename_snapshot(
    State(state): State<ApiState>,
    Path((id, snapshot)): Path<(String, String)>,
    ApiJson(patch): ApiJson<SnapshotPatch>,
) -> Result<Json<SnapshotView>, ApiError> {
    Ok(Json(
        state
            .account
            .rename_snapshot(&id, &snapshot, &patch.name)
            .await?,
    ))
}

pub(crate) async fn delete_snapshot(
    State(state): State<ApiState>,
    Path((id, snapshot)): Path<(String, String)>,
) -> Result<Json<DeletedSnapshot>, ApiError> {
    Ok(Json(state.account.delete_snapshot(&id, &snapshot).await?))
}
