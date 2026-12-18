//! Tool input types with strict JSON deserialization and schemas.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use rv_api::{AreaField, StillForm, StillQuery, StopField};
use rv_engine::{DeviceKind, Error, ErrorKind, LogSource, MIN_STILL_WIDTH, StillFormat};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::DEFAULT_STILL_WIDTH;

/// Maximum permitted still width in pixels.
pub(crate) const MAX_STILL_WIDTH: u32 = 1920;

/// Minimum wait timeout in milliseconds.
pub(crate) const MIN_WAIT_TIMEOUT_MS: u64 = 1;

/// Maximum wait timeout in milliseconds.
pub(crate) const MAX_WAIT_TIMEOUT_MS: u64 = 600_000;

/// Default wait timeout in milliseconds.
pub(crate) const DEFAULT_WAIT_TIMEOUT_MS: u64 = 10_000;

fn default_true() -> bool {
    true
}

fn default_logs_limit() -> usize {
    200
}

fn default_open_timeout_secs() -> u64 {
    240
}

/// Empty input object for a tool that takes no argument.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EmptyParams {}

/// Hardware type of an RCE device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DeviceTypeParam {
    /// A TV device (`tv`).
    Tv,
    /// A set-top box (`stb`).
    Stb,
}

impl From<DeviceTypeParam> for DeviceKind {
    fn from(value: DeviceTypeParam) -> Self {
        match value {
            DeviceTypeParam::Tv => Self::Tv,
            DeviceTypeParam::Stb => Self::Stb,
        }
    }
}

/// Input parameters for `firmware_list`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FirmwareListParams {
    /// Optional device type filter (`tv` or `stb`). Omit for all device types.
    #[serde(rename = "type")]
    pub(crate) kind: Option<DeviceTypeParam>,
}

/// Input parameters for `device_create`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeviceCreateParams {
    /// The name of the new device.
    pub(crate) name: String,
    /// The hardware type (`tv` or `stb`).
    #[serde(rename = "type")]
    pub(crate) kind: DeviceTypeParam,
    /// Optional note text for the device.
    pub(crate) note: Option<String>,
}

/// Input parameters for `device_update`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeviceUpdateParams {
    /// The device ID or name.
    pub(crate) device: String,
    /// New device name.
    pub(crate) name: Option<String>,
    /// New note text for the device. Do not combine with `clear_note: true`.
    pub(crate) note: Option<String>,
    /// Set to `true` to clear the device note. Default is `false`.
    #[serde(default)]
    pub(crate) clear_note: bool,
}

/// Input parameters for `device_start`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeviceStartParams {
    /// The device ID or name.
    pub(crate) device: String,
    /// Snapshot name, ID, or `live`. Omit for the live snapshot.
    pub(crate) snapshot: Option<String>,
    /// Firmware ID, display name, or version family. Omit for the engine default.
    pub(crate) firmware: Option<String>,
    /// Maximum run time in minutes (1 to 1440). Omit for the config default.
    pub(crate) max_runtime_minutes: Option<u32>,
    /// Set to `true` to permit a start from the base snapshot. Default is `false`.
    #[serde(default)]
    pub(crate) allow_base: bool,
    /// Set to `true` to permit a start of a protected device. Default is `false`.
    #[serde(default)]
    pub(crate) allow_protected: bool,
    /// Seconds to wait until the device reaches `running` (0 to 600). Default is 0 (no wait).
    #[serde(default)]
    pub(crate) wait_secs: u32,
}

/// Input parameters for `device_stop`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeviceStopParams {
    /// The device ID or name.
    pub(crate) device: String,
    /// Expected active run ID. Refuse the stop when a different run is active.
    pub(crate) run_id: Option<i64>,
    /// Set to `true` to permit a stop of a foreign run. Default is `false`.
    #[serde(default)]
    pub(crate) force: bool,
    /// Set to `true` to permit a stop of a protected device. Default is `false`.
    #[serde(default)]
    pub(crate) allow_protected: bool,
    /// Set to `true` to wait for `shutdown` and final cost. Default is `true`.
    #[serde(default = "default_true")]
    pub(crate) wait: bool,
}

