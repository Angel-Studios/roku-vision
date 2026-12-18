//! Text and JSON output helpers for `roku-vision`.

use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::time::Duration;

use rv_api::InstanceView;
use rv_engine::auth::TokenSource;
use rv_engine::time::format_span;
use rv_engine::{
    ActiveAppView, AppView, AuthStatus, CheckStatus, CloseOutcome, CloseReason, DeletedSnapshot,
    DeviceState, DeviceView, DoctorView, EcpView, Error, ErrorKind, ExpiryState, FirmwareView,
    IntervalView, KeyAction, KeysOutcome, LaunchOutcome, LogoutOutcome, MeView, Notice, ProbeView,
    ReadyView, ReapView, Result, RunClassView, RunView, ScreenshotView, SessionView,
    SideloadResult, SideloadView, SnapshotView, StartOutcome, StillFormat, StopOutcome,
    TextOutcome, TokenExpiryView, TurnChoice, UsageScope, UsageView, VideoState, WaitOutcome,
};
use serde::Serialize;

use crate::host::HostView;

/// Writer for structured JSON or aligned plain-text results.
pub(crate) struct Output {
    json: bool,
}

impl Output {
    /// Create an output formatter.
    pub(crate) fn new(json: bool) -> Self {
        Self { json }
    }

    /// Return `true` when JSON output mode is active.
    pub(crate) fn is_json(&self) -> bool {
        self.json
    }

    /// Write raw `bytes` to stdout with nothing added and flush stdout.
    pub(crate) fn raw(&self, bytes: &[u8]) -> Result<()> {
        let mut stdout = io::stdout();
        stdout
            .write_all(bytes)
            .and_then(|()| stdout.flush())
            .map_err(|err| Error::new(ErrorKind::Failed, format!("cannot write stdout: {err}")))
    }

    /// Write one text line followed by `\n` and flush stdout.
    pub(crate) fn text_line(&self, text: &str) -> Result<()> {
        let mut stdout = io::stdout();
        stdout
            .write_all(text.as_bytes())
            .and_then(|()| stdout.write_all(b"\n"))
            .and_then(|()| stdout.flush())
            .map_err(|err| Error::new(ErrorKind::Failed, format!("cannot write stdout: {err}")))
    }

    /// Write one compact JSON object followed by `\n` (JSON Lines) and flush stdout.
    pub(crate) fn line<T: Serialize>(&self, value: &T) -> Result<()> {
        let encoded = serde_json::to_string(value)
            .map_err(|err| Error::new(ErrorKind::Failed, format!("cannot encode JSON: {err}")))?;
        self.text_line(&encoded)
    }

    /// Write `value` as JSON or formatted text to stdout.
    pub(crate) fn result<T: Serialize + Render>(&self, value: &T) -> Result<()> {
        let text = if self.json {
            let encoded = serde_json::to_string(value).map_err(|err| {
                Error::new(ErrorKind::Failed, format!("cannot encode JSON: {err}"))
            })?;
            format!("{encoded}\n")
        } else {
            let mut buf = String::new();
            value.render(&mut buf);
            buf
        };
        io::stdout()
            .write_all(text.as_bytes())
            .map_err(|err| Error::new(ErrorKind::Failed, format!("cannot write stdout: {err}")))
    }

    /// Write formatted text of `value` to stderr (used when stdout carries raw image bytes).
    pub(crate) fn result_stderr<T: Render>(&self, value: &T) {
        let mut buf = String::new();
        value.render(&mut buf);
        let _ = io::stderr().write_all(buf.as_bytes());
    }

    /// Write one warning notice to stderr.
    pub(crate) fn notice(&self, notice: &Notice) {
        let _ = writeln!(io::stderr(), "warning: {}", notice.message);
    }

    /// Write each warning notice to stderr.
    pub(crate) fn notices(&self, notices: &[Notice]) {
        for notice in notices {
            self.notice(notice);
        }
    }

