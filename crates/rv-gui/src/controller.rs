//! Async engine controller, ordered input worker, and video frame feeder.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use rv_engine::frame::{AreaRule, Rect, RgbaImage, detect_active_area, i420_to_rgba};
use rv_engine::{
    Account, AccountOptions, CancellationToken, CloseOptions, CloseOutcome, DeviceKind, DeviceView,
    Error, ErrorKind, FrameSlot, NewDevice, Result, Secret, Session, SessionOptions, SideloadView,
    SnapshotView, StillFormat, StillOptions, StopChoice, TokenStore, WaitFor, auth,
    default_still_name, read_archive,
};
use tokio::runtime::Handle;
use tokio::sync::mpsc as tokio_mpsc;

use crate::keymap::InputCommand;
use crate::screens::{StartChoices, start_choices};
use crate::status::DeviceFacts;

const NO_ACCOUNT_MESSAGE: &str = "no token; paste a token first";

/// Callback that asks the UI thread for a repaint.
pub(crate) type Notify = Arc<dyn Fn() + Send + Sync>;

/// The result message that a background task sends to the UI thread.
// Keep the design field type of DeviceForOpen; the channel carries few messages.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub(crate) enum UiMsg {
    LoggedIn(Result<Arc<Account>>),
    Devices(Result<Vec<DeviceView>>),
    DeviceCreated(Result<DeviceView>),
    StartChoices {
        device_id: i64,
        result: Result<StartChoices>,
    },
    DeviceForOpen {
        options: SessionOptions,
        result: Result<DeviceView>,
    },
    Opened {
        tag: WindowTag,
        result: Result<Session>,
        facts: Option<DeviceFacts>,
    },
    StillSaved {
        tag: WindowTag,
        result: Result<PathBuf>,
    },
    Sideload {
        tag: WindowTag,
        result: Result<SideloadView>,
    },
    SnapshotSaved {
        tag: WindowTag,
        result: Result<SnapshotView>,
    },
    Closed {
        tag: WindowTag,
        result: Result<CloseOutcome>,
    },
    ScriptFile {
        tag: WindowTag,
        result: std::result::Result<(), String>,
    },
}

/// The device window that asked for an operation: the device, and the open of the window.
///
/// Each device window has its own open ID. Thus a result of an earlier window of the same
/// device does not go to a newer window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct WindowTag {
    pub(crate) device_id: i64,
    pub(crate) open_id: u64,
}

impl UiMsg {
    /// Return the window tag of a result for a session, or `None` for each other message.
    pub(crate) fn tag(&self) -> Option<WindowTag> {
        match self {
            Self::Opened { tag, .. }
            | Self::StillSaved { tag, .. }
            | Self::Sideload { tag, .. }
            | Self::SnapshotSaved { tag, .. }
            | Self::Closed { tag, .. }
            | Self::ScriptFile { tag, .. } => Some(*tag),
            Self::LoggedIn(_)
            | Self::Devices(_)
            | Self::DeviceCreated(_)
            | Self::StartChoices { .. }
            | Self::DeviceForOpen { .. } => None,
        }
    }
}

/// The opens of the device windows: the count of opens in progress, and each session that
/// no device window took.
#[derive(Default)]
pub(crate) struct OpenRegistry {
    active: Mutex<usize>,
    ended: tokio::sync::Notify,
    unclaimed: Mutex<Vec<(u64, Session)>>,
}

/// One open in progress. The drop ends the open in its [`OpenRegistry`], also after a
/// panic or an abort of the open task.
pub(crate) struct ActiveOpen(Arc<OpenRegistry>);

impl Drop for ActiveOpen {
    fn drop(&mut self) {
        let mut active = lock(&self.0.active);
        *active = active.saturating_sub(1);
        drop(active);
        self.0.ended.notify_waiters();
    }
}

impl OpenRegistry {
    /// Record the start of an open. The open ends when the returned value drops.
    pub(crate) fn start(self: &Arc<Self>) -> ActiveOpen {
        *lock(&self.active) += 1;
        ActiveOpen(Arc::clone(self))
    }

    /// Return the count of opens in progress.
    pub(crate) fn pending(&self) -> usize {
        *lock(&self.active)
    }

    /// Record that a device window took the session of the open `open_id`.
    pub(crate) fn claim(&self, open_id: u64) {
        lock(&self.unclaimed).retain(|(id, _)| *id != open_id);
    }

    /// Wait until no open is in progress.
    pub(crate) async fn wait(&self) {
        loop {
            let ended = self.ended.notified();
            tokio::pin!(ended);
            // Register before the check, so that no end of an open goes unseen.
            ended.as_mut().enable();
            if self.pending() == 0 {
                return;
            }
            ended.await;
        }
    }

