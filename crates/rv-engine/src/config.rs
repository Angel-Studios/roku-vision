//! Load and merge the user config file and the project file.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rce_client::Endpoints;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use url::Url;

use crate::account::{AccountOptions, DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use crate::paths::Paths;
use crate::protect::ProtectList;
use crate::time::parse_span;
use crate::token_store::{FileStore, KeyringStore, TokenStore, validate_profile};
use crate::views::{Notice, NoticeCode};
use crate::{Error, ErrorKind, Result};

/// The file name of the project config file.
pub const PROJECT_FILE_NAME: &str = ".roku-vision.toml";

/// The environment variable that sets the default profile name.
pub const PROFILE_ENV: &str = "ROKU_VISION_PROFILE";

/// The environment variable that sets the default maximum run time.
pub const MAX_RUNTIME_ENV: &str = "ROKU_VISION_MAX_RUNTIME";

const DEFAULT_PROFILE: &str = "default";
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// The parsed contents of `<config>/config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserConfig {
    /// The default profile name.
    pub profile: Option<String>,
    /// The default maximum run time of a start, for example `"60m"`.
    pub max_runtime: Option<String>,
    /// Wildcard patterns of protected device names.
    #[serde(default)]
    pub protect: Vec<String>,
    /// Developer options for local development and tests.
    #[serde(default)]
    pub developer: DeveloperOptions,
}

/// Developer options inside the user config file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeveloperOptions {
    /// An override server URL for tests.
    pub server_url: Option<String>,
    /// The token store backend.
    pub key_store: Option<KeyStoreKind>,
    /// Optional folder where `rce-client` records API answers.
    pub record_dir: Option<PathBuf>,
}

/// The token store backend selection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyStoreKind {
    /// The key store of the operating system.
    #[default]
    Os,
    /// The developer file store under the data folder.
    File,
}

/// The parsed contents of `.roku-vision.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectFile {
    /// Wildcard patterns of protected device names.
    #[serde(default)]
    pub protect: Vec<String>,
    /// Named session presets.
    #[serde(default)]
    pub presets: BTreeMap<String, Preset>,
}

/// A named preset in `.roku-vision.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    /// The device name or ID.
    pub device: Option<String>,
    /// The snapshot name, ID, or `live`.
    pub snapshot: Option<String>,
    /// The firmware name, family, or ID.
    pub firmware: Option<String>,
    /// The maximum run time, for example `"30m"`.
    pub max_runtime: Option<String>,
}

/// External values that the surface passes into [`Config::load`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigInputs {
    /// The `--profile` command-line argument.
    pub profile_arg: Option<String>,
    /// The value of `ROKU_VISION_PROFILE`.
    pub profile_env: Option<String>,
    /// The value of `ROKU_VISION_MAX_RUNTIME`.
    pub max_runtime_env: Option<String>,
    /// The current working folder for the project file search.
    pub cwd: PathBuf,
}

/// The resolved configuration from all sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The resolved config, state, and data folders.
    pub paths: Paths,
    /// The selected profile name.
    pub profile: String,
    /// The default maximum run time of a start.
    pub default_max_runtime: Duration,
    /// The combined protect list from the project file and the user config.
    pub protect: ProtectList,
    /// The developer test server URL, if set.
    pub server_url: Option<Url>,
    /// The selected token store backend.
    pub key_store: KeyStoreKind,
    /// Optional folder where `rce-client` records API answers.
    pub record_dir: Option<PathBuf>,
    /// The validated presets from the project file.
    pub presets: BTreeMap<String, Preset>,
    /// The path to the user config file, when it exists.
    pub user_config_file: Option<PathBuf>,
    /// The path to the project file, when found.
    pub project_file: Option<PathBuf>,
}

