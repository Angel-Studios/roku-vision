//! The window for Roku Vision: the views, the video display, and the remote panel.
#![forbid(unsafe_code)]

mod app;
pub mod audio;
mod controller;
pub mod fonts;
pub mod icons;
pub mod keymap;
pub mod layout;
pub mod panel;
pub mod screens;
pub mod script;
pub mod stats;
pub mod status;
pub mod theme;
mod video;

use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use rv_engine::{
    Account, AccountOptions, CancellationToken, Error, ErrorKind, Secret, Session, SessionOptions,
    TokenStore,
};

use crate::app::{BASE_TITLE, OutcomeSlot, RvApp};
use crate::layout::{MIN_WINDOW, PanelSide, default_window_size};
use crate::script::{Script, ScriptReport};
use crate::stats::WindowStatsView;

const WINDOW_APP_ID: &str = "roku-vision";
const WINDOW_ICON_PNG: &[u8] = include_bytes!("../../../packaging/icon/roku-vision-256.png");

/// Callback that the window calls one time for each session that opens.
///
/// It gets the opened session and the account of the window.
pub type SessionHook = Box<dyn Fn(&Session, &Arc<Account>) + Send>;

/// Inputs that the caller passes to [`run`].
pub struct GuiInputs {
    /// Async runtime handle that runs the engine calls.
    pub runtime: tokio::runtime::Handle,
    /// Options that make an `Account` handle.
    pub account_options: AccountOptions,
    /// The resolved token. `None` shows the token screen.
    pub token: Option<Secret>,
    /// The store that the token screen saves a new token into.
    pub token_store: Box<dyn TokenStore>,
    /// A session to open at once (`open <device>`). `None` shows the device list.
    pub open: Option<SessionOptions>,
    /// The options for a session that the device list opens: `keep_running`,
    /// `idle_stop`, `video`, and `start.allow_protected`. The start dialog sets
    /// `device`, `mode`, and the other `start` fields.
    pub defaults: SessionOptions,
    /// The developer password for a sideload from a drop or the panel.
    pub dev_password: Option<Secret>,
    /// The folder for the stills of the Still button.
    pub still_dir: PathBuf,
    /// Called one time for each session that opens.
    pub on_session: Option<SessionHook>,
    /// The window closes when this token is cancelled (a signal).
    pub cancel: CancellationToken,
    /// The record of the opens of the device windows. Keep a clone to close each session
    /// that no window took.
    pub opens: PendingOpens,
}

impl fmt::Debug for GuiInputs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuiInputs")
            .field("runtime", &self.runtime)
            .field("account_options", &self.account_options)
            .field("token", &presence_label(self.token.is_some()))
            .field("token_store", &format_args!("<store>"))
            .field("open", &self.open)
            .field("defaults", &self.defaults)
            .field("dev_password", &presence_label(self.dev_password.is_some()))
            .field("still_dir", &self.still_dir)
            .field("on_session", &presence_label(self.on_session.is_some()))
            .field("cancel", &self.cancel)
            .field("opens", &self.opens)
            .finish()
    }
}

fn presence_label(is_set: bool) -> fmt::Arguments<'static> {
    if is_set {
        format_args!("<set>")
    } else {
        format_args!("<none>")
    }
}

/// Window geometry, panel side, stats, and script options for [`run`].
///
/// When [`GuiInputs::open`] names a device, the geometry, the stats, and the script go to
/// the first device window. Else the geometry goes to the Devices window, and the stats
/// and the script go to the first device window that the user opens. `remote` and `mute`
/// go to each device window.
#[derive(Debug, Default)]
pub struct WindowOptions {
    /// Initial inner size in logical points. `None` uses `default_window_size(remote)`.
    pub size: Option<[f32; 2]>,
    /// Initial outer window position in logical points.
    pub position: Option<[f32; 2]>,
    /// Keep the window above other windows when `true`.
    pub always_on_top: bool,
    /// Initial side of the remote panel. Defaults to [`PanelSide::Right`].
    pub remote: PanelSide,
    /// Write a stats line and the event lines to stderr.
    pub stats_interval: Option<Duration>,
    /// Optional window script that drives the window input path.
    pub script: Option<Script>,
    /// Start with the sound of the window off.
    pub mute: bool,
}

/// Values returned by [`run`] after the window closes.
#[derive(Debug)]
pub struct GuiOutcome {
    /// The session of the first device window, when one opened.
    pub session: Option<Session>,
    /// Each session of the run, in the sequence of the close. The sessions of the device
    /// windows that closed come first. The sessions of the windows that were open at exit
    /// come next. The caller closes each session. A session that closed before returns the
    /// same close result again.
    pub sessions: Vec<Session>,
    /// Collected frame and adapter stats for the window run.
    pub stats: WindowStatsView,
    /// Report of the window script, when a script ran.
    pub script: Option<ScriptReport>,
}

