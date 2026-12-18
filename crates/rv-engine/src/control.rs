//! Control handle and options for remote input, ECP, app, sideload, and stream operations.

use std::fmt;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::Path;
use std::time::Duration;

use rce_client::{ConsolePort, EcpResponse, InstanceClient, Secret};
use tokio::time::sleep;
use url::form_urlencoded;

use crate::ecp::{parse_active_app, parse_apps};
pub use crate::keys::MAX_TEXT_CHARS;
use crate::keys::{RemoteKey, text_keys};
use crate::logs::{ConsoleStream, LogSource, LogStream};
use crate::views::{
    ActiveAppView, AppView, EcpView, KeyAction, KeysOutcome, LaunchOutcome, SideloadView,
    TargetView, TextOutcome,
};
use crate::{Error, ErrorKind, Result};

const MAX_APP_ID_LEN: usize = 64;
const ZIP_SIGNATURE: &[u8; 4] = b"PK\x03\x04";
const PERMITTED_PORTS: &str = "8080, 8081, 8082, 8085, 8087, 9999, or 49152 to 65535";

/// The maximum permitted size of a developer channel ZIP archive (64 MiB).
pub const MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;

/// The environment variable that supplies the developer password in the shell.
pub const DEV_PASSWORD_ENV: &str = "RCE_DEV_PASSWORD";

/// The environment variable that supplies the default device query in the shell.
pub const DEVICE_ENV: &str = "ROKU_VISION_DEVICE";

/// Parameters for [`Account::control`](crate::Account::control).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ControlOptions {
    /// Permit a control operation on a foreign run.
    pub allow_foreign: bool,
    /// Permit a control operation on a device in the protect list.
    pub allow_protected: bool,
}

/// Candidate sources for the developer password.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct DevPasswordInputs<'a> {
    /// Path to a file that holds the developer password.
    pub file: Option<&'a Path>,
    /// Value of `RCE_DEV_PASSWORD`, when set.
    pub env: Option<String>,
}

impl fmt::Debug for DevPasswordInputs<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DevPasswordInputs")
            .field("file", &self.file)
            .field("env", &self.env.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Resolve the developer password from `--dev-password-file`, then `RCE_DEV_PASSWORD`.
///
/// The text trims line ends (`\r` and `\n`). An empty `RCE_DEV_PASSWORD` counts as not set.
/// No error message holds the password.
pub fn resolve_dev_password(inputs: &DevPasswordInputs<'_>) -> Result<Secret> {
    if let Some(path) = inputs.file {
        let raw = fs::read_to_string(path).map_err(|err| {
            Error::new(
                ErrorKind::Usage,
                format!(
                    "cannot read the developer password file '{}': {err}; pass --dev-password-file or set {DEV_PASSWORD_ENV}",
                    path.display()
                ),
            )
            .with_source(err)
        })?;
        let trimmed = raw.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            return Err(Error::new(
                ErrorKind::Usage,
                format!(
                    "the developer password file '{}' is empty; pass --dev-password-file or set {DEV_PASSWORD_ENV}",
                    path.display()
                ),
            ));
        }
        return Ok(Secret::new(trimmed));
    }

    if let Some(env_value) = inputs.env.as_deref() {
        let trimmed = env_value.trim_end_matches(['\r', '\n']);
        if !trimmed.is_empty() {
            return Ok(Secret::new(trimmed));
        }
    }

    Err(Error::new(
        ErrorKind::Usage,
        format!("no developer password is set; pass --dev-password-file or set {DEV_PASSWORD_ENV}"),
    ))
}

/// Check a developer channel ZIP archive in memory.
///
/// An empty archive, an archive above [`MAX_ARCHIVE_BYTES`], and bytes that do not start
/// with `PK\x03\x04` return a [`ErrorKind::Usage`] error.
pub fn check_archive(bytes: &[u8]) -> Result<()> {
    match inspect_archive(bytes) {
        Ok(()) => Ok(()),
        Err(ArchiveProblem::Empty) => Err(Error::new(ErrorKind::Usage, "the archive is empty")),
        Err(ArchiveProblem::TooLarge) => Err(Error::new(
            ErrorKind::Usage,
            format!("the archive is larger than {MAX_ARCHIVE_BYTES} bytes"),
        )),
        Err(ArchiveProblem::NotZip) => Err(Error::new(
            ErrorKind::Usage,
            "the archive is not a ZIP file (no ZIP signature)",
        )),
    }
}

