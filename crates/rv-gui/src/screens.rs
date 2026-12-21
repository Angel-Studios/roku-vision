//! Screen choices, device table rows, start dialog data, and form checks.

use std::time::Duration;

use rv_engine::time::{format_span, parse_span};
use rv_engine::{
    DeviceKind, DeviceState, DeviceView, FirmwareView, NewDevice, RunClassView, Secret,
    SnapshotView, StartOptions,
};

/// The steps that tell the user how to get a personal access token.
pub const TOKEN_STEPS: &str = "\
1. Open the RCE web UI in a browser and sign in.\n\
2. Open the page for personal access tokens in the settings of your account.\n\
3. Make a new token. Copy it.\n\
4. Paste the token in the field below, then click \"Check and save\".";

/// Parse numbered lines from [`TOKEN_STEPS`] into `(number, text)` pairs.
pub fn token_step_lines() -> Vec<(&'static str, &'static str)> {
    TOKEN_STEPS
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.split_once(". ")
        })
        .collect()
}

/// Count of devices in each state for the devices header.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DeviceSummary {
    /// Total number of devices.
    pub total: usize,
    /// Count of devices in the `running` state.
    pub running: usize,
    /// Count of devices in the `pending` state.
    pub pending: usize,
    /// Count of devices in the `shutdown` state.
    pub shutdown: usize,
    /// Count of devices in another state.
    pub other: usize,
}

/// Count devices in each state from live `devices` rows.
pub fn device_summary(devices: &[DeviceView]) -> DeviceSummary {
    let mut summary = DeviceSummary {
        total: devices.len(),
        ..DeviceSummary::default()
    };
    for device in devices {
        match device.status {
            DeviceState::Running => summary.running += 1,
            DeviceState::Pending => summary.pending += 1,
            DeviceState::Shutdown => summary.shutdown += 1,
            DeviceState::Other => summary.other += 1,
        }
    }
    summary
}

/// Active screen of the Devices window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// Token setup screen.
    Token,
    /// Device list screen.
    Devices,
}

/// Select the first screen of the Devices window.
///
/// No token selects [`Screen::Token`]. A token selects [`Screen::Devices`]. Each device
/// opens in its own device window.
pub fn first_screen(has_token: bool) -> Screen {
    if has_token {
        Screen::Devices
    } else {
        Screen::Token
    }
}

/// Action available on a row of the device table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowAction {
    /// Open the start dialog for a `shutdown` device.
    Start,
    /// Attach directly to a run of this user.
    Attach,
    /// Ask the approval question before an attach to a foreign run.
    AttachWithApproval,
    /// Bring the device window of this device to the front.
    Show,
    /// Show no action button for this device state.
    None,
}

/// One row in the table on the devices screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRow {
    /// The numeric device ID.
    pub id: i64,
    /// The device name.
    pub name: String,
    /// The device type text.
    pub device_type: String,
    /// The lowercase device state name.
    pub status: String,
    /// The firmware display name, or `-`.
    pub firmware: String,
    /// The active run summary text, or `-`.
    pub run: String,
    /// The action available for this row.
    pub action: RowAction,
}

/// Build the table rows for `devices` in the same order.
///
/// A device in `open_ids` has a device window, and its row action is [`RowAction::Show`].
pub fn device_rows(devices: &[DeviceView], open_ids: &[i64]) -> Vec<DeviceRow> {
    devices
        .iter()
        .map(|device| device_row(device, open_ids.contains(&device.id)))
        .collect()
}