    /// Write an error to stderr, and also write the JSON error object when `--json` is set.
    pub(crate) fn error(&self, err: &Error) {
        let _ = writeln!(io::stderr(), "error: {err}");
        if self.json {
            let envelope = ErrorEnvelope {
                error: ErrorBody {
                    kind: err.kind().as_str(),
                    exit_code: err.kind().exit_code(),
                    message: err.message(),
                    api_code: err.api_code(),
                },
            };
            if let Ok(encoded) = serde_json::to_string(&envelope) {
                let _ = writeln!(io::stdout(), "{encoded}");
            }
        }
    }
}

#[derive(Serialize)]
struct ErrorEnvelope<'a> {
    error: ErrorBody<'a>,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    kind: &'static str,
    exit_code: u8,
    message: &'a str,
    api_code: Option<&'a str>,
}

/// Render a result as plain text for stdout.
pub(crate) trait Render {
    /// Append the text representation to `out`.
    fn render(&self, out: &mut String);
}

/// Wrapper for `auth login` output with its extra confirmation line.
#[derive(Serialize)]
#[serde(transparent)]
pub(crate) struct LoginOutput(pub(crate) AuthStatus);

impl Render for LoginOutput {
    fn render(&self, out: &mut String) {
        self.0.render(out);
        let _ = writeln!(out, "The token is stored for profile {}.", self.0.profile);
    }
}

impl Render for AuthStatus {
    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "profile: {}", self.profile);
        let _ = writeln!(out, "source: {}", token_source_label(self.source));
        let _ = writeln!(out, "user: {} ({})", self.user.username, self.user.id);
        let _ = writeln!(out, "organisation: {}", self.organisation.name);
        let _ = writeln!(out, "expiry: {}", format_expiry(&self.token));
    }
}

impl Render for LogoutOutcome {
    fn render(&self, out: &mut String) {
        if self.removed {
            let _ = writeln!(out, "Removed token for profile {}.", self.profile);
        } else {
            let _ = writeln!(out, "No token was stored for profile {}.", self.profile);
        }
    }
}

impl Render for MeView {
    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "user: {} ({})", self.user.username, self.user.id);
        if let Some(email) = &self.user.email {
            let _ = writeln!(out, "email: {email}");
        }
        let _ = writeln!(out, "organisation: {}", self.organisation.name);
        let _ = writeln!(out, "max_devices: {}", self.organisation.max_devices);
        let _ = writeln!(out, "max_snapshots: {}", self.organisation.max_snapshots);
        let _ = writeln!(
            out,
            "max_project_runtime_secs: {}",
            self.organisation.max_project_runtime_secs
        );
        if let Some(trial) = &self.trial {
            let _ = writeln!(out, "plan_status: {}", trial.plan_status);
            if let (Some(used), Some(limit)) = (trial.mins_used, trial.mins_limit) {
                let _ = writeln!(out, "trial_minutes: {used} / {limit}");
            }
        }
    }
}

impl Render for UsageView {
    fn render(&self, out: &mut String) {
        let scope = match self.scope {
            UsageScope::User => "user",
            UsageScope::Organisation => "organisation",
        };
        let _ = writeln!(out, "scope: {scope}");
        let _ = writeln!(out, "start: {}", self.start);
        let _ = writeln!(out, "end: {}", self.end);
        let _ = writeln!(out, "interval: {}", self.interval);
        let _ = writeln!(out, "total_minutes: {}", self.total_minutes);
        let _ = writeln!(out, "cost: {}", format_usd(self.cost_usd));
        if !self.buckets.is_empty() {
            let mut rows = Vec::with_capacity(self.buckets.len());
            for bucket in &self.buckets {
                rows.push(vec![
                    bucket.start.clone(),
                    bucket.stop.clone(),
                    bucket.minutes.to_string(),
                    bucket.user_email.clone().unwrap_or_else(|| "-".to_owned()),
                ]);
            }
            render_table(out, &["START", "STOP", "MINUTES", "USER"], &rows);
        }
    }
}

