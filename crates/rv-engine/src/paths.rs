//! Resolve the config, state, and data folders for `roku-vision`.

use std::ffi::OsString;
use std::path::PathBuf;

use etcetera::app_strategy::{AppStrategy, AppStrategyArgs, choose_native_strategy};

use crate::{Error, ErrorKind, Result};

/// The environment variable that sets the config folder.
pub const CONFIG_DIR_ENV: &str = "ROKU_VISION_CONFIG_DIR";

/// The environment variable that sets the state folder.
pub const STATE_DIR_ENV: &str = "ROKU_VISION_STATE_DIR";

/// The environment variable that sets the data folder.
pub const DATA_DIR_ENV: &str = "ROKU_VISION_DATA_DIR";

const APP_NAME: &str = "roku-vision";

/// The config, state, and data folders of `roku-vision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// The folder that holds the user config file.
    pub config_dir: PathBuf,
    /// The folder that holds runtime state such as the journal.
    pub state_dir: PathBuf,
    /// The folder that holds program data such as developer tokens.
    pub data_dir: PathBuf,
}

impl Paths {
    /// Resolve each folder from `env` or from the native application folders.
    ///
    /// An empty environment value counts as not set.
    pub fn resolve(env: &dyn Fn(&str) -> Option<OsString>) -> Result<Self> {
        let config_override = non_empty_path(env, CONFIG_DIR_ENV);
        let state_override = non_empty_path(env, STATE_DIR_ENV);
        let data_override = non_empty_path(env, DATA_DIR_ENV);

        if let (Some(config_dir), Some(state_dir), Some(data_dir)) =
            (&config_override, &state_override, &data_override)
        {
            return Ok(Self {
                config_dir: config_dir.clone(),
                state_dir: state_dir.clone(),
                data_dir: data_dir.clone(),
            });
        }

        let strategy = choose_native_strategy(AppStrategyArgs {
            top_level_domain: String::new(),
            author: String::new(),
            app_name: String::from(APP_NAME),
        })
        .map_err(|err| {
            Error::new(
                ErrorKind::Config,
                format!("cannot find the home folder: {err}"),
            )
            .with_source(err)
        })?;

        let config_dir = config_override.unwrap_or_else(|| strategy.config_dir());
        let data_dir = data_override.unwrap_or_else(|| strategy.data_dir());
        let state_dir = state_override.unwrap_or_else(|| {
            strategy
                .state_dir()
                .unwrap_or_else(|| strategy.data_dir().join("state"))
        });

        Ok(Self {
            config_dir,
            state_dir,
            data_dir,
        })
    }

    /// Return the path to `config.toml` in the config folder.
    pub fn user_config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    /// Return the path to `journal.json` in the state folder.
    pub fn journal_file(&self) -> PathBuf {
        self.state_dir.join("journal.json")
    }

    /// Return the path to `dev-tokens` in the data folder.
    pub fn dev_token_dir(&self) -> PathBuf {
        self.data_dir.join("dev-tokens")
    }
}

fn non_empty_path(env: &dyn Fn(&str) -> Option<OsString>, name: &str) -> Option<PathBuf> {
    env(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use tempfile::TempDir;

    use super::{CONFIG_DIR_ENV, DATA_DIR_ENV, Paths, STATE_DIR_ENV};

    /// True when a component of `path` names the app. Linux and macOS end the path with
    /// the app folder; Windows adds `config` or `data` below it.
    fn contains_app_name(path: &Path) -> bool {
        path.components()
            .filter_map(|part| part.as_os_str().to_str())
            .any(|name| name.contains("roku-vision"))
    }

    #[test]
    fn env_variables_override_each_folder() {
        let config = TempDir::new().expect("temp config dir");
        let state = TempDir::new().expect("temp state dir");
        let data = TempDir::new().expect("temp data dir");

        let paths = Paths::resolve(&|key| match key {
            CONFIG_DIR_ENV => Some(config.path().as_os_str().to_os_string()),
            STATE_DIR_ENV => Some(state.path().as_os_str().to_os_string()),
            DATA_DIR_ENV => Some(data.path().as_os_str().to_os_string()),
            _ => None,
        })
        .expect("resolve paths");

        assert_eq!(paths.config_dir, config.path());
        assert_eq!(paths.state_dir, state.path());
        assert_eq!(paths.data_dir, data.path());
        assert_eq!(paths.user_config_file(), config.path().join("config.toml"));
        assert_eq!(paths.journal_file(), state.path().join("journal.json"));
        assert_eq!(paths.dev_token_dir(), data.path().join("dev-tokens"));
    }

    #[test]
    fn empty_env_variables_fall_back_to_defaults() {
        let defaults = Paths::resolve(&|_| None).expect("resolve default paths");
        let with_empty = Paths::resolve(&|key| match key {
            CONFIG_DIR_ENV | STATE_DIR_ENV | DATA_DIR_ENV => Some(OsString::new()),
            _ => None,
        })
        .expect("resolve paths with empty values");

        assert_eq!(with_empty, defaults);
    }

    #[test]
    fn default_paths_contain_app_name() {
        let paths = Paths::resolve(&|_| None).expect("resolve default paths");

        assert!(
            contains_app_name(&paths.config_dir),
            "config_dir: {}",
            paths.config_dir.display()
        );
        assert!(
            contains_app_name(&paths.data_dir),
            "data_dir: {}",
            paths.data_dir.display()
        );

        let state_ok = contains_app_name(&paths.state_dir)
            || (paths.state_dir.file_name().and_then(|n| n.to_str()) == Some("state")
                && paths.state_dir.parent().is_some_and(contains_app_name));
        assert!(state_ok, "state_dir: {}", paths.state_dir.display());
    }
}