fn device_row(device: &DeviceView, has_window: bool) -> DeviceRow {
    let status = device_state_name(device.status).to_owned();
    let firmware = device
        .firmware
        .as_deref()
        .filter(|text| !text.is_empty())
        .unwrap_or("-")
        .to_owned();
    let (run, action) = match (device.status, device.run.as_ref()) {
        (DeviceState::Shutdown, _) => (String::from("-"), RowAction::Start),
        (DeviceState::Pending | DeviceState::Running, Some(active)) => match active.class {
            RunClassView::Owned => (
                format!("run {} (yours, this program)", active.run_id),
                RowAction::Attach,
            ),
            RunClassView::User => (format!("run {} (yours)", active.run_id), RowAction::Attach),
            RunClassView::Foreign => (
                format!("run {} (another user)", active.run_id),
                RowAction::AttachWithApproval,
            ),
        },
        (DeviceState::Pending | DeviceState::Running, None) => {
            (String::from("starting"), RowAction::None)
        }
        (DeviceState::Other, _) => (String::from("-"), RowAction::None),
    };
    let action = if has_window { RowAction::Show } else { action };

    DeviceRow {
        id: device.id,
        name: device.name.clone(),
        device_type: device.device_type.clone(),
        status,
        firmware,
        run,
        action,
    }
}

fn device_state_name(state: DeviceState) -> &'static str {
    match state {
        DeviceState::Shutdown => "shutdown",
        DeviceState::Pending => "pending",
        DeviceState::Running => "running",
        DeviceState::Other => "other",
    }
}

/// Return `true` when `device` has a foreign run and `allow_foreign` is `false`.
pub fn needs_approval(device: &DeviceView, allow_foreign: bool) -> bool {
    if allow_foreign {
        return false;
    }
    matches!(device.status, DeviceState::Pending | DeviceState::Running)
        && device
            .run
            .as_ref()
            .is_some_and(|run| run.class == RunClassView::Foreign)
}

/// Format the approval question for an attach to a foreign run on `device`.
pub fn approval_question(device: &DeviceView) -> String {
    match device.run.as_ref() {
        Some(run) => format!(
            "Run {} on '{}' belongs to another user. Attach to it? The window does not stop this run when it closes.",
            run.run_id, device.name
        ),
        None => format!(
            "The run on '{}' belongs to another user. Attach to it? The window does not stop this run when it closes.",
            device.name
        ),
    }
}

/// One snapshot option in the start dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotChoice {
    /// The snapshot ID, or `None` for the live snapshot.
    pub id: Option<i64>,
    /// The label shown in the snapshot list.
    pub label: String,
    /// The firmware ID of this snapshot, when known.
    pub firmware_id: Option<String>,
}

/// One firmware option in the start dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareChoice {
    /// The firmware ID, or `None` for the firmware of the snapshot.
    pub id: Option<String>,
    /// The label shown in the firmware list.
    pub label: String,
}

/// Snapshot and firmware lists for the start dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartChoices {
    /// The live snapshot first, then each non-base snapshot in list order.
    pub snapshots: Vec<SnapshotChoice>,
    /// The snapshot firmware entry first, then each firmware of the device type.
    pub firmware: Vec<FirmwareChoice>,
}

/// Build the snapshot and firmware lists for the start dialog.
///
/// The live snapshot comes first (`id: None`, label `"Last state (live)"`), then each
/// snapshot that is neither `live` nor `base`, in list order. The firmware list starts
/// with `"Firmware of the snapshot"` (`id: None`), then each firmware of `device_type`.
pub fn start_choices(
    snapshots: &[SnapshotView],
    firmware: &[FirmwareView],
    device_type: &str,
) -> StartChoices {
    let live_firmware_id = snapshots
        .iter()
        .find(|snapshot| snapshot.live)
        .and_then(|snapshot| snapshot.firmware_id.clone());

    let mut snapshot_choices = Vec::with_capacity(snapshots.len() + 1);
    snapshot_choices.push(SnapshotChoice {
        id: None,
        label: String::from("Last state (live)"),
        firmware_id: live_firmware_id,
    });
    for snapshot in snapshots {
        if snapshot.live || snapshot.base {
            continue;
        }
        let label = snapshot
            .name
            .as_deref()
            .filter(|name| !name.is_empty())
            .map_or_else(|| format!("snapshot {}", snapshot.id), str::to_owned);
        snapshot_choices.push(SnapshotChoice {
            id: Some(snapshot.id),
            label,
            firmware_id: snapshot.firmware_id.clone(),
        });
    }

    let mut firmware_choices = Vec::with_capacity(firmware.len() + 1);
    firmware_choices.push(FirmwareChoice {
        id: None,
        label: String::from("Firmware of the snapshot"),
    });
    for item in firmware {
        if !item.device_type.eq_ignore_ascii_case(device_type) {
            continue;
        }
        let label = item
            .name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or(&item.id)
            .to_owned();
        firmware_choices.push(FirmwareChoice {
            id: Some(item.id.clone()),
            label,
        });
    }

    StartChoices {
        snapshots: snapshot_choices,
        firmware: firmware_choices,
    }
}