impl Render for Vec<FirmwareView> {
    fn render(&self, out: &mut String) {
        let rows: Vec<Vec<String>> = self
            .iter()
            .map(|fw| {
                vec![
                    fw.id.clone(),
                    fw.device_type.clone(),
                    fw.name.clone().unwrap_or_else(|| "-".to_owned()),
                ]
            })
            .collect();
        render_table(out, &["ID", "TYPE", "NAME"], &rows);
    }
}

impl Render for DeviceView {
    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "id: {}", self.id);
        let _ = writeln!(out, "name: {}", self.name);
        let _ = writeln!(out, "type: {}", self.device_type);
        let _ = writeln!(out, "status: {}", device_state_label(self.status));
        let _ = writeln!(out, "firmware: {}", self.firmware.as_deref().unwrap_or("-"));
        let _ = writeln!(
            out,
            "firmware_id: {}",
            self.firmware_id.as_deref().unwrap_or("-")
        );
        if let Some(serial) = &self.serial_number {
            let _ = writeln!(out, "serial_number: {serial}");
        }
        if let Some(note) = &self.note {
            let _ = writeln!(out, "note: {note}");
        }
        if let Some(run) = &self.run {
            let _ = writeln!(out, "run_id: {}", run.run_id);
            let _ = writeln!(out, "run_class: {}", run_class_label(run.class));
        }
    }
}

impl Render for Vec<DeviceView> {
    fn render(&self, out: &mut String) {
        let rows: Vec<Vec<String>> = self
            .iter()
            .map(|device| {
                let class = device
                    .run
                    .as_ref()
                    .map_or("-", |run| run_class_label(run.class));
                vec![
                    device.id.to_string(),
                    device.name.clone(),
                    device.device_type.clone(),
                    device_state_label(device.status).to_owned(),
                    device.firmware.clone().unwrap_or_else(|| "-".to_owned()),
                    class.to_owned(),
                ]
            })
            .collect();
        render_table(
            out,
            &["ID", "NAME", "TYPE", "STATUS", "FIRMWARE", "CLASS"],
            &rows,
        );
    }
}

impl Render for Vec<RunView> {
    fn render(&self, out: &mut String) {
        let rows: Vec<Vec<String>> = self
            .iter()
            .map(|run| {
                vec![
                    run.run_id.to_string(),
                    run.status.clone(),
                    run.creator_username.clone(),
                    run_class_label(run.class).to_owned(),
                    run.started_at.clone().unwrap_or_else(|| "-".to_owned()),
                    format_seconds(run.runtime_secs),
                    format_usd(run.cost_usd),
                ]
            })
            .collect();
        render_table(
            out,
            &[
                "RUN_ID",
                "STATUS",
                "CREATOR",
                "CLASS",
                "STARTED_AT",
                "RUNTIME",
                "COST",
            ],
            &rows,
        );
    }
}

impl Render for SnapshotView {
    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "id: {}", self.id);
        let _ = writeln!(out, "name: {}", self.name.as_deref().unwrap_or("-"));
        let _ = writeln!(out, "kind: {}", snapshot_kind_label(self));
        let _ = writeln!(out, "ready: {}", ready_label(self.ready));
        let _ = writeln!(out, "firmware: {}", self.firmware.as_deref().unwrap_or("-"));
        let _ = writeln!(out, "created_at: {}", self.created_at);
        if let Some(note) = &self.note {
            let _ = writeln!(out, "note: {note}");
        }
    }
}

impl Render for Vec<SnapshotView> {
    fn render(&self, out: &mut String) {
        let rows: Vec<Vec<String>> = self
            .iter()
            .map(|snapshot| {
                vec![
                    snapshot.id.to_string(),
                    snapshot.name.clone().unwrap_or_else(|| "-".to_owned()),
                    snapshot_kind_label(snapshot).to_owned(),
                    ready_label(snapshot.ready).to_owned(),
                    snapshot.firmware.clone().unwrap_or_else(|| "-".to_owned()),
                ]
            })
            .collect();
        render_table(out, &["ID", "NAME", "KIND", "READY", "FIRMWARE"], &rows);
    }
}

impl Render for DeletedSnapshot {
    fn render(&self, out: &mut String) {
        let label = self.snapshot.name.as_deref().unwrap_or("-");
        let _ = writeln!(
            out,
            "Deleted snapshot {} ({label}) on device {}.",
            self.snapshot.id, self.device_id
        );
    }
}