impl Config {
    /// Load and merge the user config, the project file, and `inputs`.
    pub fn load(paths: Paths, inputs: &ConfigInputs) -> Result<Self> {
        let user_path = paths.user_config_file();
        let (user_config, user_config_file) = match read_toml_optional::<UserConfig>(&user_path)? {
            Some(config) => (config, Some(user_path)),
            None => (UserConfig::default(), None),
        };

        let project_file = find_project_file(&inputs.cwd);
        let project = match &project_file {
            Some(path) => read_toml::<ProjectFile>(path)?,
            None => ProjectFile::default(),
        };

        let profile = non_empty(inputs.profile_arg.as_deref())
            .or_else(|| non_empty(inputs.profile_env.as_deref()))
            .or(user_config.profile.as_deref())
            .unwrap_or(DEFAULT_PROFILE)
            .to_owned();
        validate_profile(&profile)?;

        let default_max_runtime = if let Some(raw) = non_empty(inputs.max_runtime_env.as_deref()) {
            parse_span(raw).map_err(|err| {
                Error::new(ErrorKind::Usage, format!("{MAX_RUNTIME_ENV}: {err}")).with_source(err)
            })?
        } else if let Some(raw) = user_config.max_runtime.as_deref() {
            let source_path = user_config_file
                .as_deref()
                .map_or_else(|| paths.user_config_file(), Path::to_path_buf);
            parse_span(raw).map_err(|err| {
                Error::new(
                    ErrorKind::Config,
                    format!("{}: {err}", source_path.display()),
                )
                .with_source(err)
            })?
        } else {
            DEFAULT_MAX_RUNTIME
        };

        let mut combined = Vec::new();
        let mut seen = HashSet::new();
        for pattern in project.protect.into_iter().chain(user_config.protect) {
            if seen.insert(pattern.clone()) {
                combined.push(pattern);
            }
        }
        let protect = ProtectList::new(combined)?;

        let server_url = match user_config.developer.server_url.as_deref() {
            Some(raw) => {
                let source_path = user_config_file
                    .as_deref()
                    .map_or_else(|| paths.user_config_file(), Path::to_path_buf);
                let parsed = Url::parse(raw).map_err(|err| {
                    Error::new(
                        ErrorKind::Config,
                        format!("{}: server_url is not valid: {err}", source_path.display()),
                    )
                    .with_source(err)
                })?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err(Error::new(
                        ErrorKind::Config,
                        format!(
                            "{}: server_url must use the http or https scheme",
                            source_path.display()
                        ),
                    ));
                }
                Some(parsed)
            }
            None => None,
        };

        let key_store = user_config.developer.key_store.unwrap_or_default();
        let record_dir = user_config.developer.record_dir;

        if let Some(project_path) = &project_file {
            for (name, preset) in &project.presets {
                if let Some(raw) = preset.max_runtime.as_deref() {
                    parse_span(raw).map_err(|err| {
                        Error::new(
                            ErrorKind::Config,
                            format!("{}: preset '{name}': {err}", project_path.display()),
                        )
                        .with_source(err)
                    })?;
                }
            }
        }

        Ok(Self {
            paths,
            profile,
            default_max_runtime,
            protect,
            server_url,
            key_store,
            record_dir,
            presets: project.presets,
            user_config_file,
            project_file,
        })
    }

    /// Build [`AccountOptions`] from this configuration.
    pub fn account_options(&self) -> AccountOptions {
        let endpoints = self
            .server_url
            .clone()
            .map_or_else(Endpoints::production, Endpoints::test_server);
        AccountOptions {
            endpoints,
            profile: self.profile.clone(),
            protect: self.protect.clone(),
            default_max_runtime: self.default_max_runtime,
            journal_path: self.paths.journal_file(),
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            poll_interval: DEFAULT_POLL_INTERVAL,
            start_run_wait: START_RUN_WAIT,
            record_dir: self.record_dir.clone(),
        }
    }

    /// Create the configured [`TokenStore`] backend.
    pub fn token_store(&self) -> Box<dyn TokenStore> {
        match self.key_store {
            KeyStoreKind::Os => Box::new(KeyringStore),
            KeyStoreKind::File => Box::new(FileStore::new(self.paths.dev_token_dir())),
        }
    }

    /// Return notices for this configuration, such as a test server override or a record folder.
    pub fn notices(&self) -> Vec<Notice> {
        let mut notices = Vec::new();
        if let Some(url) = &self.server_url {
            notices.push(Notice {
                code: NoticeCode::TestServer,
                message: format!("the program uses the test server {url}"),
            });
        }
        if let Some(dir) = &self.record_dir {
            notices.push(Notice {
                code: NoticeCode::Recording,
                message: format!("the program records API answers to {}", dir.display()),
            });
        }
        notices
    }
}