/// Editable fields of the start dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartForm {
    /// Index into [`StartChoices::snapshots`].
    pub snapshot: usize,
    /// Index into [`StartChoices::firmware`].
    pub firmware: usize,
    /// Maximum run time text, for example `60m` or `1h`.
    pub max_runtime: String,
}

/// Build the default start dialog form with index `0` for both lists.
pub fn start_form(default_max_runtime: Duration) -> StartForm {
    StartForm {
        snapshot: 0,
        firmware: 0,
        max_runtime: format_span(default_max_runtime),
    }
}

/// Validate `form` against `choices` and return [`StartOptions`].
///
/// This function copies `allow_protected` from `defaults`, sets `allow_base` to `false`,
/// and sets `wait` to `None`. A bad run time returns the error text of `parse_span`.
pub fn start_options(
    form: &StartForm,
    choices: &StartChoices,
    defaults: &StartOptions,
) -> Result<StartOptions, String> {
    let snapshot = choices
        .snapshots
        .get(form.snapshot)
        .ok_or_else(|| String::from("Select a snapshot first."))?;
    let firmware = choices
        .firmware
        .get(form.firmware)
        .ok_or_else(|| String::from("Select a firmware first."))?;
    let max_runtime =
        parse_span(form.max_runtime.trim()).map_err(|err| err.message().to_owned())?;

    Ok(StartOptions {
        snapshot: snapshot.id.map(|id| id.to_string()),
        firmware: firmware.id.clone(),
        max_runtime: Some(max_runtime),
        allow_base: false,
        allow_protected: defaults.allow_protected,
        wait: None,
    })
}

/// Trim `raw` and wrap it in a [`Secret`].
///
/// An empty text gives the error `"Paste the token first."`.
pub fn token_text(raw: &str) -> Result<Secret, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(String::from("Paste the token first."));
    }
    Ok(Secret::new(trimmed))
}

/// Validate a new device name and type (`"stb"` or `"tv"`).
pub fn new_device_request(name: &str, kind: &str) -> Result<NewDevice, String> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return Err(String::from("Enter a device name first."));
    }

    let trimmed_kind = kind.trim();
    let device_kind = if trimmed_kind.eq_ignore_ascii_case("stb") {
        DeviceKind::Stb
    } else if trimmed_kind.eq_ignore_ascii_case("tv") {
        DeviceKind::Tv
    } else {
        return Err(String::from("The device type must be stb or tv."));
    };

    Ok(NewDevice {
        name: trimmed_name.to_owned(),
        kind: device_kind,
        note: None,
    })
}

#[cfg(test)]
mod tests {
    use rv_engine::DeviceRunView;

    use super::*;

    fn device(
        id: i64,
        name: &str,
        status: DeviceState,
        firmware: Option<&str>,
        run: Option<DeviceRunView>,
    ) -> DeviceView {
        DeviceView {
            id,
            name: name.to_owned(),
            device_type: String::from("stb"),
            status,
            firmware: firmware.map(str::to_owned),
            firmware_id: None,
            last_snapshot_id: None,
            last_snapshot_name: None,
            note: None,
            serial_number: None,
            run,
        }
    }

    fn active_run(run_id: i64, class: RunClassView) -> DeviceRunView {
        DeviceRunView {
            run_id,
            class,
            creator_id: String::from("user-1"),
            started_at: None,
            running_at: None,
            max_runtime_secs: 3_600,
            snapshot_id: 10,
            snapshot_name: Some(String::from("dev-mode")),
            firmware_id: Some(String::from("fw-1")),
        }
    }