/// Input parameters for `runs_list`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunsListParams {
    /// The device ID or name.
    pub(crate) device: String,
    /// Maximum number of runs to return (1 to 100).
    pub(crate) limit: Option<usize>,
}

/// Input parameters for `snapshots_list`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SnapshotsListParams {
    /// The device ID or name.
    pub(crate) device: String,
}

/// Input parameters for `snapshot_create`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SnapshotCreateParams {
    /// The device ID or name.
    pub(crate) device: String,
    /// The name of the new snapshot.
    pub(crate) name: String,
    /// Optional note text for the snapshot.
    pub(crate) note: Option<String>,
}

/// Input parameters for `snapshot_update`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SnapshotUpdateParams {
    /// The device ID or name.
    pub(crate) device: String,
    /// The snapshot ID or name.
    pub(crate) snapshot: String,
    /// The new snapshot name.
    pub(crate) name: String,
}

/// Input parameters for `snapshot_delete`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SnapshotDeleteParams {
    /// The device ID or name.
    pub(crate) device: String,
    /// The snapshot ID or name.
    pub(crate) snapshot: String,
}

/// Optional device target for a session tool with no other parameter.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SessionDeviceParams {
    /// Optional device ID or name. Omit when one session host runs.
    pub(crate) device: Option<String>,
}

/// Input parameters for `session_open`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SessionOpenParams {
    /// The device ID or name.
    pub(crate) device: String,
    /// Snapshot name, ID, or `live`. Omit for the live snapshot.
    pub(crate) snapshot: Option<String>,
    /// Firmware ID, display name, or version family. Omit for the engine default.
    pub(crate) firmware: Option<String>,
    /// Maximum run time in minutes (1 to 1440). Omit for the config default.
    pub(crate) max_runtime_minutes: Option<u32>,
    /// Set to `true` to permit a start from the base snapshot. Default is `false`.
    #[serde(default)]
    pub(crate) allow_base: bool,
    /// Set to `true` to use a run started by a different user. Default is `false`.
    #[serde(default)]
    pub(crate) allow_foreign: bool,
    /// Set to `true` to permit a start of a protected device. Default is `false`.
    #[serde(default)]
    pub(crate) allow_protected: bool,
    /// Set to `true` to attach to an active device without a start request. Default is `false`.
    #[serde(default)]
    pub(crate) attach_only: bool,
    /// Set to `true` to keep the run active when the host ends. Default is `false`.
    #[serde(default)]
    pub(crate) keep_running: bool,
    /// Set to `true` to start `open` with a window instead of `serve`. Default is `false`.
    #[serde(default)]
    pub(crate) show_window: bool,
    /// Set to `true` to start with no video stream and no stills. Default is `false`.
    #[serde(default)]
    pub(crate) no_video: bool,
    /// Time limit in seconds until the session is ready (10 to 900). Default is 240.
    #[serde(default = "default_open_timeout_secs")]
    pub(crate) timeout_secs: u64,
}

/// Stop policy for `session_close`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CloseStopParam {
    /// Apply the ownership and `keep_running` rules of the session.
    #[default]
    Default,
    /// Leave the device active after the session closes.
    Keep,
    /// Stop the device when the session closes.
    Stop,
}

impl From<CloseStopParam> for StopField {
    fn from(value: CloseStopParam) -> Self {
        match value {
            CloseStopParam::Default => Self::Default,
            CloseStopParam::Keep => Self::Keep,
            CloseStopParam::Stop => Self::Stop,
        }
    }
}

/// Input parameters for `session_close`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SessionCloseParams {
    /// Optional device ID or name. Omit when one session host runs.
    pub(crate) device: Option<String>,
    /// Stop policy (`default`, `keep`, or `stop`). Default is `default`.
    #[serde(default)]
    pub(crate) stop: CloseStopParam,
    /// Set to `true` to permit a stop of a foreign run. Valid only with `stop: "stop"`.
    #[serde(default)]
    pub(crate) force: bool,
}