impl Render for StartOutcome {
    fn render(&self, out: &mut String) {
        let snap = self.snapshot.name.as_deref().unwrap_or("-");
        let fw = self.firmware.name.as_deref().unwrap_or(&self.firmware.id);
        let max = format_span(Duration::from_secs(u64::from(self.max_runtime_secs)));
        let _ = writeln!(out, "device: {} ({})", self.device.name, self.device.id);
        let _ = writeln!(out, "run_id: {}", self.run_id);
        let _ = writeln!(out, "snapshot: {snap} ({})", self.snapshot.id);
        let _ = writeln!(out, "firmware: {fw} ({})", self.firmware.id);
        let _ = writeln!(out, "max_runtime: {max}");
        let _ = writeln!(out, "status: {}", device_state_label(self.device.status));
    }
}

impl Render for StopOutcome {
    fn render(&self, out: &mut String) {
        let Some(run_id) = self.run_id else {
            let _ = writeln!(out, "The device {} does not run.", self.device_name);
            return;
        };
        let _ = writeln!(out, "device: {} ({})", self.device_name, self.device_id);
        let _ = writeln!(out, "run_id: {run_id}");
        if let Some(class) = self.class {
            let _ = writeln!(out, "class: {}", run_class_label(class));
        }
        if let Some(status) = self.status {
            let _ = writeln!(out, "status: {}", device_state_label(status));
        }
        if let Some(runtime) = self.runtime_secs {
            let _ = writeln!(out, "runtime: {}", format_seconds(runtime));
        }
        if let Some(cost) = self.cost_usd {
            let _ = writeln!(out, "cost: {}", format_usd(cost));
        }
    }
}

impl Render for KeysOutcome {
    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "device_id: {}", self.device_id);
        let _ = writeln!(out, "run_id: {}", self.run_id);
        let _ = writeln!(out, "action: {}", key_action_label(self.action));
        let _ = writeln!(out, "keys: {}", self.keys.join(" "));
        let _ = writeln!(out, "delay_ms: {}", self.delay_ms);
    }
}

impl Render for TextOutcome {
    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "device_id: {}", self.device_id);
        let _ = writeln!(out, "run_id: {}", self.run_id);
        let _ = writeln!(out, "characters: {}", self.characters);
        let _ = writeln!(out, "delay_ms: {}", self.delay_ms);
    }
}

impl Render for ReadyView {
    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "device: {} ({})", self.device_name, self.device_id);
        let _ = writeln!(out, "run_id: {}", self.run_id);
        let _ = writeln!(out, "class: {}", run_class_label(self.class));
        let _ = writeln!(out, "ready: {}", self.ready);
    }
}

impl Render for Vec<AppView> {
    fn render(&self, out: &mut String) {
        let rows: Vec<Vec<String>> = self
            .iter()
            .map(|app| {
                vec![
                    app.id.clone().unwrap_or_else(|| "-".to_owned()),
                    app.kind.clone().unwrap_or_else(|| "-".to_owned()),
                    app.version.clone().unwrap_or_else(|| "-".to_owned()),
                    app.name.clone(),
                ]
            })
            .collect();
        render_table(out, &["ID", "TYPE", "VERSION", "NAME"], &rows);
    }
}

impl Render for ActiveAppView {
    fn render(&self, out: &mut String) {
        match &self.app {
            Some(app) => match &app.id {
                Some(id) => {
                    let _ = writeln!(out, "app: {} ({id})", app.name);
                }
                None => {
                    let _ = writeln!(out, "app: {}", app.name);
                }
            },
            None => {
                let _ = writeln!(out, "app: none");
            }
        }
        match &self.screensaver {
            Some(ss) => {
                let _ = writeln!(out, "screensaver: {}", ss.name);
            }
            None => {
                let _ = writeln!(out, "screensaver: none");
            }
        }
    }
}

