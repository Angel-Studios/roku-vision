//! Command-line options shared by `serve` and `open`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use clap::Args;
use rv_api::{DEFAULT_LISTEN, parse_listen};
use rv_engine::config::Preset;
use rv_engine::time::parse_span;
use rv_engine::{
    Config, DevPasswordInputs, Error, ErrorKind, FirstActions, LaunchAction, OpenMode, RemoteKey,
    Result, Secret, SessionOptions, SideloadAction, StartOptions, VideoOptions, read_archive,
    resolve_dev_password,
};

use crate::cli::{parse_delay_arg, parse_duration, parse_param, parse_remote_key};
use crate::host::{ApiChoice, HostOptions};

/// Shared start, stop, first-action, and local API options for a session host.
#[derive(Debug, Default, Args)]
pub(crate) struct HostArgs {
    /// Snapshot name, ID, or `live`.
    #[arg(long)]
    pub(crate) snapshot: Option<String>,
    /// Permit a start from the base snapshot.
    #[arg(long)]
    pub(crate) allow_base: bool,
    /// Firmware ID, display name, or version family.
    #[arg(long)]
    pub(crate) firmware: Option<String>,
    /// Maximum run time for a new start (for example `30m`).
    #[arg(long, value_name = "TIME", value_parser = parse_duration)]
    pub(crate) max_runtime: Option<Duration>,
    /// Attach to a device that already runs and send no start request.
    #[arg(long)]
    pub(crate) attach: bool,
    /// Permit an attach to a run owned by another user.
    #[arg(long)]
    pub(crate) allow_foreign: bool,
    /// Permit a start or stop of a device in the protect list.
    #[arg(long)]
    pub(crate) allow_protected: bool,
    /// Leave a started run active when the host exits.
    #[arg(long)]
    pub(crate) keep_running: bool,
    /// Close the session after this idle duration (off by default).
    #[arg(long, value_name = "TIME", value_parser = parse_duration)]
    pub(crate) idle_stop: Option<Duration>,
    /// Install a developer channel ZIP archive once the session is ready.
    #[arg(long, value_name = "ZIP")]
    pub(crate) sideload: Option<PathBuf>,
    /// Path to a file that holds the developer password.
    #[arg(long, value_name = "PATH")]
    pub(crate) dev_password_file: Option<PathBuf>,
    /// Launch an app ID once the session is ready.
    #[arg(long, value_name = "APP")]
    pub(crate) launch: Option<String>,
    /// Launch parameter in `KEY=VALUE` form. Repeatable.
    #[arg(long = "param", value_name = "KEY=VALUE", value_parser = parse_param)]
    pub(crate) params: Vec<(String, String)>,
    /// Comma-separated remote keys to press once the session is ready.
    #[arg(long, value_name = "KEY", value_delimiter = ',', value_parser = parse_remote_key)]
    pub(crate) press: Vec<RemoteKey>,
    /// Delay between pressed keys in `--press` (default `0ms`).
    #[arg(long, value_name = "DELAY", default_value = "0ms", value_parser = parse_delay_arg)]
    pub(crate) press_delay: Duration,
    /// Send literal text after `Ready`. This puts the text in the process list; use `text --stdin` for a secret.
    #[arg(long = "type", value_name = "TEXT")]
    pub(crate) text: Option<String>,
    /// Disable the video stream and decoder thread.
    #[arg(long)]
    pub(crate) no_video: bool,
    /// Loopback `<ip>:<port>` for the local API server (default `127.0.0.1:0`).
    #[arg(
        long,
        value_name = "ADDRESS",
        conflicts_with = "no_api",
        value_parser = parse_listen_arg
    )]
    pub(crate) api_listen: Option<SocketAddr>,
    /// Disable the local API server and write no instance file.
    #[arg(long, conflicts_with = "api_listen")]
    pub(crate) no_api: bool,
}