/// Image format for a still.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StillFormatParam {
    /// JPEG image (`jpeg`). Default.
    #[default]
    Jpeg,
    /// Lossless PNG image (`png`).
    Png,
}

impl From<StillFormatParam> for StillFormat {
    fn from(value: StillFormatParam) -> Self {
        match value {
            StillFormatParam::Jpeg => Self::Jpeg,
            StillFormatParam::Png => Self::Png,
        }
    }
}

/// Shared still options extracted from tool parameter structs.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct StillParams {
    pub(crate) width: Option<u32>,
    pub(crate) full_size: bool,
    pub(crate) format: StillFormatParam,
    pub(crate) full_frame: bool,
}

impl StillParams {
    /// Validate and convert these options into a [`StillQuery`].
    pub(crate) fn into_query(self) -> rv_engine::Result<StillQuery> {
        if self.full_size && self.width.is_some() {
            return Err(Error::new(
                ErrorKind::Usage,
                "do not give width with full_size: true",
            ));
        }
        let width = if self.full_size {
            None
        } else {
            let target = self.width.unwrap_or(DEFAULT_STILL_WIDTH);
            if !(MIN_STILL_WIDTH..=MAX_STILL_WIDTH).contains(&target) {
                return Err(Error::new(
                    ErrorKind::Usage,
                    format!("width must be between {MIN_STILL_WIDTH} and {MAX_STILL_WIDTH}"),
                ));
            }
            Some(target)
        };
        let area = if self.full_frame {
            AreaField::Full
        } else {
            AreaField::Active
        };
        Ok(StillQuery {
            format: Some(self.format.into()),
            quality: None,
            width,
            area: Some(area),
            form: Some(StillForm::Json),
        })
    }
}

/// Input parameters for `screenshot`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScreenshotParams {
    /// Optional device ID or name. Omit when one session host runs.
    pub(crate) device: Option<String>,
    /// Target still width in pixels (16 to 1920). Default is 960.
    pub(crate) width: Option<u32>,
    /// Set to `true` for the full active area width (do not combine with `width`). Default is `false`.
    #[serde(default)]
    pub(crate) full_size: bool,
    /// Image format (`jpeg` or `png`). Default is `jpeg`.
    #[serde(default)]
    pub(crate) format: StillFormatParam,
    /// Set to `true` for the full 1920 x 1080 frame instead of the active area. Default is `false`.
    #[serde(default)]
    pub(crate) full_frame: bool,
}

impl ScreenshotParams {
    pub(crate) fn still_params(&self) -> StillParams {
        StillParams {
            width: self.width,
            full_size: self.full_size,
            format: self.format,
            full_frame: self.full_frame,
        }
    }
}

/// Input parameters for `wait_stable`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WaitStableParams {
    /// Optional device ID or name. Omit when one session host runs.
    pub(crate) device: Option<String>,
    /// Required quiet duration in milliseconds. Default is 1000.
    pub(crate) quiet_ms: Option<u64>,
    /// Maximum changed luma fraction from 0 to 1. Default is 0.008.
    pub(crate) threshold: Option<f64>,
    /// Time limit in milliseconds (1 to 600000). Default is 10000.
    pub(crate) timeout_ms: Option<u64>,
    /// Set to `true` to capture a still after the wait. Default is `false`.
    #[serde(default)]
    pub(crate) still: bool,
    /// Target still width in pixels (16 to 1920). Default is 960.
    pub(crate) width: Option<u32>,
    /// Set to `true` for the full active area width (do not combine with `width`). Default is `false`.
    #[serde(default)]
    pub(crate) full_size: bool,
    /// Image format (`jpeg` or `png`). Default is `jpeg`.
    #[serde(default)]
    pub(crate) format: StillFormatParam,
    /// Set to `true` for the full 1920 x 1080 frame instead of the active area. Default is `false`.
    #[serde(default)]
    pub(crate) full_frame: bool,
}