    /// Remove and return each session that no device window took, in the sequence of the
    /// opens.
    pub(crate) fn take(&self) -> Vec<Session> {
        let mut unclaimed = std::mem::take(&mut *lock(&self.unclaimed));
        unclaimed.sort_by_key(|(open_id, _)| *open_id);
        unclaimed.into_iter().map(|(_, session)| session).collect()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The async launcher that runs engine operations for the UI thread.
pub(crate) struct Controller {
    runtime: Handle,
    account: Option<Arc<Account>>,
    tx: Sender<UiMsg>,
    notify: Notify,
    opens: Arc<OpenRegistry>,
}

impl Controller {
    /// Create a controller and its message receiver.
    pub(crate) fn new(
        runtime: Handle,
        account: Option<Arc<Account>>,
        notify: Notify,
    ) -> (Self, Receiver<UiMsg>) {
        let (tx, rx) = mpsc::channel();
        (
            Self {
                runtime,
                account,
                tx,
                notify,
                opens: Arc::default(),
            },
            rx,
        )
    }

    /// Store the account handle after a token check succeeds.
    pub(crate) fn set_account(&mut self, account: Arc<Account>) {
        self.account = Some(account);
    }

    /// Return a clone of the account handle, when one is set.
    pub(crate) fn account(&self) -> Option<Arc<Account>> {
        self.account.clone()
    }

    /// Return a clone of the UI message sender.
    pub(crate) fn sender(&self) -> Sender<UiMsg> {
        self.tx.clone()
    }

    /// Return a clone of the repaint notify callback.
    pub(crate) fn notify(&self) -> Notify {
        Arc::clone(&self.notify)
    }

    /// Check `token` and save it in `store`.
    ///
    /// Send the new [`Account`] in [`UiMsg::LoggedIn`].
    pub(crate) fn login(&self, token: Secret, store: Arc<dyn TokenStore>, options: AccountOptions) {
        let tx = self.tx.clone();
        let notify = Arc::clone(&self.notify);
        self.runtime.spawn(async move {
            let result =
                match auth::login(token.clone(), store.as_ref(), &options, SystemTime::now()).await
                {
                    Ok(_) => Account::new(token, options).map(Arc::new),
                    Err(err) => Err(err),
                };
            send_msg(&tx, &notify, UiMsg::LoggedIn(result));
        });
    }

    /// Load the device list of the account.
    pub(crate) fn load_devices(&self) {
        let account = self.account.clone();
        let tx = self.tx.clone();
        let notify = Arc::clone(&self.notify);
        self.runtime.spawn(async move {
            let result = match account {
                Some(account) => account.devices().await,
                None => Err(no_account_error()),
            };
            send_msg(&tx, &notify, UiMsg::Devices(result));
        });
    }

    /// Create a new virtual device.
    pub(crate) fn create_device(&self, request: NewDevice) {
        let account = self.account.clone();
        let tx = self.tx.clone();
        let notify = Arc::clone(&self.notify);
        self.runtime.spawn(async move {
            let result = match account {
                Some(account) => account.create_device(request).await,
                None => Err(no_account_error()),
            };
            send_msg(&tx, &notify, UiMsg::DeviceCreated(result));
        });
    }

    /// Load snapshot and firmware choices for the start dialog of `device`.
    pub(crate) fn load_start_choices(&self, device: &DeviceView) {
        let account = self.account.clone();
        let tx = self.tx.clone();
        let notify = Arc::clone(&self.notify);
        let device_id = device.id;
        let device_type = device.device_type.clone();
        let kind = device_kind_for(&device_type);
        self.runtime.spawn(async move {
            let result = match account {
                Some(account) => {
                    let id_text = device_id.to_string();
                    async {
                        let snapshots = account.snapshots(&id_text).await?;
                        let firmware = account.firmware(kind).await?;
                        Ok(start_choices(&snapshots, &firmware, &device_type))
                    }
                    .await
                }
                None => Err(no_account_error()),
            };
            send_msg(&tx, &notify, UiMsg::StartChoices { device_id, result });
        });
    }

    /// Read the target device before a session open so the UI can check approval rules.
    pub(crate) fn read_device_for_open(&self, options: SessionOptions) {
        let account = self.account.clone();
        let tx = self.tx.clone();
        let notify = Arc::clone(&self.notify);
        self.runtime.spawn(async move {
            let result = match account {
                Some(account) => account.device(&options.device).await,
                None => Err(no_account_error()),
            };
            send_msg(&tx, &notify, UiMsg::DeviceForOpen { options, result });
        });
    }

    /// Use `opens` in place of the record of opens of this controller.
    pub(crate) fn with_opens(mut self, opens: Arc<OpenRegistry>) -> Self {
        self.opens = opens;
        self
    }

    /// Return the opens of this controller.
    #[cfg(test)]
    pub(crate) fn opens(&self) -> Arc<OpenRegistry> {
        Arc::clone(&self.opens)
    }

    /// Record that a device window took the session of the open `open_id`.
    pub(crate) fn claim(&self, open_id: u64) {
        self.opens.claim(open_id);
    }

    /// Open a session for the device window `tag`.
    ///
    /// Read the device facts for the status line after the open succeeds. The session stays
    /// in [`OpenRegistry`] until [`Self::claim`], so the exit can close a session that no
    /// window took.
    pub(crate) fn open(&self, tag: WindowTag, options: SessionOptions) {
        let account = self.account.clone();
        let tx = self.tx.clone();
        let notify = Arc::clone(&self.notify);
        let opens = Arc::clone(&self.opens);
        let active = opens.start();
        self.runtime.spawn(async move {
            let _active = active;
            let (result, facts) = match account {
                Some(account) => match Session::open(Arc::clone(&account), options).await {
                    Ok(session) => {
                        lock(&opens.unclaimed).push((tag.open_id, session.clone()));
                        let id_text = session.status().device_id.to_string();
                        let facts = account
                            .device(&id_text)
                            .await
                            .ok()
                            .map(|device| DeviceFacts::from(&device));
                        (Ok(session), facts)
                    }
                    Err(err) => (Err(err), None),
                },
                None => (Err(no_account_error()), None),
            };
            send_msg(&tx, &notify, UiMsg::Opened { tag, result, facts });
        });
    }

    /// Render a PNG still from `session`.
    ///
    /// Write the PNG bytes into `dir` and send the file path.
    pub(crate) fn still(&self, tag: WindowTag, session: Session, dir: PathBuf) {
        let tx = self.tx.clone();
        let notify = Arc::clone(&self.notify);
        self.runtime.spawn(async move {
            let result = async {
                let rendered = session.still(StillOptions::default()).await?;
                let path = dir.join(default_still_name(StillFormat::Png, SystemTime::now()));
                let write_path = path.clone();
                let bytes = rendered.bytes;
                tokio::task::spawn_blocking(move || {
                    fs::write(&write_path, &bytes).map_err(|err| {
                        Error::new(
                            ErrorKind::Store,
                            format!("cannot write {}: {err}", write_path.display()),
                        )
                    })
                })
                .await
                .map_err(|err| {
                    Error::new(
                        ErrorKind::Failed,
                        format!("The still write task failed: {err}"),
                    )
                })??;
                Ok(path)
            }
            .await;
            send_msg(&tx, &notify, UiMsg::StillSaved { tag, result });
        });
    }

    /// Render a PNG still from `session` and write the bytes to `path`.
    ///
    /// Send the write result in [`UiMsg::ScriptFile`].
    pub(crate) fn still_to(&self, tag: WindowTag, session: Session, path: PathBuf) {
        let tx = self.tx.clone();
        let notify = Arc::clone(&self.notify);
        self.runtime.spawn(async move {
            let result = async {
                let rendered = session
                    .still(StillOptions::default())
                    .await
                    .map_err(|err| err.message().to_owned())?;
                let write_path = path.clone();
                let bytes = rendered.bytes;
                tokio::task::spawn_blocking(move || {
                    fs::write(&write_path, &bytes)
                        .map_err(|err| format!("cannot write {}: {err}", write_path.display()))
                })
                .await
                .map_err(|err| format!("The still write task failed: {err}"))??;
                Ok(())
            }
            .await;
            send_msg(&tx, &notify, UiMsg::ScriptFile { tag, result });
        });
    }

    /// Read the ZIP archive at `path`.
    ///
    /// Install the archive on `session` with `password`.
    pub(crate) fn sideload_install(
        &self,
        tag: WindowTag,
        session: Session,
        path: PathBuf,
        password: Secret,
    ) {
        let tx = self.tx.clone();
        let notify = Arc::clone(&self.notify);
        self.runtime.spawn(async move {
            let result = async {
                let archive = tokio::task::spawn_blocking(move || read_archive(&path))
                    .await
                    .map_err(|err| {
                        Error::new(
                            ErrorKind::Failed,
                            format!("The archive read task failed: {err}"),
                        )
                    })??;
                session.sideload_install(archive, &password).await
            }
            .await;
            send_msg(&tx, &notify, UiMsg::Sideload { tag, result });
        });
    }

    /// Remove the developer channel from `session`.
    pub(crate) fn sideload_delete(&self, tag: WindowTag, session: Session, password: Secret) {
        let tx = self.tx.clone();
        let notify = Arc::clone(&self.notify);
        self.runtime.spawn(async move {
            let result = session.sideload_delete(&password).await;
            send_msg(&tx, &notify, UiMsg::Sideload { tag, result });
        });
    }

    /// Save a named snapshot on the device of `tag`.
    pub(crate) fn snapshot(&self, tag: WindowTag, name: String) {
        let account = self.account.clone();
        let tx = self.tx.clone();
        let notify = Arc::clone(&self.notify);
        self.runtime.spawn(async move {
            let result = match account {
                Some(account) => {
                    let id_text = tag.device_id.to_string();
                    account.create_snapshot(&id_text, &name, None).await
                }
                None => Err(no_account_error()),
            };
            send_msg(&tx, &notify, UiMsg::SnapshotSaved { tag, result });
        });
    }

    /// Close `session` with an explicit stop request.
    pub(crate) fn stop(&self, tag: WindowTag, session: Session) {
        self.close_with(tag, session, StopChoice::Stop { force: false });
    }

    /// Close `session` with the stop rules of the program: stop an owned run only.
    pub(crate) fn close(&self, tag: WindowTag, session: Session) {
        self.close_with(tag, session, StopChoice::Default);
    }

    fn close_with(&self, tag: WindowTag, session: Session, stop: StopChoice) {
        let tx = self.tx.clone();
        let notify = Arc::clone(&self.notify);
        self.runtime.spawn(async move {
            let result = session.close(CloseOptions { stop }).await;
            send_msg(&tx, &notify, UiMsg::Closed { tag, result });
        });
    }
}

fn no_account_error() -> Error {
    Error::new(ErrorKind::Auth, NO_ACCOUNT_MESSAGE)
}

fn send_msg(tx: &Sender<UiMsg>, notify: &Notify, msg: UiMsg) {
    let _ = tx.send(msg);
    notify();
}

fn device_kind_for(device_type: &str) -> Option<DeviceKind> {
    if device_type.eq_ignore_ascii_case("stb") {
        Some(DeviceKind::Stb)
    } else if device_type.eq_ignore_ascii_case("tv") {
        Some(DeviceKind::Tv)
    } else {
        None
    }
}

/// Handle to the ordered input worker task of one session.
#[derive(Debug)]
pub(crate) struct InputHandle {
    tx: tokio_mpsc::UnboundedSender<InputCommand>,
    pending: Arc<AtomicUsize>,
    errors: Receiver<String>,
}

impl InputHandle {
    /// Queue `command` for the input worker in order.
    pub(crate) fn send(&self, command: InputCommand) {
        self.pending.fetch_add(1, Ordering::AcqRel);
        if self.tx.send(command).is_err() {
            self.pending.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// Return the count of commands sent and not done.
    pub(crate) fn pending(&self) -> usize {
        self.pending.load(Ordering::Acquire)
    }

    /// Take all error texts that the input worker sent.
    pub(crate) fn take_errors(&self) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(message) = self.errors.try_recv() {
            out.push(message);
        }
        out
    }
}

/// Spawn one ordered input worker task for `session`.
pub(crate) fn spawn_input_worker(
    runtime: &Handle,
    session: Session,
    notify: Notify,
) -> InputHandle {
    let (tx, mut rx) = tokio_mpsc::unbounded_channel();
    let (err_tx, errors) = mpsc::channel();
    let pending = Arc::new(AtomicUsize::new(0));
    let worker_pending = Arc::clone(&pending);

    runtime.spawn(async move {
        let end_fut = session.wait(WaitFor::End, None);
        tokio::pin!(end_fut);

        loop {
            let command = tokio::select! {
                biased;
                _ = &mut end_fut => break,
                maybe = rx.recv() => match maybe {
                    Some(cmd) => cmd,
                    None => break,
                },
            };

            let result = match &command {
                InputCommand::Down(key) => session.key_down(key).await.map(|_| ()),
                InputCommand::Up(key) => session.key_up(key).await.map(|_| ()),
                InputCommand::Press(key) => session
                    .press(std::slice::from_ref(key), Duration::ZERO)
                    .await
                    .map(|_| ()),
                InputCommand::Text(text) => session.text(text, Duration::ZERO).await.map(|_| ()),
                InputCommand::ReleaseAll => session.release_keys().await.map(|_| ()),
            };
            if let Err(err) = result {
                let _ = err_tx.send(format_input_error(&command, &err));
            }
            worker_pending.fetch_sub(1, Ordering::AcqRel);
            notify();
        }

        rx.close();
        while rx.try_recv().is_ok() {
            worker_pending.fetch_sub(1, Ordering::AcqRel);
        }
    });

    InputHandle {
        tx,
        pending,
        errors,
    }
}

fn format_input_error(command: &InputCommand, err: &Error) -> String {
    match command {
        InputCommand::Down(key) => format!("key down {key}: {}", err.message()),
        InputCommand::Up(key) => format!("key up {key}: {}", err.message()),
        InputCommand::Press(key) => format!("press {key}: {}", err.message()),
        InputCommand::Text(text) => {
            format!(
                "text ({} characters): {}",
                text.chars().count(),
                err.message()
            )
        }
        InputCommand::ReleaseAll => format!("release keys: {}", err.message()),
    }
}

/// Converted RGBA frame and active picture area ready for texture upload on the UI thread.
#[derive(Debug)]
pub(crate) struct PendingFrame {
    pub(crate) rgba: RgbaImage,
    pub(crate) active_area: Rect,
    #[allow(dead_code)] // Tests check the decoder sequence number.
    pub(crate) sequence: u64,
    pub(crate) convert: Duration,
}

/// Shared newest-frame slot between the frame feeder and the UI thread.
#[derive(Debug, Default)]
pub(crate) struct FrameSink {
    frame: Mutex<Option<PendingFrame>>,
    dropped: AtomicU64,
}

impl FrameSink {
    /// Create an empty frame sink.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Take the newest converted frame, when one is ready.
    pub(crate) fn take(&self) -> Option<PendingFrame> {
        self.frame
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take()
    }

    /// Return the count of replaced frames.
    ///
    /// Reset the count to zero.
    pub(crate) fn take_dropped(&self) -> u64 {
        self.dropped.swap(0, Ordering::AcqRel)
    }

    fn store(&self, frame: PendingFrame) {
        let mut guard = self.frame.lock().unwrap_or_else(|err| err.into_inner());
        if guard.replace(frame).is_some() {
            self.dropped.fetch_add(1, Ordering::AcqRel);
        }
    }
}

/// Spawn the video frame feeder that converts the newest I420 frames to RGBA.
pub(crate) fn spawn_frame_feeder(
    runtime: &Handle,
    mut slot: FrameSlot,
    sink: Arc<FrameSink>,
    notify: Notify,
    cancel: CancellationToken,
) {
    runtime.spawn(async move {
        loop {
            if cancel.is_cancelled() {
                break;
            }

            let current = slot.borrow_and_update().clone();
            if let Some(decoded) = current {
                let sequence = decoded.sequence;
                let converted = tokio::task::spawn_blocking(move || {
                    let full = Rect {
                        x: 0,
                        y: 0,
                        width: decoded.frame.width,
                        height: decoded.frame.height,
                    };
                    let detected = detect_active_area(&decoded.frame);
                    let active_area = match detected.rule {
                        AreaRule::Blank => full,
                        AreaRule::Full | AreaRule::Ui1280x720 => detected.rect,
                    };
                    let start = Instant::now();
                    let rgba = i420_to_rgba(&decoded.frame, full);
                    let elapsed = start.elapsed();
                    (rgba, active_area, elapsed)
                })
                .await;

                match converted {
                    Ok((Ok(rgba), active_area, convert)) => {
                        if cancel.is_cancelled() {
                            break;
                        }
                        sink.store(PendingFrame {
                            rgba,
                            active_area,
                            sequence,
                            convert,
                        });
                        notify();
                    }
                    Ok((Err(_), _, _)) => {}
                    Err(_) => break,
                }
            }

            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                res = slot.changed() => {
                    if res.is_err() {
                        break;
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
    use rv_engine::{
        Account, AccountOptions, CancellationToken, CloseOptions, CloseReason, DeviceKind,
        DeviceState, DeviceView, Endpoints, ErrorKind, MemoryStore, NewDevice, ProtectList,
        RemoteKey, RunClassView, Secret, Session, SessionOptions, SideloadResult, StateName,
        StopChoice, VideoOptions, WaitFor, install_crypto_provider, parse_key,
    };
    use rv_testkit::media::live_clip_packets;
    use rv_testkit::rce::{MediaStandInConfig, MediaStandInHandle, RceStandIn};
    use tempfile::TempDir;
    use tokio::runtime::Handle;
    use tokio::time::timeout;
    use url::Url;

    use super::*;

    const TEST_LIMIT: Duration = Duration::from_secs(60);
    const DEV_PASSWORD: &str = "made-up-dev-password";
    const FOREIGN_USER_ID: &str = "00000000-0000-4000-8000-000000000099";

    #[tokio::test]
    async fn open_registry_wait_ends_when_the_last_open_ends() {
        let opens = Arc::new(OpenRegistry::default());
        opens.wait().await;
        let first = opens.start();
        let second = opens.start();
        assert_eq!(opens.pending(), 2);

        let waiter = tokio::spawn({
            let opens = Arc::clone(&opens);
            async move { opens.wait().await }
        });
        drop(first);
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());
        drop(second);
        timeout(TEST_LIMIT, waiter)
            .await
            .expect("wait ends")
            .expect("wait task");
        assert_eq!(opens.pending(), 0);
    }

    /// The tag of the first device window of `device_id`.
    fn window_tag(device_id: i64) -> WindowTag {
        WindowTag {
            device_id,
            open_id: 1,
        }
    }

    fn account_options(standin: &RceStandIn, journal_path: PathBuf) -> AccountOptions {
        let url = Url::parse(&standin.base_url()).expect("stand-in URL");
        AccountOptions {
            endpoints: Endpoints::test_server(url),
            profile: String::from("default"),
            protect: ProtectList::default(),
            default_max_runtime: DEFAULT_MAX_RUNTIME,
            journal_path,
            request_timeout: Duration::from_secs(5),
            poll_interval: Duration::from_millis(20),
            start_run_wait: START_RUN_WAIT,
            record_dir: None,
        }
    }

    fn build_account(standin: &RceStandIn, journal_path: PathBuf) -> Arc<Account> {
        let options = account_options(standin, journal_path);
        Arc::new(Account::new(Secret::new(standin.token()), options).expect("create account"))
    }

    fn session_options(device: &str, video_enabled: bool) -> SessionOptions {
        SessionOptions {
            device: device.to_owned(),
            video: VideoOptions {
                enabled: video_enabled,
                ..VideoOptions::default()
            },
            log_sources: Vec::new(),
            ..SessionOptions::default()
        }
    }

    fn key(name: &str) -> RemoteKey {
        parse_key(name).expect("valid remote key")
    }

    fn counting_notify() -> (Notify, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&count);
        let notify: Notify = Arc::new(move || {
            counter.fetch_add(1, Ordering::AcqRel);
        });
        (notify, count)
    }

    async fn recv_msg(rx: &Receiver<UiMsg>) -> UiMsg {
        loop {
            if let Ok(msg) = rx.try_recv() {
                return msg;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn wait_until(mut done: impl FnMut() -> bool) {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn reach_ready(standin: &RceStandIn, id: i64, session: &Session) {
        wait_until(|| standin.request_count("GET", &format!("/api/v1/devices/{id}/ws")) >= 1).await;
        standin.advance(id);
        standin.set_instance_ready(id, true);
        session
            .wait(WaitFor::State(StateName::Ready), None)
            .await
            .expect("wait ready");
        wait_until(|| session.status().run_id.is_some()).await;
    }

    async fn start_media_standin() -> (RceStandIn, MediaStandInHandle) {
        install_crypto_provider();
        let standin = RceStandIn::start().await;
        let handle = standin
            .enable_media(MediaStandInConfig {
                clip: live_clip_packets(),
                speed: 1.0,
                repeat: true,
                rtx: true,
                ..Default::default()
            })
            .await;
        (standin, handle)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn open_sends_opened_with_facts() {
        timeout(TEST_LIMIT, async {
            let standin = RceStandIn::start().await;
            let dir = TempDir::new().expect("temp dir");
            let account = build_account(&standin, dir.path().join("journal.json"));
            let id = standin.add_device("box-1", "stb");
            let (notify, notify_count) = counting_notify();
            let (controller, rx) = Controller::new(Handle::current(), Some(account), notify);

            controller.open(window_tag(id), session_options("box-1", false));

            let (session, facts) = match recv_msg(&rx).await {
                UiMsg::Opened { tag, result, facts } => {
                    assert_eq!(tag, window_tag(id));
                    (result.expect("session opened"), facts)
                }
                other => panic!("expected Opened, got {other:?}"),
            };

            // No window took the session yet, so the registry gives it for the exit.
            let opens = controller.opens();
            opens.wait().await;
            assert_eq!(opens.pending(), 0);
            let unclaimed = opens.take();
            assert_eq!(unclaimed.len(), 1);
            assert!(unclaimed[0].same_as(&session));

            // After a claim, the registry gives no session.
            lock(&opens.unclaimed).push((1, session.clone()));
            controller.claim(1);
            assert!(opens.take().is_empty());
            assert!(notify_count.load(Ordering::Acquire) >= 1);
            assert_eq!(session.status().device_id, id);
            let facts = facts.expect("device facts present");
            assert_eq!(facts.name, "box-1");
            assert_eq!(facts.device_type, "stb");
            assert!(facts.firmware.is_some());

            let _ = session
                .close(CloseOptions {
                    stop: StopChoice::Keep,
                })
                .await
                .expect("close");
        })
        .await
        .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn input_worker_keeps_order() {
        timeout(TEST_LIMIT, async {
            let standin = RceStandIn::start().await;
            let dir = TempDir::new().expect("temp dir");
            let account = build_account(&standin, dir.path().join("journal.json"));
            let id = standin.add_device("box-1", "stb");
            let session = Session::open(account, session_options("box-1", false))
                .await
                .expect("open");
            reach_ready(&standin, id, &session).await;

            let (notify, notify_count) = counting_notify();
            let input = spawn_input_worker(&Handle::current(), session.clone(), notify);

            input.send(InputCommand::Down(key("Up")));
            input.send(InputCommand::Up(key("Up")));
            input.send(InputCommand::Press(key("Down")));
            input.send(InputCommand::Text(String::from("ab")));

            wait_until(|| input.pending() == 0).await;
            assert!(input.take_errors().is_empty());
            assert!(notify_count.load(Ordering::Acquire) >= 4);

            let logged = standin.keys(id);
            assert_eq!(
                logged.as_slice(),
                &[
                    (String::from("keydown"), String::from("Up")),
                    (String::from("keyup"), String::from("Up")),
                    (String::from("keypress"), String::from("Down")),
                    (String::from("keypress"), String::from("Lit_a")),
                    (String::from("keypress"), String::from("Lit_b")),
                ]
            );

            let _ = session
                .close(CloseOptions {
                    stop: StopChoice::Keep,
                })
                .await
                .expect("close");
        })
        .await
        .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn input_worker_release_all() {
        timeout(TEST_LIMIT, async {
            let standin = RceStandIn::start().await;
            let dir = TempDir::new().expect("temp dir");
            let account = build_account(&standin, dir.path().join("journal.json"));
            let id = standin.add_device("box-1", "stb");
            let session = Session::open(account, session_options("box-1", false))
                .await
                .expect("open");
            reach_ready(&standin, id, &session).await;

            let (notify, _) = counting_notify();
            let input = spawn_input_worker(&Handle::current(), session.clone(), notify);

            input.send(InputCommand::Down(key("Left")));
            input.send(InputCommand::Down(key("Right")));
            input.send(InputCommand::ReleaseAll);

            wait_until(|| input.pending() == 0).await;
            assert!(input.take_errors().is_empty());
            assert!(session.status().held_keys.is_empty());

            let logged = standin.keys(id);
            assert_eq!(
                logged.as_slice(),
                &[
                    (String::from("keydown"), String::from("Left")),
                    (String::from("keydown"), String::from("Right")),
                    (String::from("keyup"), String::from("Left")),
                    (String::from("keyup"), String::from("Right")),
                ]
            );

            let _ = session
                .close(CloseOptions {
                    stop: StopChoice::Keep,
                })
                .await
                .expect("close");
        })
        .await
        .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn input_worker_error_has_no_text() {
        timeout(TEST_LIMIT, async {
            let standin = RceStandIn::start().await;
            let dir = TempDir::new().expect("temp dir");
            let account = build_account(&standin, dir.path().join("journal.json"));
            let id = standin.add_device("box-1", "stb");
            let session = Session::open(account, session_options("box-1", false))
                .await
                .expect("open");
            wait_until(|| standin.request_count("GET", &format!("/api/v1/devices/{id}/ws")) >= 1)
                .await;
            standin.advance(id);
            session
                .wait(WaitFor::State(StateName::Booting), None)
                .await
                .expect("booting");

            let (notify, notify_count) = counting_notify();
            let input = spawn_input_worker(&Handle::current(), session.clone(), notify);

            input.send(InputCommand::Text(String::from("secret")));
            input.send(InputCommand::Down(key("Up")));
            input.send(InputCommand::Up(key("Up")));
            input.send(InputCommand::Press(key("Down")));
            input.send(InputCommand::ReleaseAll);

            wait_until(|| input.pending() == 0).await;
            assert!(notify_count.load(Ordering::Acquire) >= 5);

            let errors = input.take_errors();
            assert_eq!(errors.len(), 5, "errors: {errors:?}");
            assert!(errors[0].starts_with("text (6 characters): "));
            assert!(!errors[0].contains("secret"));
            assert!(errors[1].starts_with("key down Up: "));
            assert!(errors[2].starts_with("key up Up: "));
            assert!(errors[3].starts_with("press Down: "));
            assert!(errors[4].starts_with("release keys: "));
            assert!(input.take_errors().is_empty());

            let _ = session
                .close(CloseOptions {
                    stop: StopChoice::Keep,
                })
                .await
                .expect("close");
        })
        .await
        .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn frame_feeder_converts_newest_frame() {
        timeout(TEST_LIMIT, async {
            let (standin, _media) = start_media_standin().await;
            let dir = TempDir::new().expect("temp dir");
            let account = build_account(&standin, dir.path().join("journal.json"));
            let id = standin.add_device("box-1", "stb");

            let session = Session::open(account, session_options("box-1", true))
                .await
                .expect("open");
            reach_ready(&standin, id, &session).await;

            let slot = session.frames().expect("frame slot");
            let sink = Arc::new(FrameSink::new());
            let (notify, notify_count) = counting_notify();
            let cancel = CancellationToken::new();
            spawn_frame_feeder(
                &Handle::current(),
                slot,
                Arc::clone(&sink),
                notify,
                cancel.clone(),
            );

            let mut received = None;
            wait_until(|| {
                if let Some(frame) = sink.take() {
                    received = Some(frame);
                    true
                } else {
                    false
                }
            })
            .await;

            let frame = received.expect("converted frame");
            assert_eq!(frame.rgba.width, 1920);
            assert_eq!(frame.rgba.height, 1080);
            assert_eq!(frame.rgba.data.len(), 1920 * 1080 * 4);
            assert_eq!(
                frame.active_area,
                Rect {
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 720,
                }
            );
            assert!(frame.sequence >= 1);
            assert!(frame.convert > Duration::ZERO);
            assert!(notify_count.load(Ordering::Acquire) >= 1);

            cancel.cancel();
            let _ = session
                .close(CloseOptions {
                    stop: StopChoice::Keep,
                })
                .await
                .expect("close");
        })
        .await
        .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn login_saves_token() {
        timeout(TEST_LIMIT, async {
            let standin = RceStandIn::start().await;
            let dir = TempDir::new().expect("temp dir");
            let store = Arc::new(MemoryStore::default());
            let options = account_options(&standin, dir.path().join("journal.json"));
            let (notify, notify_count) = counting_notify();
            let (mut controller, rx) = Controller::new(Handle::current(), None, notify);
            let token_text = standin.token().to_owned();

            controller.login(
                Secret::new(token_text.clone()),
                Arc::clone(&store) as Arc<dyn TokenStore>,
                options,
            );

            let account = match recv_msg(&rx).await {
                UiMsg::LoggedIn(result) => result.expect("login ok"),
                other => panic!("expected LoggedIn, got {other:?}"),
            };
            assert!(notify_count.load(Ordering::Acquire) >= 1);
            let saved = store
                .load("default")
                .expect("load store")
                .expect("token saved");
            assert_eq!(saved.expose(), token_text);

            controller.set_account(account);
            controller.load_devices();
            match recv_msg(&rx).await {
                UiMsg::Devices(Ok(list)) => assert!(list.is_empty()),
                other => panic!("expected empty Devices, got {other:?}"),
            }
        })
        .await
        .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn login_refuses_bad_token() {
        timeout(TEST_LIMIT, async {
            let standin = RceStandIn::start().await;
            let dir = TempDir::new().expect("temp dir");
            let store = Arc::new(MemoryStore::default());
            let options = account_options(&standin, dir.path().join("journal.json"));
            let (notify, notify_count) = counting_notify();
            let (controller, rx) = Controller::new(Handle::current(), None, notify);

            controller.login(
                Secret::new("wrong-made-up-token"),
                Arc::clone(&store) as Arc<dyn TokenStore>,
                options,
            );

            let err = match recv_msg(&rx).await {
                UiMsg::LoggedIn(result) => result.expect_err("bad token refused"),
                other => panic!("expected LoggedIn, got {other:?}"),
            };
            assert_eq!(err.kind(), ErrorKind::Auth);
            assert!(notify_count.load(Ordering::Acquire) >= 1);
            assert!(store.load("default").expect("load store").is_none());
        })
        .await
        .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_gives_closed() {
        timeout(TEST_LIMIT, async {
            let standin = RceStandIn::start().await;
            let dir = TempDir::new().expect("temp dir");
            let account = build_account(&standin, dir.path().join("journal.json"));
            let id = standin.add_device("box-1", "stb");
            let session = Session::open(Arc::clone(&account), session_options("box-1", false))
                .await
                .expect("open");
            reach_ready(&standin, id, &session).await;

            let (notify, notify_count) = counting_notify();
            let (controller, rx) = Controller::new(Handle::current(), Some(account), notify);
            let stop_path = format!("/api/v1/devices/{id}/stop");

            controller.stop(window_tag(id), session);
            wait_until(|| standin.request_count("POST", &stop_path) == 1).await;
            standin.advance(id);

            let outcome = match recv_msg(&rx).await {
                UiMsg::Closed { tag, result } => {
                    assert_eq!(tag, window_tag(id));
                    result.expect("stop closed")
                }
                other => panic!("expected Closed, got {other:?}"),
            };
            assert!(notify_count.load(Ordering::Acquire) >= 1);
            assert_eq!(outcome.reason, CloseReason::ExplicitStop);
            assert!(outcome.stop_sent);
            assert!(outcome.shutdown);
        })
        .await
        .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn read_device_for_open_gives_class() {
        timeout(TEST_LIMIT, async {
            let standin = RceStandIn::start().await;
            let dir = TempDir::new().expect("temp dir");
            let account = build_account(&standin, dir.path().join("journal.json"));
            let id = standin.add_device("shared-box", "stb");
            standin.start_foreign_run(id, FOREIGN_USER_ID, "other-user");

            let (notify, notify_count) = counting_notify();
            let (controller, rx) = Controller::new(Handle::current(), Some(account), notify);

            controller.read_device_for_open(session_options("shared-box", false));

            let (options, device) = match recv_msg(&rx).await {
                UiMsg::DeviceForOpen { options, result } => (options, result.expect("device read")),
                other => panic!("expected DeviceForOpen, got {other:?}"),
            };
            assert!(notify_count.load(Ordering::Acquire) >= 1);
            assert_eq!(options.device, "shared-box");
            assert_eq!(device.id, id);
            assert_eq!(
                device.run.as_ref().map(|run| run.class),
                Some(RunClassView::Foreign)
            );
        })
        .await
        .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_account_returns_auth_error() {
        timeout(TEST_LIMIT, async {
            let (notify, _) = counting_notify();
            let (controller, rx) = Controller::new(Handle::current(), None, notify);

            let sample_device = DeviceView {
                id: 7,
                name: String::from("box-1"),
                device_type: String::from("stb"),
                status: DeviceState::Shutdown,
                firmware: None,
                firmware_id: None,
                last_snapshot_id: None,
                last_snapshot_name: None,
                note: None,
                serial_number: None,
                run: None,
            };

            controller.load_devices();
            match recv_msg(&rx).await {
                UiMsg::Devices(Err(err)) => {
                    assert_eq!(err.kind(), ErrorKind::Auth);
                    assert_eq!(err.message(), NO_ACCOUNT_MESSAGE);
                }
                other => panic!("expected Devices Auth error, got {other:?}"),
            }

            controller.create_device(NewDevice {
                name: String::from("box-2"),
                kind: DeviceKind::Stb,
                note: None,
            });
            match recv_msg(&rx).await {
                UiMsg::DeviceCreated(Err(err)) => {
                    assert_eq!(err.kind(), ErrorKind::Auth);
                    assert_eq!(err.message(), NO_ACCOUNT_MESSAGE);
                }
                other => panic!("expected DeviceCreated Auth error, got {other:?}"),
            }

            controller.load_start_choices(&sample_device);
            match recv_msg(&rx).await {
                UiMsg::StartChoices {
                    device_id: 7,
                    result: Err(err),
                } => {
                    assert_eq!(err.kind(), ErrorKind::Auth);
                    assert_eq!(err.message(), NO_ACCOUNT_MESSAGE);
                }
                other => panic!("expected StartChoices Auth error, got {other:?}"),
            }

            controller.read_device_for_open(session_options("box-1", false));
            match recv_msg(&rx).await {
                UiMsg::DeviceForOpen {
                    result: Err(err), ..
                } => {
                    assert_eq!(err.kind(), ErrorKind::Auth);
                    assert_eq!(err.message(), NO_ACCOUNT_MESSAGE);
                }
                other => panic!("expected DeviceForOpen Auth error, got {other:?}"),
            }

            controller.open(window_tag(5), session_options("box-1", false));
            match recv_msg(&rx).await {
                UiMsg::Opened {
                    tag,
                    result: Err(err),
                    facts: None,
                } if tag == window_tag(5) => {
                    assert_eq!(err.kind(), ErrorKind::Auth);
                    assert_eq!(err.message(), NO_ACCOUNT_MESSAGE);
                }
                other => panic!("expected Opened Auth error, got {other:?}"),
            }

            controller.snapshot(window_tag(7), String::from("snap-1"));
            match recv_msg(&rx).await {
                UiMsg::SnapshotSaved {
                    tag,
                    result: Err(err),
                } if tag == window_tag(7) => {
                    assert_eq!(err.kind(), ErrorKind::Auth);
                    assert_eq!(err.message(), NO_ACCOUNT_MESSAGE);
                }
                other => panic!("expected SnapshotSaved Auth error, got {other:?}"),
            }
        })
        .await
        .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn devices_choices_snapshot_still_and_sideload() {
        timeout(TEST_LIMIT, async {
            let (standin, _media) = start_media_standin().await;
            let dir = TempDir::new().expect("temp dir");
            let account = build_account(&standin, dir.path().join("journal.json"));
            let (notify, _) = counting_notify();
            let (controller, rx) =
                Controller::new(Handle::current(), Some(Arc::clone(&account)), notify);

            controller.create_device(NewDevice {
                name: String::from("box-new"),
                kind: DeviceKind::Stb,
                note: None,
            });
            let created = match recv_msg(&rx).await {
                UiMsg::DeviceCreated(Ok(device)) => device,
                other => panic!("expected DeviceCreated, got {other:?}"),
            };
            assert_eq!(created.name, "box-new");
            let id = created.id;

            controller.snapshot(window_tag(id), String::from("dev-mode"));
            match recv_msg(&rx).await {
                UiMsg::SnapshotSaved {
                    tag,
                    result: Ok(snap),
                } => {
                    assert_eq!(tag, window_tag(id));
                    assert_eq!(snap.name.as_deref(), Some("dev-mode"));
                }
                other => panic!("expected SnapshotSaved, got {other:?}"),
            }

            controller.load_start_choices(&created);
            match recv_msg(&rx).await {
                UiMsg::StartChoices {
                    device_id,
                    result: Ok(choices),
                } => {
                    assert_eq!(device_id, id);
                    assert!(choices.snapshots.len() >= 2);
                    assert!(choices.firmware.len() >= 2);
                }
                other => panic!("expected StartChoices, got {other:?}"),
            }

            let session = Session::open(account, session_options("box-new", true))
                .await
                .expect("open");
            reach_ready(&standin, id, &session).await;

            let mut slot = session.frames().expect("frame slot");
            loop {
                if slot.borrow_and_update().is_some() {
                    break;
                }
                slot.changed().await.expect("slot open");
            }

            controller.still(window_tag(id), session.clone(), dir.path().to_path_buf());
            let still_path = match recv_msg(&rx).await {
                UiMsg::StillSaved {
                    tag,
                    result: Ok(path),
                } if tag == window_tag(id) => path,
                other => panic!("expected StillSaved, got {other:?}"),
            };
            let bytes = fs::read(&still_path).expect("read still file");
            assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

            let zip_path = dir.path().join("channel.zip");
            fs::write(&zip_path, b"PK\x03\x04made-up-archive").expect("write zip");
            controller.sideload_install(
                window_tag(id),
                session.clone(),
                zip_path,
                Secret::new(DEV_PASSWORD),
            );
            match recv_msg(&rx).await {
                UiMsg::Sideload {
                    tag,
                    result: Ok(view),
                } if tag == window_tag(id) => assert_eq!(view.outcome, SideloadResult::Installed),
                other => panic!("expected Sideload Installed, got {other:?}"),
            }

            controller.sideload_delete(window_tag(id), session.clone(), Secret::new(DEV_PASSWORD));
            match recv_msg(&rx).await {
                UiMsg::Sideload {
                    tag,
                    result: Ok(view),
                } if tag == window_tag(id) => assert_eq!(view.outcome, SideloadResult::Deleted),
                other => panic!("expected Sideload Deleted, got {other:?}"),
            }

            let _ = session
                .close(CloseOptions {
                    stop: StopChoice::Keep,
                })
                .await
                .expect("close");
        })
        .await
        .expect("test limit");
    }

    #[test]
    fn frame_sink_replaces_unconsumed_frame_and_counts_drops() {
        let sink = FrameSink::new();
        assert!(sink.take().is_none());
        assert_eq!(sink.take_dropped(), 0);

        let make_frame = |sequence| PendingFrame {
            rgba: RgbaImage {
                width: 2,
                height: 2,
                data: vec![0; 16],
            },
            active_area: Rect {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            },
            sequence,
            convert: Duration::from_millis(1),
        };

        sink.store(make_frame(1));
        sink.store(make_frame(2));
        sink.store(make_frame(3));

        assert_eq!(sink.take_dropped(), 2);
        assert_eq!(sink.take_dropped(), 0);
        let taken = sink.take().expect("newest frame");
        assert_eq!(taken.sequence, 3);
        assert!(sink.take().is_none());
    }
}