/// Read and validate a developer channel ZIP archive at `path`.
///
/// A missing file, an empty file, a file above [`MAX_ARCHIVE_BYTES`], and a file without the
/// ZIP signature `PK\x03\x04` return a [`ErrorKind::Usage`] error.
pub fn read_archive(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path).map_err(|err| {
        Error::new(
            ErrorKind::Usage,
            format!("cannot read the archive '{}': {err}", path.display()),
        )
        .with_source(err)
    })?;
    let meta = file.metadata().map_err(|err| {
        Error::new(
            ErrorKind::Usage,
            format!(
                "cannot read the archive metadata '{}': {err}",
                path.display()
            ),
        )
        .with_source(err)
    })?;
    if meta.len() > MAX_ARCHIVE_BYTES {
        return Err(archive_too_large(path));
    }

    let mut bytes = Vec::new();
    file.take(MAX_ARCHIVE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| {
            Error::new(
                ErrorKind::Usage,
                format!("cannot read the archive '{}': {err}", path.display()),
            )
            .with_source(err)
        })?;
    match inspect_archive(&bytes) {
        Ok(()) => Ok(bytes),
        Err(ArchiveProblem::Empty) => Err(Error::new(
            ErrorKind::Usage,
            format!("the archive '{}' is empty", path.display()),
        )),
        Err(ArchiveProblem::TooLarge) => Err(archive_too_large(path)),
        Err(ArchiveProblem::NotZip) => Err(Error::new(
            ErrorKind::Usage,
            format!("the archive '{}' is not a ZIP file", path.display()),
        )),
    }
}

/// Control handle for one active device instance.
#[derive(Debug, Clone)]
pub struct Control {
    instance: InstanceClient,
    target: TargetView,
}

impl Control {
    pub(crate) fn new(instance: InstanceClient, target: TargetView) -> Self {
        Self { instance, target }
    }

    /// Return the target device and run summary.
    pub fn target(&self) -> &TargetView {
        &self.target
    }

    /// Send remote key presses in order, with `delay` between two keys.
    ///
    /// An empty slice returns a [`ErrorKind::Usage`] error. No delay occurs after the last key.
    /// When a key fails, the error message starts with how many keys the device got before
    /// the failure.
    pub async fn press(&self, keys: &[RemoteKey], delay: Duration) -> Result<KeysOutcome> {
        if keys.is_empty() {
            return Err(Error::new(ErrorKind::Usage, "give at least one key"));
        }
        self.send_presses(keys, delay).await?;
        Ok(KeysOutcome {
            device_id: self.target.device_id,
            run_id: self.target.run_id,
            action: KeyAction::Press,
            keys: keys.iter().map(ToString::to_string).collect(),
            delay_ms: delay_millis(delay),
        })
    }

    /// Send one key down event to the device.
    pub async fn key_down(&self, key: &RemoteKey) -> Result<KeysOutcome> {
        self.instance.key_down(key.as_client()).await?;
        Ok(KeysOutcome {
            device_id: self.target.device_id,
            run_id: self.target.run_id,
            action: KeyAction::Down,
            keys: vec![key.to_string()],
            delay_ms: 0,
        })
    }

    /// Send one key up event to the device.
    pub async fn key_up(&self, key: &RemoteKey) -> Result<KeysOutcome> {
        self.instance.key_up(key.as_client()).await?;
        Ok(KeysOutcome {
            device_id: self.target.device_id,
            run_id: self.target.run_id,
            action: KeyAction::Up,
            keys: vec![key.to_string()],
            delay_ms: 0,
        })
    }

    /// Send each character of `text` as a literal key press, with `delay` between two keys.
    ///
    /// The outcome contains the character count and never holds `text`.
    pub async fn text(&self, text: &str, delay: Duration) -> Result<TextOutcome> {
        let keys = text_keys(text)?;
        self.send_presses(&keys, delay).await?;
        Ok(TextOutcome {
            device_id: self.target.device_id,
            run_id: self.target.run_id,
            characters: keys.len(),
            delay_ms: delay_millis(delay),
        })
    }

    /// Read and parse the installed app list from `query/apps`.
    pub async fn apps(&self) -> Result<Vec<AppView>> {
        let view = self.ecp_get("query/apps").await?;
        parse_apps(&view.body)
    }

    /// Read and parse the active app and optional screensaver from `query/active-app`.
    pub async fn active_app(&self) -> Result<ActiveAppView> {
        let view = self.ecp_get("query/active-app").await?;
        let (app, screensaver) = parse_active_app(&view.body)?;
        Ok(ActiveAppView {
            device_id: self.target.device_id,
            app,
            screensaver,
        })
    }