    fn snapshot(
        id: i64,
        name: Option<&str>,
        base: bool,
        live: bool,
        firmware_id: Option<&str>,
    ) -> SnapshotView {
        SnapshotView {
            id,
            name: name.map(str::to_owned),
            base,
            live,
            ready: Some(true),
            created_at: String::from("2026-12-17T00:00:00Z"),
            note: None,
            parent_id: None,
            firmware: None,
            firmware_id: firmware_id.map(str::to_owned),
        }
    }

    fn firmware(id: &str, name: Option<&str>, device_type: &str) -> FirmwareView {
        FirmwareView {
            id: id.to_owned(),
            name: name.map(str::to_owned),
            device_type: device_type.to_owned(),
        }
    }

    #[test]
    fn first_screen_values() {
        assert_eq!(first_screen(false), Screen::Token);
        assert_eq!(first_screen(true), Screen::Devices);
    }

    #[test]
    fn device_rows_show_for_open_window() {
        let devices = vec![
            device(1, "off-box", DeviceState::Shutdown, None, None),
            device(
                2,
                "owned-box",
                DeviceState::Running,
                None,
                Some(active_run(11, RunClassView::Owned)),
            ),
        ];
        let rows = device_rows(&devices, &[2]);
        assert_eq!(rows[0].action, RowAction::Start);
        assert_eq!(rows[1].action, RowAction::Show);
        assert_eq!(rows[1].run, "run 11 (yours, this program)");
    }

    #[test]
    fn device_rows_each_case() {
        let devices = vec![
            device(1, "off-box", DeviceState::Shutdown, Some("16.1.4"), None),
            device(
                2,
                "owned-box",
                DeviceState::Running,
                None,
                Some(active_run(11, RunClassView::Owned)),
            ),
            device(
                3,
                "user-box",
                DeviceState::Pending,
                Some("16.1.4"),
                Some(active_run(12, RunClassView::User)),
            ),
            device(
                4,
                "foreign-box",
                DeviceState::Running,
                Some("16.1.4"),
                Some(active_run(13, RunClassView::Foreign)),
            ),
            device(5, "starting-box", DeviceState::Pending, None, None),
            device(6, "unknown-box", DeviceState::Other, Some("15.0"), None),
        ];

        let rows = device_rows(&devices, &[]);
        assert_eq!(
            rows,
            vec![
                DeviceRow {
                    id: 1,
                    name: String::from("off-box"),
                    device_type: String::from("stb"),
                    status: String::from("shutdown"),
                    firmware: String::from("16.1.4"),
                    run: String::from("-"),
                    action: RowAction::Start,
                },
                DeviceRow {
                    id: 2,
                    name: String::from("owned-box"),
                    device_type: String::from("stb"),
                    status: String::from("running"),
                    firmware: String::from("-"),
                    run: String::from("run 11 (yours, this program)"),
                    action: RowAction::Attach,
                },
                DeviceRow {
                    id: 3,
                    name: String::from("user-box"),
                    device_type: String::from("stb"),
                    status: String::from("pending"),
                    firmware: String::from("16.1.4"),
                    run: String::from("run 12 (yours)"),
                    action: RowAction::Attach,
                },
                DeviceRow {
                    id: 4,
                    name: String::from("foreign-box"),
                    device_type: String::from("stb"),
                    status: String::from("running"),
                    firmware: String::from("16.1.4"),
                    run: String::from("run 13 (another user)"),
                    action: RowAction::AttachWithApproval,
                },
                DeviceRow {
                    id: 5,
                    name: String::from("starting-box"),
                    device_type: String::from("stb"),
                    status: String::from("pending"),
                    firmware: String::from("-"),
                    run: String::from("starting"),
                    action: RowAction::None,
                },
                DeviceRow {
                    id: 6,
                    name: String::from("unknown-box"),
                    device_type: String::from("stb"),
                    status: String::from("other"),
                    firmware: String::from("15.0"),
                    run: String::from("-"),
                    action: RowAction::None,
                },
            ]
        );
    }