impl WaitStableParams {
    pub(crate) fn still_params(&self) -> StillParams {
        StillParams {
            width: self.width,
            full_size: self.full_size,
            format: self.format,
            full_frame: self.full_frame,
        }
    }
}

/// Input parameters for `press`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PressParams {
    /// Optional device ID or name. Omit when one session host runs.
    pub(crate) device: Option<String>,
    /// Remote key names to press in order (1 to 50 keys).
    pub(crate) keys: Vec<String>,
    /// Delay between key presses in milliseconds (0 to 60000). Default is 0.
    #[serde(default)]
    pub(crate) delay_ms: u64,
    /// Set to `true` to wait for a stable picture and capture a still after the press. Default is `false`.
    #[serde(default)]
    pub(crate) still: bool,
    /// Required quiet duration in milliseconds when `still` is `true`. Default is 1000.
    pub(crate) quiet_ms: Option<u64>,
    /// Wait time limit in milliseconds (1 to 600000) when `still` is `true`. Default is 10000.
    pub(crate) timeout_ms: Option<u64>,
    /// Target still width in pixels (16 to 1920) when `still` is `true`. Default is 960.
    pub(crate) width: Option<u32>,
    /// Set to `true` for the full active area width when `still` is `true`. Default is `false`.
    #[serde(default)]
    pub(crate) full_size: bool,
    /// Image format (`jpeg` or `png`) when `still` is `true`. Default is `jpeg`.
    #[serde(default)]
    pub(crate) format: StillFormatParam,
    /// Set to `true` for the full 1920 x 1080 frame when `still` is `true`. Default is `false`.
    #[serde(default)]
    pub(crate) full_frame: bool,
}

impl PressParams {
    pub(crate) fn still_params(&self) -> StillParams {
        StillParams {
            width: self.width,
            full_size: self.full_size,
            format: self.format,
            full_frame: self.full_frame,
        }
    }
}

/// Input parameters for `type_text`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TypeTextParams {
    /// Optional device ID or name. Omit when one session host runs.
    pub(crate) device: Option<String>,
    /// Literal text to send to the device (1 to 1000 characters).
    pub(crate) text: String,
    /// Delay between key presses in milliseconds (0 to 60000). Default is 0.
    #[serde(default)]
    pub(crate) delay_ms: u64,
    /// Set to `true` to wait for a stable picture and capture a still after the text. Default is `false`.
    #[serde(default)]
    pub(crate) still: bool,
    /// Required quiet duration in milliseconds when `still` is `true`. Default is 1000.
    pub(crate) quiet_ms: Option<u64>,
    /// Wait time limit in milliseconds (1 to 600000) when `still` is `true`. Default is 10000.
    pub(crate) timeout_ms: Option<u64>,
    /// Target still width in pixels (16 to 1920) when `still` is `true`. Default is 960.
    pub(crate) width: Option<u32>,
    /// Set to `true` for the full active area width when `still` is `true`. Default is `false`.
    #[serde(default)]
    pub(crate) full_size: bool,
    /// Image format (`jpeg` or `png`) when `still` is `true`. Default is `jpeg`.
    #[serde(default)]
    pub(crate) format: StillFormatParam,
    /// Set to `true` for the full 1920 x 1080 frame when `still` is `true`. Default is `false`.
    #[serde(default)]
    pub(crate) full_frame: bool,
}

impl TypeTextParams {
    pub(crate) fn still_params(&self) -> StillParams {
        StillParams {
            width: self.width,
            full_size: self.full_size,
            format: self.format,
            full_frame: self.full_frame,
        }
    }
}

impl fmt::Debug for TypeTextParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TypeTextParams")
            .field("device", &self.device)
            .field("text", &"<redacted>")
            .field("delay_ms", &self.delay_ms)
            .field("still", &self.still)
            .finish()
    }
}

/// Input parameters for `app_launch`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppLaunchParams {
    /// Optional device ID or name. Omit when one session host runs.
    pub(crate) device: Option<String>,
    /// The app ID to launch (for example `dev`).
    pub(crate) app: String,
    /// Optional launch parameters as a map of string keys to string values.
    #[serde(default)]
    pub(crate) params: BTreeMap<String, String>,
}