/// `@name` gives the preset of the project file. Each other value is a device.
pub(crate) fn resolve_preset<'a>(
    raw: &'a str,
    config: &'a Config,
) -> Result<(String, Option<&'a Preset>)> {
    let Some(name) = raw.strip_prefix('@') else {
        return Ok((raw.to_owned(), None));
    };
    let Some(preset) = config.presets.get(name) else {
        return Err(Error::new(
            ErrorKind::Usage,
            format!("no preset '{name}' in the project file"),
        ));
    };
    let Some(preset_device) = preset.device.as_deref().filter(|value| !value.is_empty()) else {
        return Err(Error::new(
            ErrorKind::Usage,
            format!("the preset '{name}' has no device"),
        ));
    };
    Ok((preset_device.to_owned(), Some(preset)))
}

impl HostArgs {
    /// Return the developer password from `--dev-password-file`, then `RCE_DEV_PASSWORD`.
    ///
    /// No source gives `None`, except with `--sideload`, which gives a `Usage` error.
    pub(crate) fn dev_password(&self, env: Option<String>) -> Result<Option<Secret>> {
        let has_pw_source = self.dev_password_file.is_some()
            || env
                .as_deref()
                .is_some_and(|value| !value.trim_end_matches(['\r', '\n']).is_empty());
        if self.sideload.is_some() || has_pw_source {
            Ok(Some(resolve_dev_password(&DevPasswordInputs {
                file: self.dev_password_file.as_deref(),
                env,
            })?))
        } else {
            Ok(None)
        }
    }

    /// Build the session options for `device` with the values of `preset`.
    pub(crate) fn session_options(
        &self,
        device: &str,
        preset: Option<&Preset>,
        dev_password: Option<&Secret>,
    ) -> Result<SessionOptions> {
        if !self.params.is_empty() && self.launch.is_none() {
            return Err(Error::new(ErrorKind::Usage, "--param needs --launch"));
        }

        let snapshot = self
            .snapshot
            .clone()
            .or_else(|| preset.and_then(|item| item.snapshot.clone()));
        let firmware = self
            .firmware
            .clone()
            .or_else(|| preset.and_then(|item| item.firmware.clone()));
        let max_runtime = match self.max_runtime {
            Some(span) => Some(span),
            None => match preset.and_then(|item| item.max_runtime.as_deref()) {
                Some(raw) => Some(parse_span(raw)?),
                None => None,
            },
        };

        let sideload = match self.sideload.as_deref() {
            Some(path) => {
                let password = match dev_password {
                    Some(secret) => secret.clone(),
                    None => resolve_dev_password(&DevPasswordInputs::default())?,
                };
                let archive = read_archive(path)?;
                Some(SideloadAction { archive, password })
            }
            None => None,
        };

        let launch = self.launch.as_ref().map(|app| LaunchAction {
            app: app.clone(),
            params: self.params.clone(),
        });

        let first_actions = FirstActions {
            sideload,
            launch,
            press: self.press.clone(),
            press_delay: self.press_delay,
            text: self.text.clone(),
        };

        Ok(SessionOptions {
            device: device.to_owned(),
            mode: if self.attach {
                OpenMode::AttachOnly
            } else {
                OpenMode::Auto
            },
            start: StartOptions {
                snapshot,
                firmware,
                max_runtime,
                allow_base: self.allow_base,
                allow_protected: self.allow_protected,
                wait: None,
            },
            allow_foreign: self.allow_foreign,
            keep_running: self.keep_running,
            idle_stop: self.idle_stop,
            video: VideoOptions {
                enabled: !self.no_video,
                ..VideoOptions::default()
            },
            first_actions,
            ..SessionOptions::default()
        })
    }

    /// Return `ApiChoice::Off` for `--no-api`, or `ApiChoice::Listen` for the local API.
    pub(crate) fn api_choice(&self) -> Result<ApiChoice> {
        if self.no_api {
            Ok(ApiChoice::Off)
        } else {
            let addr = match self.api_listen {
                Some(addr) => addr,
                None => parse_listen(DEFAULT_LISTEN)?,
            };
            Ok(ApiChoice::Listen(addr))
        }
    }