    #[test]
    fn approval_only_for_foreign_without_option() {
        let foreign = device(
            1,
            "shared",
            DeviceState::Running,
            None,
            Some(active_run(99, RunClassView::Foreign)),
        );
        let owned = device(
            2,
            "mine",
            DeviceState::Running,
            None,
            Some(active_run(100, RunClassView::Owned)),
        );
        let user = device(
            3,
            "mine-web",
            DeviceState::Pending,
            None,
            Some(active_run(101, RunClassView::User)),
        );
        let off = device(4, "off", DeviceState::Shutdown, None, None);

        assert!(needs_approval(&foreign, false));
        assert!(!needs_approval(&foreign, true));
        assert!(!needs_approval(&owned, false));
        assert!(!needs_approval(&user, false));
        assert!(!needs_approval(&off, false));
    }

    #[test]
    fn approval_question_text() {
        let foreign = device(
            1,
            "qa-box",
            DeviceState::Running,
            None,
            Some(active_run(77, RunClassView::Foreign)),
        );
        assert_eq!(
            approval_question(&foreign),
            "Run 77 on 'qa-box' belongs to another user. Attach to it? The window does not stop this run when it closes."
        );
    }

    #[test]
    fn start_choices_live_first_no_base() {
        let snapshots = vec![
            snapshot(1, Some("base"), true, false, Some("fw-base")),
            snapshot(2, Some("dev-mode"), false, false, Some("fw-dev")),
            snapshot(3, Some("live"), false, true, Some("fw-live")),
            snapshot(4, None, false, false, None),
        ];

        let choices = start_choices(&snapshots, &[], "stb");
        assert_eq!(
            choices.snapshots,
            vec![
                SnapshotChoice {
                    id: None,
                    label: String::from("Last state (live)"),
                    firmware_id: Some(String::from("fw-live")),
                },
                SnapshotChoice {
                    id: Some(2),
                    label: String::from("dev-mode"),
                    firmware_id: Some(String::from("fw-dev")),
                },
                SnapshotChoice {
                    id: Some(4),
                    label: String::from("snapshot 4"),
                    firmware_id: None,
                },
            ]
        );
    }

    #[test]
    fn start_choices_firmware_of_type() {
        let list = vec![
            firmware("fw-stb-1", Some("16.1.4"), "stb"),
            firmware("fw-tv-1", Some("16.1.4 TV"), "tv"),
            firmware("fw-stb-2", None, "stb"),
        ];

        let choices = start_choices(&[], &list, "stb");
        assert_eq!(
            choices.firmware,
            vec![
                FirmwareChoice {
                    id: None,
                    label: String::from("Firmware of the snapshot"),
                },
                FirmwareChoice {
                    id: Some(String::from("fw-stb-1")),
                    label: String::from("16.1.4"),
                },
                FirmwareChoice {
                    id: Some(String::from("fw-stb-2")),
                    label: String::from("fw-stb-2"),
                },
            ]
        );
    }

    #[test]
    fn start_options_defaults() {
        let choices = start_choices(&[], &[], "stb");
        let default_form = start_form(Duration::from_secs(3_600));
        assert_eq!(default_form.snapshot, 0);
        assert_eq!(default_form.firmware, 0);
        assert_eq!(default_form.max_runtime, "1h");

        let form = StartForm {
            snapshot: 0,
            firmware: 0,
            max_runtime: String::from("60m"),
        };
        let defaults = StartOptions {
            allow_base: true,
            allow_protected: false,
            wait: Some(Duration::from_secs(30)),
            ..StartOptions::default()
        };
        let options = start_options(&form, &choices, &defaults).expect("valid defaults");
        assert_eq!(
            options,
            StartOptions {
                snapshot: None,
                firmware: None,
                max_runtime: Some(Duration::from_secs(3_600)),
                allow_base: false,
                allow_protected: false,
                wait: None,
            }
        );
    }