impl Render for LaunchOutcome {
    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "device_id: {}", self.device_id);
        let _ = writeln!(out, "run_id: {}", self.run_id);
        let _ = writeln!(out, "app_id: {}", self.app_id);
        let _ = writeln!(out, "status: {}", self.status);
        for (key, value) in &self.params {
            let _ = writeln!(out, "param: {key}={value}");
        }
    }
}

impl Render for EcpView {
    fn render(&self, out: &mut String) {
        out.push_str(&self.body);
    }
}

impl Render for SideloadView {
    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "device_id: {}", self.device_id);
        let _ = writeln!(out, "run_id: {}", self.run_id);
        let _ = writeln!(out, "outcome: {}", sideload_result_label(self.outcome));
        let _ = writeln!(out, "route: {}", self.route);
        for message in &self.messages {
            let _ = writeln!(out, "message: {}: {}", message.kind, message.text);
        }
    }
}

impl Render for ProbeView {
    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "device_id: {}", self.device_id);
        let _ = writeln!(out, "run_id: {}", self.run_id);
        let _ = writeln!(out, "transport: {}", self.transport);
        let _ = writeln!(out, "requested: {}", turn_choice_label(self.requested));
        let _ = writeln!(
            out,
            "fallback: {}",
            self.fallback.as_deref().unwrap_or("none")
        );
        let _ = writeln!(out, "complete: {}", self.complete);
        let _ = writeln!(out, "duration_ms: {}", self.duration_ms);
        let _ = writeln!(
            out,
            "first_packet_ms: {}",
            format_opt_u64(self.first_packet_ms)
        );
        let _ = writeln!(
            out,
            "first_keyframe_ms: {}",
            format_opt_u64(self.first_keyframe_ms)
        );
        let _ = writeln!(out, "video_packets: {}", self.video.packets);
        let _ = writeln!(out, "video_bytes: {}", self.video.bytes);
        let _ = writeln!(out, "video_units: {}", self.video.units);
        let _ = writeln!(out, "video_keyframes: {}", self.video.keyframes);
        let _ = writeln!(
            out,
            "video_keyframes_with_parameter_sets: {}",
            self.video.keyframes_with_parameter_sets
        );
        let _ = writeln!(
            out,
            "video_frames_per_second: {:.1}",
            self.video.frames_per_second
        );
        let _ = writeln!(
            out,
            "video_keyframe_interval_units: {}",
            format_interval(self.video.keyframe_interval_units.as_ref())
        );
        let _ = writeln!(
            out,
            "video_keyframe_interval_ms: {}",
            format_interval(self.video.keyframe_interval_ms.as_ref())
        );
        let size = match (self.video.width, self.video.height) {
            (Some(width), Some(height)) => format!("{width}x{height}"),
            _ => String::from("none"),
        };
        let _ = writeln!(out, "video_size: {size}");
        let _ = writeln!(
            out,
            "video_profile_idc: {}",
            format_opt_u8(self.video.profile_idc)
        );
        let _ = writeln!(
            out,
            "video_level_idc: {}",
            format_opt_u8(self.video.level_idc)
        );
        let _ = writeln!(out, "video_nacks_sent: {}", self.video.nacks_sent);
        let _ = writeln!(
            out,
            "video_recovered_packets: {}",
            self.video.recovered_packets
        );
        let _ = writeln!(out, "video_lost_packets: {}", self.video.lost_packets);
        let _ = writeln!(out, "video_dropped_units: {}", self.video.dropped_units);
        let _ = writeln!(out, "video_late_packets: {}", self.video.late_packets);
        let _ = writeln!(
            out,
            "video_units_after_loss: {}",
            self.video.units_after_loss
        );
        let _ = writeln!(out, "audio_packets: {}", self.audio.packets);
        let _ = writeln!(out, "audio_bytes: {}", self.audio.bytes);
        let _ = writeln!(out, "audio_lost_packets: {}", self.audio.lost_packets);
        let _ = writeln!(
            out,
            "audio_packets_per_second: {:.1}",
            self.audio.packets_per_second
        );
        if let Some(clip) = &self.clip {
            let _ = writeln!(out, "clip_path: {}", clip.path);
            let _ = writeln!(out, "clip_records: {}", clip.records);
        }
    }
}