/// Find `.roku-vision.toml` in `start` or in the nearest parent folder.
pub fn find_project_file(start: &Path) -> Option<PathBuf> {
    for dir in start.ancestors() {
        let candidate = dir.join(PROJECT_FILE_NAME);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

fn read_toml_optional<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read_to_string(path) {
        Ok(content) => parse_toml(path, &content).map(Some),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Error::new(
            ErrorKind::Config,
            format!("cannot read {}: {err}", path.display()),
        )
        .with_source(err)),
    }
}

fn read_toml<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let content = fs::read_to_string(path).map_err(|err| {
        Error::new(
            ErrorKind::Config,
            format!("cannot read {}: {err}", path.display()),
        )
        .with_source(err)
    })?;
    parse_toml(path, &content)
}

fn parse_toml<T: DeserializeOwned>(path: &Path, content: &str) -> Result<T> {
    toml::from_str(content).map_err(|err| {
        Error::new(
            ErrorKind::Config,
            format!("cannot parse {}: {err}", path.display()),
        )
        .with_source(err)
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use rce_client::Endpoints;
    use tempfile::TempDir;

    use super::{
        Config, ConfigInputs, KeyStoreKind, MAX_RUNTIME_ENV, PROJECT_FILE_NAME, find_project_file,
    };
    use crate::ErrorKind;
    use crate::paths::Paths;
    use crate::views::NoticeCode;

    struct TestEnv {
        _root: TempDir,
        paths: Paths,
        work: PathBuf,
    }

    impl TestEnv {
        fn new() -> Self {
            let root = TempDir::new().expect("temp root");
            let config_dir = root.path().join("config");
            let state_dir = root.path().join("state");
            let data_dir = root.path().join("data");
            let work = root.path().join("work");
            fs::create_dir_all(&config_dir).expect("config dir");
            fs::create_dir_all(&state_dir).expect("state dir");
            fs::create_dir_all(&data_dir).expect("data dir");
            fs::create_dir_all(&work).expect("work dir");
            Self {
                _root: root,
                paths: Paths {
                    config_dir,
                    state_dir,
                    data_dir,
                },
                work,
            }
        }

        fn write_user(&self, body: &str) {
            fs::write(self.paths.user_config_file(), body).expect("write user config");
        }

        fn write_project(&self, dir: &Path, body: &str) -> PathBuf {
            fs::create_dir_all(dir).expect("project dir");
            let path = dir.join(PROJECT_FILE_NAME);
            fs::write(&path, body).expect("write project file");
            path
        }

        fn inputs(&self) -> ConfigInputs {
            ConfigInputs {
                cwd: self.work.clone(),
                ..ConfigInputs::default()
            }
        }
    }

    #[test]
    fn defaults_when_no_files_exist() {
        let env = TestEnv::new();
        let config = Config::load(env.paths.clone(), &env.inputs()).expect("load config");
        assert_eq!(config.profile, "default");
        assert_eq!(config.default_max_runtime, Duration::from_secs(3_600));
        assert!(config.protect.is_empty());
        assert_eq!(config.server_url, None);
        assert_eq!(config.key_store, KeyStoreKind::Os);
        assert_eq!(config.record_dir, None);
        assert_eq!(config.user_config_file, None);
    }

    #[test]
    fn profile_source_order() {
        let env = TestEnv::new();
        env.write_project(&env.work, "");

        let default_cfg = Config::load(env.paths.clone(), &env.inputs()).expect("default");
        assert_eq!(default_cfg.profile, "default");

        env.write_user("profile = \"from-file\"\n");
        let file_cfg = Config::load(env.paths.clone(), &env.inputs()).expect("file");
        assert_eq!(file_cfg.profile, "from-file");
        assert_eq!(
            file_cfg.user_config_file,
            Some(env.paths.user_config_file())
        );

        let mut inputs = env.inputs();
        inputs.profile_env = Some(String::new());
        inputs.profile_arg = Some(String::new());
        let empty_cfg = Config::load(env.paths.clone(), &inputs).expect("empty overrides");
        assert_eq!(empty_cfg.profile, "from-file");

        inputs.profile_env = Some(String::from("from-env"));
        let env_cfg = Config::load(env.paths.clone(), &inputs).expect("env");
        assert_eq!(env_cfg.profile, "from-env");

        inputs.profile_arg = Some(String::from("from-arg"));
        let arg_cfg = Config::load(env.paths.clone(), &inputs).expect("arg");
        assert_eq!(arg_cfg.profile, "from-arg");
    }

    #[test]
    fn max_runtime_source_order() {
        let env = TestEnv::new();
        env.write_project(&env.work, "");

        let default_cfg = Config::load(env.paths.clone(), &env.inputs()).expect("default");
        assert_eq!(default_cfg.default_max_runtime, Duration::from_secs(3_600));

        env.write_user("max_runtime = \"45m\"\n");
        let file_cfg = Config::load(env.paths.clone(), &env.inputs()).expect("file");
        assert_eq!(file_cfg.default_max_runtime, Duration::from_secs(2_700));

        let mut inputs = env.inputs();
        inputs.max_runtime_env = Some(String::new());
        let empty_cfg = Config::load(env.paths.clone(), &inputs).expect("empty env");
        assert_eq!(empty_cfg.default_max_runtime, Duration::from_secs(2_700));

        inputs.max_runtime_env = Some(String::from("15m"));
        let env_cfg = Config::load(env.paths.clone(), &inputs).expect("env");
        assert_eq!(env_cfg.default_max_runtime, Duration::from_secs(900));
    }

    #[test]
    fn refuses_unknown_key_in_user_config() {
        let env = TestEnv::new();
        env.write_user("unknown_key = true\n");
        let err = Config::load(env.paths.clone(), &env.inputs()).expect_err("unknown key");
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains("config.toml"));
    }

    #[test]
    fn refuses_server_url_and_developer_in_project_file() {
        let env = TestEnv::new();
        let top_dir = env.work.join("top");
        env.write_project(&top_dir, "server_url = \"http://127.0.0.1:4567\"\n");
        let mut inputs = env.inputs();
        inputs.cwd = top_dir;
        let err = Config::load(env.paths.clone(), &inputs).expect_err("top-level server_url");
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains(PROJECT_FILE_NAME));

        let dev_dir = env.work.join("dev");
        env.write_project(&dev_dir, "[developer]\nkey_store = \"file\"\n");
        inputs.cwd = dev_dir;
        let err = Config::load(env.paths.clone(), &inputs).expect_err("developer table");
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains(PROJECT_FILE_NAME));
    }

    #[test]
    fn finds_project_file_in_parent_folder() {
        let env = TestEnv::new();
        let project_root = env.work.join("repo");
        let nested = project_root.join("a").join("b");
        fs::create_dir_all(&nested).expect("nested dir");
        let expected = env.write_project(&project_root, "protect = [\"team-*\"]\n");

        assert_eq!(find_project_file(&nested), Some(expected.clone()));

        let mut inputs = env.inputs();
        inputs.cwd = nested;
        let config = Config::load(env.paths.clone(), &inputs).expect("load nested");
        assert_eq!(config.project_file, Some(expected));
        assert_eq!(config.protect.patterns(), ["team-*"]);
    }

    #[test]
    fn protect_union_removes_duplicates_and_keeps_order() {
        let env = TestEnv::new();
        env.write_user("protect = [\"shared-*\", \"user-*\"]\n[developer]\nkey_store = \"file\"\nserver_url = \"http://127.0.0.1:4567\"\n");
        env.write_project(&env.work, "protect = [\"team-*\", \"shared-*\"]\n");

        let config = Config::load(env.paths.clone(), &env.inputs()).expect("load config");
        assert_eq!(config.protect.patterns(), ["team-*", "shared-*", "user-*"]);
        assert_eq!(config.key_store, KeyStoreKind::File);
        assert_eq!(
            config.server_url.as_ref().map(|u| u.as_str()),
            Some("http://127.0.0.1:4567/")
        );
    }

    #[test]
    fn refuses_non_http_server_url() {
        let env = TestEnv::new();
        env.write_user("[developer]\nserver_url = \"ftp://example.com\"\n");
        let err = Config::load(env.paths.clone(), &env.inputs()).expect_err("ftp url");
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains("http"));
    }

    #[test]
    fn refuses_bad_max_runtime_with_expected_kind() {
        let env = TestEnv::new();
        env.write_project(&env.work, "");

        let mut inputs = env.inputs();
        inputs.max_runtime_env = Some(String::from("5d"));
        let env_err = Config::load(env.paths.clone(), &inputs).expect_err("bad env runtime");
        assert_eq!(env_err.kind(), ErrorKind::Usage);
        assert!(env_err.message().contains(MAX_RUNTIME_ENV));

        env.write_user("max_runtime = \"0s\"\n");
        let file_err =
            Config::load(env.paths.clone(), &env.inputs()).expect_err("bad file runtime");
        assert_eq!(file_err.kind(), ErrorKind::Config);
        assert!(file_err.message().contains("config.toml"));
    }

    #[test]
    fn refuses_preset_with_bad_max_runtime() {
        let env = TestEnv::new();
        let dir = env.work.join("preset-check");
        env.write_project(
            &dir,
            "[presets.smoke]\ndevice = \"box-1\"\nmax_runtime = \"9999h\"\n",
        );
        let mut inputs = env.inputs();
        inputs.cwd = dir;

        let err = Config::load(env.paths.clone(), &inputs).expect_err("bad preset runtime");
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains(PROJECT_FILE_NAME));
        assert!(err.message().contains("smoke"));
    }

    #[test]
    fn account_options_and_notices_reflect_server_url() {
        let env = TestEnv::new();
        env.write_project(&env.work, "");

        let default_cfg = Config::load(env.paths.clone(), &env.inputs()).expect("default");
        let default_opts = default_cfg.account_options();
        assert_eq!(default_opts.endpoints, Endpoints::production());
        assert_eq!(default_opts.request_timeout, Duration::from_secs(15));
        assert_eq!(default_opts.poll_interval, Duration::from_secs(1));
        assert_eq!(default_opts.journal_path, env.paths.journal_file());
        assert!(default_cfg.notices().is_empty());
        assert_eq!(default_cfg.token_store().name(), "os");

        env.write_user(
            "[developer]\nserver_url = \"http://127.0.0.1:4567\"\nkey_store = \"file\"\n",
        );
        let test_cfg = Config::load(env.paths.clone(), &env.inputs()).expect("test");
        let test_opts = test_cfg.account_options();
        assert_eq!(
            test_opts.endpoints.core().as_str(),
            "http://127.0.0.1:4567/"
        );
        let notices = test_cfg.notices();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].code, NoticeCode::TestServer);
        assert!(notices[0].message.contains("http://127.0.0.1:4567/"));
        assert_eq!(test_cfg.token_store().name(), "file");
    }

    #[test]
    fn refuses_invalid_profile_in_user_config() {
        let env = TestEnv::new();
        env.write_user("profile = \"bad profile\"\n");
        let err = Config::load(env.paths.clone(), &env.inputs()).expect_err("bad profile");
        assert_eq!(err.kind(), ErrorKind::Usage);
    }

    #[test]
    fn record_dir_from_user_config_emits_notice_and_project_file_is_refused() {
        let env = TestEnv::new();
        let target = env.work.join("raw-records");
        let escaped = target.display().to_string().replace('\\', "\\\\");
        env.write_user(&format!("[developer]\nrecord_dir = \"{escaped}\"\n"));

        let config = Config::load(env.paths.clone(), &env.inputs()).expect("load config");
        assert_eq!(config.record_dir, Some(target.clone()));
        assert_eq!(config.account_options().record_dir, Some(target.clone()));

        let notices = config.notices();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].code, NoticeCode::Recording);
        assert!(notices[0].message.contains(&target.display().to_string()));
        assert_eq!(
            serde_json::to_string(&notices[0].code).expect("serialize notice code"),
            "\"recording\""
        );

        let proj_dir = env.work.join("with-record-dir");
        env.write_project(&proj_dir, "record_dir = \"/tmp/nope\"\n");
        let mut inputs = env.inputs();
        inputs.cwd = proj_dir;
        let err = Config::load(env.paths.clone(), &inputs).expect_err("project record_dir");
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains(PROJECT_FILE_NAME));
    }
}