    /// Return the defaults for a session that the device list of the window opens.
    #[cfg(feature = "gui")]
    pub(crate) fn window_defaults(&self) -> SessionOptions {
        let mut defaults = SessionOptions {
            keep_running: self.keep_running,
            idle_stop: self.idle_stop,
            video: VideoOptions {
                enabled: !self.no_video,
                ..VideoOptions::default()
            },
            ..SessionOptions::default()
        };
        defaults.start.allow_protected = self.allow_protected;
        with_window_audio(defaults)
    }

    /// Convert parsed host options into [`HostOptions`] for `raw_device`.
    pub(crate) fn to_options(
        &self,
        raw_device: &str,
        config: &Config,
        dev_password_env: Option<String>,
    ) -> Result<HostOptions> {
        let (device, preset) = resolve_preset(raw_device, config)?;
        let dev_password = self.dev_password(dev_password_env)?;
        let session = self.session_options(&device, preset, dev_password.as_ref())?;
        let api = self.api_choice()?;

        Ok(HostOptions {
            session,
            api,
            dev_password,
            window: false,
        })
    }
}

/// A window host decodes the audio. A host with no window does not.
#[cfg(feature = "gui")]
pub(crate) fn with_window_audio(mut options: SessionOptions) -> SessionOptions {
    options.video.audio = true;
    options
}