fn turn_choice_label(choice: TurnChoice) -> &'static str {
    match choice {
        TurnChoice::Auto => "auto",
        TurnChoice::Udp => "udp",
        TurnChoice::Tls => "tls",
    }
}

fn format_opt_u64(value: Option<u64>) -> String {
    value.map_or_else(|| String::from("none"), |n| n.to_string())
}

fn format_opt_u8(value: Option<u8>) -> String {
    value.map_or_else(|| String::from("none"), |n| n.to_string())
}

fn format_interval(interval: Option<&IntervalView>) -> String {
    interval.map_or_else(
        || String::from("none"),
        |value| format!("{}/{}/{}", value.min, value.median, value.max),
    )
}

/// Format a USD cost with two decimal places.
pub(crate) fn format_usd(amount: f64) -> String {
    format!("USD {amount:.2}")
}

/// Format aligned columns separated by two spaces.
pub(crate) fn render_table(out: &mut String, headers: &[&str], rows: &[Vec<String>]) {
    let mut widths: Vec<usize> = headers.iter().map(|header| header.len()).collect();
    for row in rows {
        for (idx, cell) in row.iter().enumerate() {
            if let Some(width) = widths.get_mut(idx) {
                *width = (*width).max(cell.len());
            }
        }
    }
    write_row(out, headers.iter().copied(), &widths);
    for row in rows {
        write_row(out, row.iter().map(String::as_str), &widths);
    }
}

fn write_row<'a>(out: &mut String, cells: impl Iterator<Item = &'a str>, widths: &[usize]) {
    let collected: Vec<&str> = cells.collect();
    let last = collected.len().saturating_sub(1);
    for (idx, cell) in collected.into_iter().enumerate() {
        if idx == last {
            out.push_str(cell);
        } else {
            let width = widths.get(idx).copied().unwrap_or(cell.len());
            let _ = write!(out, "{cell:<width$}  ");
        }
    }
    out.push('\n');
}

fn token_source_label(source: TokenSource) -> &'static str {
    match source {
        TokenSource::TokenFile => "token_file",
        TokenSource::Environment => "environment",
        TokenSource::KeyStore => "key_store",
    }
}

fn device_state_label(state: DeviceState) -> &'static str {
    match state {
        DeviceState::Shutdown => "shutdown",
        DeviceState::Pending => "pending",
        DeviceState::Running => "running",
        DeviceState::Other => "other",
    }
}

fn run_class_label(class: RunClassView) -> &'static str {
    match class {
        RunClassView::Owned => "owned",
        RunClassView::User => "user",
        RunClassView::Foreign => "foreign",
    }
}

fn key_action_label(action: KeyAction) -> &'static str {
    match action {
        KeyAction::Press => "press",
        KeyAction::Down => "down",
        KeyAction::Up => "up",
    }
}

fn sideload_result_label(result: SideloadResult) -> &'static str {
    match result {
        SideloadResult::Installed => "installed",
        SideloadResult::Identical => "identical",
        SideloadResult::Deleted => "deleted",
    }
}

fn snapshot_kind_label(snapshot: &SnapshotView) -> &'static str {
    if snapshot.base {
        "base"
    } else if snapshot.live {
        "live"
    } else {
        "-"
    }
}

fn ready_label(ready: Option<bool>) -> &'static str {
    match ready {
        Some(true) => "true",
        Some(false) => "false",
        None => "-",
    }
}

fn format_seconds(seconds: i64) -> String {
    let whole = u64::try_from(seconds).unwrap_or(0);
    format_span(Duration::from_secs(whole))
}

fn format_expiry(expiry: &TokenExpiryView) -> String {
    let state = match expiry.state {
        ExpiryState::Valid => "valid",
        ExpiryState::Soon => "soon",
        ExpiryState::Expired => "expired",
        ExpiryState::Unknown => "unknown",
    };
    match (&expiry.expires_at, expiry.days_left) {
        (Some(date), Some(days)) => format!("{state} ({date}, {days} days left)"),
        (Some(date), None) => format!("{state} ({date})"),
        (None, _) => state.to_owned(),
    }
}