    /// Launch an app by ID with optional URL-encoded query parameters.
    ///
    /// An invalid app ID or an empty parameter key returns a [`ErrorKind::Usage`] error.
    pub async fn launch(&self, app: &str, params: &[(String, String)]) -> Result<LaunchOutcome> {
        validate_app_id(app)?;
        for (key, _) in params {
            if key.is_empty() {
                return Err(Error::new(
                    ErrorKind::Usage,
                    "a launch parameter key must not be empty",
                ));
            }
        }
        let path = if params.is_empty() {
            format!("launch/{app}")
        } else {
            let mut serializer = form_urlencoded::Serializer::new(String::new());
            for (key, value) in params {
                serializer.append_pair(key, value);
            }
            format!("launch/{app}?{}", serializer.finish())
        };
        let response = self.ecp_post(&path, None).await?;
        Ok(LaunchOutcome {
            device_id: self.target.device_id,
            run_id: self.target.run_id,
            app_id: app.to_owned(),
            params: params.iter().cloned().collect(),
            status: response.status,
        })
    }

    /// Send an ECP `GET` request to `path`.
    pub async fn ecp_get(&self, path: &str) -> Result<EcpView> {
        let response = self.instance.ecp_get(path).await?;
        Ok(self.ecp_view("GET", path, &response))
    }

    /// Send an ECP `POST` request to `path` with an optional raw body.
    pub async fn ecp_post(&self, path: &str, body: Option<Vec<u8>>) -> Result<EcpView> {
        let response = self.instance.ecp_post(path, body.map(Into::into)).await?;
        Ok(self.ecp_view("POST", path, &response))
    }

    /// Install a developer channel ZIP archive with `password`.
    pub async fn sideload_install(
        &self,
        archive: Vec<u8>,
        password: &Secret,
    ) -> Result<SideloadView> {
        let report = self
            .instance
            .sideload_install(archive.into(), password)
            .await?;
        Ok(SideloadView::from_report(
            self.target.device_id,
            self.target.run_id,
            report,
        ))
    }

    /// Delete the installed developer channel with `password`.
    pub async fn sideload_delete(&self, password: &Secret) -> Result<SideloadView> {
        let report = self.instance.sideload_delete(password).await?;
        Ok(SideloadView::from_report(
            self.target.device_id,
            self.target.run_id,
            report,
        ))
    }

    /// Open a line-oriented log stream for `source`.
    ///
    /// `from_start` applies only to [`LogSource::Firmware`].
    pub async fn logs(&self, source: LogSource, from_start: bool) -> Result<LogStream> {
        let stream = match source {
            LogSource::Firmware => self.instance.firmware_log(from_start).await?,
            LogSource::Brightscript => self.instance.console(ConsolePort::BRIGHTSCRIPT).await?,
            LogSource::Scenegraph => self.instance.console(ConsolePort::SCENEGRAPH).await?,
            LogSource::Screensaver => self.instance.console(ConsolePort::SCREENSAVER).await?,
        };
        Ok(LogStream::new(stream, source))
    }

    /// Open a raw console stream to a permitted device TCP `port`.
    pub async fn console(&self, port: u16) -> Result<ConsoleStream> {
        let valid = ConsolePort::new(port).map_err(|err| {
            Error::new(
                ErrorKind::Usage,
                format!("console port {port} is not permitted; use {PERMITTED_PORTS}"),
            )
            .with_source(err)
        })?;
        let stream = self.instance.console(valid).await?;
        Ok(ConsoleStream::new(stream, port))
    }

    fn ecp_view(&self, method: &str, path: &str, response: &EcpResponse) -> EcpView {
        EcpView {
            device_id: self.target.device_id,
            method: method.to_owned(),
            path: path.trim_start_matches('/').to_owned(),
            status: response.status,
            content_type: response.content_type.clone(),
            body: String::from_utf8_lossy(&response.body).into_owned(),
        }
    }

    async fn send_presses(&self, keys: &[RemoteKey], delay: Duration) -> Result<()> {
        let total = keys.len();
        for (index, key) in keys.iter().enumerate() {
            if let Err(err) = self.instance.key_press(key.as_client()).await {
                let prefix = format!("the device got {index} of {total} keys before the failure: ");
                return Err(Error::from(err).with_prefix(&prefix));
            }
            if !delay.is_zero() && index + 1 < total {
                sleep(delay).await;
            }
        }
        Ok(())
    }
}

fn delay_millis(delay: Duration) -> u64 {
    u64::try_from(delay.as_millis()).unwrap_or(u64::MAX)
}

enum ArchiveProblem {
    Empty,
    TooLarge,
    NotZip,
}

fn inspect_archive(bytes: &[u8]) -> std::result::Result<(), ArchiveProblem> {
    if bytes.is_empty() {
        Err(ArchiveProblem::Empty)
    } else if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_ARCHIVE_BYTES {
        Err(ArchiveProblem::TooLarge)
    } else if !bytes.starts_with(ZIP_SIGNATURE) {
        Err(ArchiveProblem::NotZip)
    } else {
        Ok(())
    }
}