/// Input parameters for `ecp_query`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EcpQueryParams {
    /// Optional device ID or name. Omit when one session host runs.
    pub(crate) device: Option<String>,
    /// The ECP GET path (for example `query/device-info`).
    pub(crate) path: String,
}

/// Action for `sideload`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SideloadActionParam {
    /// Install a ZIP channel archive from `archive_path`.
    Install,
    /// Delete the installed sideloaded channel.
    Delete,
}

/// Input parameters for `sideload`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SideloadParams {
    /// Optional device ID or name. Omit when one session host runs.
    pub(crate) device: Option<String>,
    /// Sideload action (`install` or `delete`).
    pub(crate) action: SideloadActionParam,
    /// Path to the ZIP channel archive. Necessary for `install`; not permitted for `delete`.
    pub(crate) archive_path: Option<PathBuf>,
}

/// Log source name for `logs_read`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LogSourceParam {
    /// The firmware log (`firmware`).
    Firmware,
    /// The BrightScript console (`brightscript`).
    Brightscript,
    /// The SceneGraph console (`scenegraph`).
    Scenegraph,
    /// The screensaver console (`screensaver`).
    Screensaver,
}

impl From<LogSourceParam> for LogSource {
    fn from(value: LogSourceParam) -> Self {
        match value {
            LogSourceParam::Firmware => Self::Firmware,
            LogSourceParam::Brightscript => Self::Brightscript,
            LogSourceParam::Scenegraph => Self::Scenegraph,
            LogSourceParam::Screensaver => Self::Screensaver,
        }
    }
}

/// Input parameters for `logs_read`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LogsReadParams {
    /// Optional device ID or name. Omit when one session host runs.
    pub(crate) device: Option<String>,
    /// Log source (`firmware`, `brightscript`, `scenegraph`, or `screensaver`).
    pub(crate) source: LogSourceParam,
    /// Return lines strictly after this cursor. Omit to start from 0.
    pub(crate) after: Option<u64>,
    /// Maximum number of log lines to return (1 to 10000). Default is 200.
    #[serde(default = "default_logs_limit")]
    pub(crate) limit: usize,
}

#[cfg(test)]
mod tests {
    use rv_api::{AreaField, StillForm};
    use rv_engine::{ErrorKind, StillFormat};

    use super::{StillFormatParam, StillParams};

    #[test]
    fn still_params_default_query() {
        let query = StillParams::default().into_query().expect("default query");
        assert_eq!(query.format, Some(StillFormat::Jpeg));
        assert_eq!(query.quality, None);
        assert_eq!(query.width, Some(960));
        assert_eq!(query.area, Some(AreaField::Active));
        assert_eq!(query.form, Some(StillForm::Json));
    }

    #[test]
    fn still_params_custom_and_validation() {
        let full = StillParams {
            width: None,
            full_size: true,
            format: StillFormatParam::Png,
            full_frame: true,
        }
        .into_query()
        .expect("full query");
        assert_eq!(full.format, Some(StillFormat::Png));
        assert_eq!(full.width, None);
        assert_eq!(full.area, Some(AreaField::Full));

        let resized = StillParams {
            width: Some(640),
            ..StillParams::default()
        }
        .into_query()
        .expect("resized query");
        assert_eq!(resized.width, Some(640));

        let conflict = StillParams {
            width: Some(640),
            full_size: true,
            ..StillParams::default()
        }
        .into_query()
        .expect_err("width with full_size must fail");
        assert_eq!(conflict.kind(), ErrorKind::Usage);

        let too_small = StillParams {
            width: Some(8),
            ..StillParams::default()
        }
        .into_query()
        .expect_err("width 8 must fail");
        assert_eq!(too_small.kind(), ErrorKind::Usage);

        let too_large = StillParams {
            width: Some(1921),
            ..StillParams::default()
        }
        .into_query()
        .expect_err("width 1921 must fail");
        assert_eq!(too_large.kind(), ErrorKind::Usage);
    }
}