fn still_format_label(format: StillFormat) -> &'static str {
    match format {
        StillFormat::Png => "png",
        StillFormat::Jpeg => "jpeg",
    }
}

impl Render for ScreenshotView {
    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "path: {}", self.path.as_deref().unwrap_or("-"));
        let _ = writeln!(out, "format: {}", still_format_label(self.format));
        let _ = writeln!(out, "image: {}x{}", self.image.width, self.image.height);
        let _ = writeln!(
            out,
            "active_area: {}x{} at {},{} ({})",
            self.active_area.width,
            self.active_area.height,
            self.active_area.x,
            self.active_area.y,
            self.active_area.rule
        );
        let _ = writeln!(out, "frame: {}x{}", self.frame.width, self.frame.height);
        let decoder = match self.decoder.hardware {
            Some(true) => format!("{} (hardware)", self.decoder.name),
            Some(false) => format!("{} (software)", self.decoder.name),
            None => self.decoder.name.clone(),
        };
        let _ = writeln!(out, "decoder: {decoder}");
        let _ = writeln!(out, "capture_ms: {}", self.times.capture_ms);
        if let Some(first_frame_ms) = self.times.first_frame_ms {
            let _ = writeln!(out, "first_frame_ms: {first_frame_ms}");
        }
        let _ = writeln!(out, "decode_ms_mean: {:.3}", self.times.decode_ms_mean);
        let _ = writeln!(out, "decode_ms_max: {:.3}", self.times.decode_ms_max);
        let _ = writeln!(out, "encode_ms: {:.3}", self.times.encode_ms);
    }
}

/// Render the listed runs and removed journal entries of `reap`.
pub(crate) fn render_reap_list(view: &ReapView, out: &mut String) {
    if view.runs.is_empty() {
        let _ = writeln!(out, "No run of this user runs.");
    } else {
        for item in &view.runs {
            let _ = writeln!(
                out,
                "{} ({})  run {}  {}  {}  {}",
                item.device_name,
                item.device_id,
                item.run_id,
                run_class_label(item.class),
                format_seconds(item.runtime_secs),
                format_usd(item.cost_usd),
            );
        }
    }
    for entry in &view.removed_journal {
        let _ = writeln!(
            out,
            "Removed journal entry: {} ({})  run {}",
            entry.device_name, entry.device_id, entry.run_id
        );
    }
}

/// Render the stop outcome lines of `reap`.
pub(crate) fn render_reap_stopped(stopped: &[StopOutcome], out: &mut String) {
    for outcome in stopped {
        let run_id = outcome
            .run_id
            .map_or_else(|| String::from("-"), |id| id.to_string());
        let runtime = outcome
            .runtime_secs
            .map_or_else(|| String::from("-"), format_seconds);
        let cost = outcome
            .cost_usd
            .map_or_else(|| String::from("-"), format_usd);
        let _ = writeln!(
            out,
            "Stopped {} ({})  run {run_id}  {runtime}  {cost}",
            outcome.device_name, outcome.device_id
        );
    }
}

impl Render for ReapView {
    fn render(&self, out: &mut String) {
        render_reap_list(self, out);
        render_reap_stopped(&self.stopped, out);
    }
}

impl Render for DoctorView {
    fn render(&self, out: &mut String) {
        for check in &self.checks {
            let status = match check.status {
                CheckStatus::Ok => "ok",
                CheckStatus::Warn => "warn",
                CheckStatus::Fail => "fail",
            };
            let _ = writeln!(out, "{}: {status}: {}", check.name, check.detail);
            if let Some(fix) = &check.fix {
                let _ = writeln!(out, "fix: {fix}");
            }
        }
    }
}

impl Render for HostView {
    fn render(&self, out: &mut String) {
        match &self.api_url {
            Some(url) => {
                let _ = writeln!(out, "api: {url}");
            }
            None => {
                let _ = writeln!(out, "api: off");
            }
        }
    }
}