    #[test]
    fn start_options_selected_values() {
        let snapshots = vec![snapshot(10, Some("dev-mode"), false, false, Some("fw-1"))];
        let fw = vec![firmware("fw-2", Some("16.2.0"), "stb")];
        let choices = start_choices(&snapshots, &fw, "stb");
        let form = StartForm {
            snapshot: 1,
            firmware: 1,
            max_runtime: String::from("30m"),
        };
        let defaults = StartOptions {
            allow_base: true,
            allow_protected: true,
            wait: Some(Duration::from_secs(10)),
            ..StartOptions::default()
        };

        let options = start_options(&form, &choices, &defaults).expect("valid selection");
        assert_eq!(
            options,
            StartOptions {
                snapshot: Some(String::from("10")),
                firmware: Some(String::from("fw-2")),
                max_runtime: Some(Duration::from_secs(1_800)),
                allow_base: false,
                allow_protected: true,
                wait: None,
            }
        );
    }

    #[test]
    fn start_options_bad_runtime() {
        let choices = start_choices(&[], &[], "stb");
        let form = StartForm {
            snapshot: 0,
            firmware: 0,
            max_runtime: String::from("abc"),
        };
        let expected = parse_span("abc")
            .expect_err("bad span")
            .message()
            .to_owned();
        assert_eq!(
            start_options(&form, &choices, &StartOptions::default()),
            Err(expected)
        );
    }

    #[test]
    fn token_text_trims_and_refuses_empty() {
        assert_eq!(
            token_text("  sample-token \n").expect("token").expose(),
            "sample-token"
        );
        assert_eq!(token_text("").expect_err("empty"), "Paste the token first.");
        assert_eq!(
            token_text("   \t\n").expect_err("whitespace"),
            "Paste the token first."
        );
        assert!(TOKEN_STEPS.contains("1. Open the RCE web UI in a browser and sign in."));
        assert!(
            TOKEN_STEPS
                .contains("4. Paste the token in the field below, then click \"Check and save\".")
        );
        assert_eq!(
            token_step_lines(),
            vec![
                ("1", "Open the RCE web UI in a browser and sign in."),
                (
                    "2",
                    "Open the page for personal access tokens in the settings of your account.",
                ),
                ("3", "Make a new token. Copy it."),
                (
                    "4",
                    "Paste the token in the field below, then click \"Check and save\".",
                ),
            ]
        );
    }

    #[test]
    fn device_summary_counts_each_state() {
        assert_eq!(device_summary(&[]), DeviceSummary::default());

        let devices = vec![
            device(1, "off-box", DeviceState::Shutdown, Some("16.1.4"), None),
            device(
                2,
                "owned-box",
                DeviceState::Running,
                None,
                Some(active_run(11, RunClassView::Owned)),
            ),
            device(
                3,
                "user-box",
                DeviceState::Pending,
                Some("16.1.4"),
                Some(active_run(12, RunClassView::User)),
            ),
            device(
                4,
                "foreign-box",
                DeviceState::Running,
                Some("16.1.4"),
                Some(active_run(13, RunClassView::Foreign)),
            ),
            device(5, "other-box", DeviceState::Other, None, None),
        ];
        assert_eq!(
            device_summary(&devices),
            DeviceSummary {
                total: 5,
                running: 2,
                pending: 1,
                shutdown: 1,
                other: 1,
            }
        );
    }

    #[test]
    fn new_device_request_values() {
        assert_eq!(
            new_device_request("my-box", "stb"),
            Ok(NewDevice {
                name: String::from("my-box"),
                kind: DeviceKind::Stb,
                note: None,
            })
        );
        assert_eq!(
            new_device_request("  my-tv  ", "tv"),
            Ok(NewDevice {
                name: String::from("my-tv"),
                kind: DeviceKind::Tv,
                note: None,
            })
        );
        assert!(new_device_request("", "stb").is_err());
        assert!(new_device_request("   ", "tv").is_err());
        assert!(new_device_request("my-box", "box").is_err());
    }
}