/// The record of the opens of the device windows.
///
/// An open can end after its device window closes, or after the exit. No device window
/// takes the session of such an open. Thus the caller keeps a clone of this record. At
/// exit, the caller closes each session that [`PendingOpens::sessions`] returns. The caller
/// uses [`Session::same_as`] to find a session that it closes already.
#[derive(Clone, Default)]
pub struct PendingOpens(pub(crate) Arc<controller::OpenRegistry>);

impl PendingOpens {
    /// Return the count of opens in progress.
    pub fn pending(&self) -> usize {
        self.0.pending()
    }

    /// Wait until no open is in progress. This wait has no time limit.
    pub async fn wait(&self) {
        self.0.wait().await;
    }

    /// Return each session that an open made, in the sequence of the opens. The record
    /// removes no session, so a session of a device window is also in the list.
    pub fn sessions(&self) -> Vec<Session> {
        self.0.sessions()
    }
}

impl fmt::Debug for PendingOpens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingOpens")
            .field("pending", &self.pending())
            .finish()
    }
}

/// Open the Devices window and run it until the user closes it.
///
/// Call this function on the main thread (macOS needs it). The runtime of `inputs`
/// runs the engine calls.
pub fn run(inputs: GuiInputs, window: WindowOptions) -> rv_engine::Result<GuiOutcome> {
    // With a device to open, the geometry options go to the first device window.
    let root = if inputs.open.is_some() {
        WindowOptions::default()
    } else {
        WindowOptions {
            size: window.size,
            position: window.position,
            always_on_top: window.always_on_top,
            remote: window.remote,
            ..WindowOptions::default()
        }
    };
    let inner_size = root
        .size
        .unwrap_or_else(|| default_window_size(root.remote));
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(BASE_TITLE)
        .with_app_id(WINDOW_APP_ID)
        .with_inner_size(inner_size)
        .with_min_inner_size(MIN_WINDOW);
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    if let Some(position) = root.position {
        viewport = viewport.with_position(position);
    }
    if root.always_on_top {
        viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnTop);
    }

    let native_options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport,
        ..eframe::NativeOptions::default()
    };

    let outcome = Arc::new(Mutex::new(OutcomeSlot::default()));
    let app_outcome = Arc::clone(&outcome);
    eframe::run_native(
        BASE_TITLE,
        native_options,
        Box::new(move |cc| Ok(Box::new(RvApp::new(cc, inputs, window, app_outcome)))),
    )
    .map_err(|err| Error::new(ErrorKind::Failed, format!("cannot open the window: {err}")))?;

    let mut guard = outcome.lock().unwrap_or_else(|err| err.into_inner());
    Ok(guard.take())
}

/// The window icon, from the PNG of the package. `None` when the PNG does not decode.
fn window_icon() -> Option<egui::IconData> {
    eframe::icon_data::from_png_bytes(WINDOW_ICON_PNG).ok()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use rv_engine::{
        AccountOptions, CancellationToken, Endpoints, MemoryStore, ProtectList, Secret,
        SessionOptions,
    };

    use super::{GuiInputs, WindowOptions, window_icon};
    use crate::layout::PanelSide;

    #[test]
    fn gui_inputs_debug_hides_token_and_password() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime must build");
        let account_options = AccountOptions {
            endpoints: Endpoints::default(),
            profile: String::from("default"),
            protect: ProtectList::default(),
            default_max_runtime: Duration::from_secs(3600),
            journal_path: PathBuf::from("journal.json"),
            request_timeout: Duration::from_secs(10),
            poll_interval: Duration::from_secs(2),
            start_run_wait: Duration::from_secs(10),
            record_dir: None,
        };
        let inputs = GuiInputs {
            runtime: runtime.handle().clone(),
            account_options,
            token: Some(Secret::new("super-secret-token")),
            token_store: Box::new(MemoryStore::default()),
            open: None,
            defaults: SessionOptions::default(),
            dev_password: Some(Secret::new("super-secret-password")),
            still_dir: PathBuf::from("."),
            on_session: None,
            cancel: CancellationToken::new(),
            opens: crate::PendingOpens::default(),
        };
        let text = format!("{inputs:?}");
        assert!(!text.contains("super-secret-token"));
        assert!(!text.contains("super-secret-password"));
        assert!(text.contains("token: <set>"));
        assert!(text.contains("dev_password: <set>"));
    }

    #[test]
    fn window_options_default_uses_right_panel() {
        let options = WindowOptions::default();
        assert_eq!(options.remote, PanelSide::Right);
        assert!(options.size.is_none());
        assert!(options.position.is_none());
        assert!(!options.always_on_top);
        assert!(options.stats_interval.is_none());
        assert!(options.script.is_none());
        assert!(!options.mute);
    }

    #[test]
    fn window_icon_decodes() {
        let icon = window_icon().expect("the window icon PNG must decode");
        assert_eq!(icon.width, 256);
        assert_eq!(icon.height, 256);
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
    }
}