impl Render for CloseOutcome {
    fn render(&self, out: &mut String) {
        let reason = match self.reason {
            CloseReason::StopAtExit => "stop_at_exit",
            CloseReason::ExplicitStop => "explicit_stop",
            CloseReason::KeepRunning => "keep_running",
            CloseReason::Attached => "attached",
            CloseReason::NotRunning => "not_running",
            CloseReason::IdleStop => "idle_stop",
            CloseReason::Failed => "failed",
        };
        let run_id = self
            .run_id
            .map_or_else(|| String::from("-"), |id| id.to_string());
        let _ = writeln!(out, "reason: {reason}");
        let _ = writeln!(out, "stop_sent: {}", self.stop_sent);
        let _ = writeln!(out, "shutdown: {}", self.shutdown);
        let _ = writeln!(out, "run_id: {run_id}");
        if let Some(proof) = &self.proof {
            let _ = writeln!(out, "runtime: {}", format_seconds(proof.runtime_secs));
            let _ = writeln!(out, "cost: {}", format_usd(proof.cost_usd));
        }
    }
}

fn video_state_label(video: &VideoState) -> String {
    match video {
        VideoState::Off => String::from("off"),
        VideoState::Connecting { .. } => String::from("connecting"),
        VideoState::Live { transport } => format!("live ({transport})"),
        VideoState::Retry { .. } => String::from("retry"),
        VideoState::Failed { .. } => String::from("failed"),
    }
}

impl Render for SessionView {
    fn render(&self, out: &mut String) {
        let run = self
            .run_id
            .map_or_else(|| String::from("-"), |id| id.to_string());
        let runtime = self.runtime_secs.map_or_else(
            || String::from("-"),
            |secs| format_seconds(i64::try_from(secs).unwrap_or(i64::MAX)),
        );
        let remaining = self.remaining_secs.map_or_else(
            || String::from("-"),
            |secs| format_seconds(i64::try_from(secs).unwrap_or(i64::MAX)),
        );
        let cost = self.cost_usd.map_or_else(|| String::from("-"), format_usd);
        let idle = format_seconds(i64::try_from(self.idle_secs).unwrap_or(i64::MAX));
        let held = if self.held_keys.is_empty() {
            String::from("-")
        } else {
            self.held_keys.join(", ")
        };
        let _ = writeln!(out, "device: {} ({})", self.device_name, self.device_id);
        let _ = writeln!(out, "run: {run}");
        let _ = writeln!(out, "state: {}", self.state.name().as_str());
        let _ = writeln!(out, "video: {}", video_state_label(&self.video));
        let _ = writeln!(out, "run time: {runtime}");
        let _ = writeln!(out, "time left: {remaining}");
        let _ = writeln!(out, "cost: {cost}");
        let _ = writeln!(out, "idle: {idle}");
        let _ = writeln!(out, "held keys: {held}");
    }
}

impl Render for WaitOutcome {
    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "condition: {}", self.condition);
        let _ = writeln!(out, "waited: {} ms", self.waited_ms);
        let _ = writeln!(out, "state: {}", self.state.name().as_str());
        let _ = writeln!(out, "video: {}", video_state_label(&self.video));
        if let Some(seq) = self.frame_sequence {
            let _ = writeln!(out, "frame_sequence: {seq}");
        }
        if let Some(fraction) = self.changed_fraction {
            let _ = writeln!(out, "changed_fraction: {fraction:.6}");
        }
    }
}

impl Render for Vec<InstanceView> {
    fn render(&self, out: &mut String) {
        let rows: Vec<Vec<String>> = self
            .iter()
            .map(|inst| {
                vec![
                    inst.device_id.to_string(),
                    inst.device_name.clone(),
                    inst.pid.to_string(),
                    inst.api_url.clone(),
                    inst.state.clone().unwrap_or_else(|| String::from("-")),
                    inst.run_id
                        .map_or_else(|| String::from("-"), |id| id.to_string()),
                ]
            })
            .collect();
        render_table(
            out,
            &["DEVICE", "NAME", "PID", "API", "STATE", "RUN"],
            &rows,
        );
    }
}