fn parse_listen_arg(raw: &str) -> std::result::Result<SocketAddr, String> {
    parse_listen(raw).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::time::Duration;

    use rv_engine::config::PROJECT_FILE_NAME;
    use rv_engine::{Config, ConfigInputs, ErrorKind, OpenMode, Paths, Secret};
    use tempfile::TempDir;

    use super::{HostArgs, resolve_preset};
    use crate::host::ApiChoice;

    fn load_config(project_toml: Option<&str>) -> (TempDir, Config) {
        let root = TempDir::new().expect("temp dir");
        let config_dir = root.path().join("config");
        let state_dir = root.path().join("state");
        let data_dir = root.path().join("data");
        let work = root.path().join("work");
        for dir in [&config_dir, &state_dir, &data_dir, &work] {
            fs::create_dir_all(dir).expect("create test folder");
        }
        if let Some(body) = project_toml {
            fs::write(work.join(PROJECT_FILE_NAME), body).expect("write project file");
        }
        let paths = Paths {
            config_dir,
            state_dir,
            data_dir,
        };
        let inputs = ConfigInputs {
            cwd: work,
            ..ConfigInputs::default()
        };
        let config = Config::load(paths, &inputs).expect("load config");
        (root, config)
    }

    #[test]
    fn device_defaults() {
        let (_root, config) = load_config(None);
        let (device, preset) = resolve_preset("my-player", &config).expect("resolve device");
        assert_eq!(device, "my-player");
        assert!(preset.is_none());

        let args = HostArgs::default();
        assert_eq!(args.press_delay, Duration::ZERO);
        let options = args
            .session_options(&device, preset, None)
            .expect("session options");
        assert_eq!(options.device, "my-player");
        assert_eq!(options.mode, OpenMode::Auto);
        assert!(options.video.enabled);
        assert!(!options.keep_running);
        assert!(!options.allow_foreign);
        assert!(!options.start.allow_base);
        assert!(!options.start.allow_protected);
        assert_eq!(options.idle_stop, None);
        assert!(options.first_actions.sideload.is_none());
        assert!(options.first_actions.launch.is_none());
        assert!(options.first_actions.press.is_empty());
        assert_eq!(options.first_actions.press_delay, Duration::ZERO);
        assert!(options.first_actions.text.is_none());
    }

    #[test]
    fn attach_and_no_video() {
        let args = HostArgs {
            attach: true,
            no_video: true,
            ..HostArgs::default()
        };
        let options = args
            .session_options("box-1", None, None)
            .expect("session options");
        assert_eq!(options.mode, OpenMode::AttachOnly);
        assert!(!options.video.enabled);
    }

    #[test]
    fn preset_values_and_overrides() {
        let project = "\
[presets.smoke]
device = \"my-player\"
snapshot = \"dev-mode\"
firmware = \"v16.1.4\"
max_runtime = \"30m\"
";
        let (_root, config) = load_config(Some(project));

        let (resolved_device, preset) = resolve_preset("@smoke", &config).expect("resolve preset");
        assert_eq!(resolved_device, "my-player");
        assert!(preset.is_some());

        let base = HostArgs::default()
            .to_options("@smoke", &config, None)
            .expect("preset options");
        assert!(!base.window);
        assert_eq!(base.session.device, "my-player");
        assert_eq!(base.session.start.snapshot.as_deref(), Some("dev-mode"));
        assert_eq!(base.session.start.firmware.as_deref(), Some("v16.1.4"));
        assert_eq!(
            base.session.start.max_runtime,
            Some(Duration::from_secs(1_800))
        );

        let override_args = HostArgs {
            snapshot: Some(String::from("live")),
            firmware: Some(String::from("v17")),
            max_runtime: Some(Duration::from_secs(600)),
            ..HostArgs::default()
        };
        let overridden = override_args
            .to_options("@smoke", &config, None)
            .expect("overridden options");
        assert_eq!(overridden.session.device, "my-player");
        assert_eq!(overridden.session.start.snapshot.as_deref(), Some("live"));
        assert_eq!(overridden.session.start.firmware.as_deref(), Some("v17"));
        assert_eq!(
            overridden.session.start.max_runtime,
            Some(Duration::from_secs(600))
        );
    }

    #[test]
    fn unknown_preset_is_usage() {
        let (_root, config) = load_config(None);
        let err = resolve_preset("@missing", &config).expect_err("unknown preset");
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert_eq!(err.message(), "no preset 'missing' in the project file");
    }

    #[test]
    fn preset_without_device_is_usage() {
        let project = "\
[presets.empty]
snapshot = \"dev-mode\"
";
        let (_root, config) = load_config(Some(project));
        let err = resolve_preset("@empty", &config).expect_err("preset without device");
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert_eq!(err.message(), "the preset 'empty' has no device");
    }

    #[test]
    fn preset_with_empty_device_is_usage() {
        let project = "\
[presets.blank]
device = \"\"
";
        let (_root, config) = load_config(Some(project));
        let err = resolve_preset("@blank", &config).expect_err("preset with empty device");
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert_eq!(err.message(), "the preset 'blank' has no device");
    }

    #[test]
    fn sideload_needs_password() {
        let root = TempDir::new().expect("temp dir");
        let zip_path = root.path().join("channel.zip");
        let payload = b"PK\x03\x04made-up-zip";
        fs::write(&zip_path, payload).expect("write archive");

        let args = HostArgs {
            sideload: Some(zip_path),
            ..HostArgs::default()
        };
        let err = args
            .session_options("box-1", None, None)
            .expect_err("missing password");
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert!(err.message().contains("--dev-password-file"));
        assert!(err.message().contains("RCE_DEV_PASSWORD"));

        let ok = args
            .session_options("box-1", None, Some(&Secret::new("dev-pass")))
            .expect("sideload with password");
        let action = ok.first_actions.sideload.expect("sideload action");
        assert_eq!(action.archive, payload);
        assert_eq!(action.password.expose(), "dev-pass");
    }

    #[test]
    fn dev_password_rules() {
        let args = HostArgs::default();
        assert!(args.dev_password(None).expect("no source").is_none());
        assert!(
            args.dev_password(Some(String::new()))
                .expect("empty env")
                .is_none()
        );
        assert_eq!(
            args.dev_password(Some(String::from("from-env")))
                .expect("env password")
                .expect("some password")
                .expose(),
            "from-env"
        );

        let root = TempDir::new().expect("temp dir");
        let pw_file = root.path().join("dev.pw");
        fs::write(&pw_file, "from-file\n").expect("write password file");
        let with_file = HostArgs {
            dev_password_file: Some(pw_file),
            ..HostArgs::default()
        };
        assert_eq!(
            with_file
                .dev_password(Some(String::from("from-env")))
                .expect("file beats env")
                .expect("some password")
                .expose(),
            "from-file"
        );

        let missing_file = HostArgs {
            dev_password_file: Some(root.path().join("missing.pw")),
            ..HostArgs::default()
        };
        assert_eq!(
            missing_file
                .dev_password(None)
                .expect_err("missing file")
                .kind(),
            ErrorKind::Usage
        );

        let with_sideload = HostArgs {
            sideload: Some(root.path().join("channel.zip")),
            ..HostArgs::default()
        };
        let err = with_sideload
            .dev_password(None)
            .expect_err("sideload without password");
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert!(err.message().contains("--dev-password-file"));
    }

    #[test]
    fn param_needs_launch() {
        let args = HostArgs {
            params: vec![(String::from("a"), String::from("b"))],
            ..HostArgs::default()
        };
        let err = args
            .session_options("box-1", None, None)
            .expect_err("param without launch");
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert_eq!(err.message(), "--param needs --launch");
    }

    #[test]
    fn api_choice_default_listen_and_off() {
        let default_choice = HostArgs::default().api_choice().expect("default choice");
        assert_eq!(
            default_choice,
            ApiChoice::Listen(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        );

        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 7101);
        let listen = HostArgs {
            api_listen: Some(addr),
            ..HostArgs::default()
        }
        .api_choice()
        .expect("listen choice");
        assert_eq!(listen, ApiChoice::Listen(addr));

        let off = HostArgs {
            no_api: true,
            ..HostArgs::default()
        }
        .api_choice()
        .expect("off choice");
        assert_eq!(off, ApiChoice::Off);
    }

    #[cfg(feature = "gui")]
    #[test]
    fn window_defaults_copy_expected_fields() {
        let args = HostArgs {
            keep_running: true,
            idle_stop: Some(Duration::from_secs(300)),
            no_video: true,
            allow_protected: true,
            ..HostArgs::default()
        };
        let defaults = args.window_defaults();
        assert!(defaults.keep_running);
        assert_eq!(defaults.idle_stop, Some(Duration::from_secs(300)));
        assert!(!defaults.video.enabled);
        assert!(defaults.video.audio);
        assert!(defaults.start.allow_protected);
    }

    #[test]
    fn serve_options_keep_audio_off() {
        let (_root, config) = load_config(None);
        let host = HostArgs::default()
            .to_options("box-1", &config, None)
            .expect("host options");
        assert!(!host.window);
        assert!(!host.session.video.audio);
    }

    #[cfg(feature = "gui")]
    #[test]
    fn window_audio_options_and_mute_flag() {
        use clap::Parser as _;

        use super::with_window_audio;
        use crate::cli::{Cli, Command};

        let base = HostArgs::default()
            .session_options("box-1", None, None)
            .expect("session options");
        assert!(!base.video.audio);
        let with_audio = with_window_audio(base.clone());
        assert!(with_audio.video.audio);
        assert_eq!(with_audio.device, base.device);
        assert_eq!(with_audio.mode, base.mode);
        assert_eq!(with_audio.video.enabled, base.video.enabled);

        let defaults = HostArgs::default().window_defaults();
        assert!(defaults.video.audio);
        assert!(defaults.video.enabled);

        let cli = Cli::try_parse_from(["roku-vision", "open", "box-1", "--mute"])
            .expect("parse open --mute");
        let Some(Command::Open(args)) = cli.command else {
            panic!("expected Command::Open");
        };
        assert!(args.mute);

        let cli_default =
            Cli::try_parse_from(["roku-vision", "open", "box-1"]).expect("parse open");
        let Some(Command::Open(args_default)) = cli_default.command else {
            panic!("expected Command::Open");
        };
        assert!(!args_default.mute);
    }
}