fn archive_too_large(path: &Path) -> Error {
    Error::new(
        ErrorKind::Usage,
        format!(
            "the archive '{}' is above the limit of {MAX_ARCHIVE_BYTES} bytes",
            path.display()
        ),
    )
}

fn validate_app_id(app: &str) -> Result<()> {
    let valid_len = !app.is_empty() && app.len() <= MAX_APP_ID_LEN;
    let valid_chars = app
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if valid_len && valid_chars {
        Ok(())
    } else {
        Err(Error::new(
            ErrorKind::Usage,
            format!(
                "the app ID '{app}' is not valid; use 1 to {MAX_APP_ID_LEN} characters from A-Z, a-z, 0-9, ., _, and -"
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};

    use tempfile::TempDir;

    use super::{
        DEV_PASSWORD_ENV, DevPasswordInputs, MAX_ARCHIVE_BYTES, read_archive, resolve_dev_password,
    };
    use crate::ErrorKind;

    #[test]
    fn resolve_dev_password_follows_order_and_trims_line_ends() {
        let dir = TempDir::new().expect("temp dir");
        let file_path = dir.path().join("dev-pass");
        fs::write(&file_path, "from-file \r\n").expect("write password file");

        let from_file = resolve_dev_password(&DevPasswordInputs {
            file: Some(&file_path),
            env: Some(String::from("from-env")),
        })
        .expect("file wins over env");
        assert_eq!(from_file.expose(), "from-file ");

        let from_env = resolve_dev_password(&DevPasswordInputs {
            file: None,
            env: Some(String::from("from-env\n")),
        })
        .expect("env used when no file");
        assert_eq!(from_env.expose(), "from-env");

        let secret_marker = "never-print-this-secret";
        let debug_text = format!(
            "{:?}",
            DevPasswordInputs {
                file: None,
                env: Some(String::from(secret_marker)),
            }
        );
        assert!(!debug_text.contains(secret_marker));
    }

    #[test]
    fn resolve_dev_password_rejects_missing_and_empty_sources() {
        let dir = TempDir::new().expect("temp dir");
        let missing_path = dir.path().join("missing");
        let empty_path = dir.path().join("empty");
        fs::write(&empty_path, "\r\n").expect("write empty file");

        let secret_marker = "never-print-this-env-secret";
        let cases = [
            DevPasswordInputs {
                file: Some(&missing_path),
                env: Some(String::from(secret_marker)),
            },
            DevPasswordInputs {
                file: Some(&empty_path),
                env: Some(String::from(secret_marker)),
            },
            DevPasswordInputs {
                file: None,
                env: Some(String::from("\r\n")),
            },
            DevPasswordInputs {
                file: None,
                env: Some(String::new()),
            },
            DevPasswordInputs {
                file: None,
                env: None,
            },
        ];

        for inputs in &cases {
            let err = resolve_dev_password(inputs).expect_err("expected usage error");
            assert_eq!(err.kind(), ErrorKind::Usage);
            assert!(err.message().contains("--dev-password-file"));
            assert!(err.message().contains(DEV_PASSWORD_ENV));
            assert!(!err.message().contains(secret_marker));
        }
    }

    #[test]
    fn read_archive_validates_existence_size_and_zip_signature() {
        let dir = TempDir::new().expect("temp dir");

        let missing = read_archive(&dir.path().join("missing.zip")).expect_err("missing");
        assert_eq!(missing.kind(), ErrorKind::Usage);

        let empty_path = dir.path().join("empty.zip");
        fs::write(&empty_path, b"").expect("write empty");
        assert_eq!(
            read_archive(&empty_path).expect_err("empty").kind(),
            ErrorKind::Usage
        );

        let bad_sig_path = dir.path().join("bad.zip");
        fs::write(&bad_sig_path, b"not-a-zip").expect("write bad sig");
        assert_eq!(
            read_archive(&bad_sig_path).expect_err("bad sig").kind(),
            ErrorKind::Usage
        );

        let huge_path = dir.path().join("huge.zip");
        let huge = File::create(&huge_path).expect("create huge");
        huge.set_len(MAX_ARCHIVE_BYTES + 1).expect("set huge len");
        assert_eq!(
            read_archive(&huge_path).expect_err("too large").kind(),
            ErrorKind::Usage
        );

        let valid_path = dir.path().join("ok.zip");
        let payload = b"PK\x03\x04made-up-zip";
        fs::write(&valid_path, payload).expect("write valid");
        assert_eq!(read_archive(&valid_path).expect("valid"), payload);
    }
}
