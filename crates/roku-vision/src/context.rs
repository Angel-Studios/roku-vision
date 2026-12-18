//! Load configuration, resolve tokens, and construct [`rv_engine::Account`].

use std::env;
use std::path::PathBuf;
use std::time::SystemTime;

use rv_api::{ApiClient, InstanceDir, find_host};
use rv_engine::auth::{ResolvedToken, TOKEN_ENV, TokenInputs, check_token, resolve_token};
use rv_engine::config::{MAX_RUNTIME_ENV, PROFILE_ENV};
use rv_engine::{
    Account, Config, ConfigInputs, Control, ControlOptions, Error, ErrorKind, MediaTarget, Paths,
    Result, TokenStore,
};

use crate::cli::{GlobalArgs, TargetArgs};
use crate::output::Output;

/// Resolved runtime context for one command execution.
pub(crate) struct Context {
    pub(crate) config: Config,
    pub(crate) token_file: Option<PathBuf>,
}

impl Context {
    /// Load paths and configuration, and emit configuration notices.
    pub(crate) fn load(global: GlobalArgs, output: &Output) -> Result<Self> {
        let paths = Paths::resolve(&|key| env::var_os(key))?;
        let cwd = env::current_dir().map_err(|err| {
            Error::new(
                ErrorKind::Config,
                format!("cannot read the current folder: {err}"),
            )
        })?;
        let inputs = ConfigInputs {
            profile_arg: global.profile,
            profile_env: env::var(PROFILE_ENV).ok(),
            max_runtime_env: env::var(MAX_RUNTIME_ENV).ok(),
            cwd,
        };
        let config = Config::load(paths, &inputs)?;
        output.notices(&config.notices());
        Ok(Self {
            config,
            token_file: global.token_file,
        })
    }

    /// Create the configured token store backend.
    pub(crate) fn token_store(&self) -> Box<dyn TokenStore> {
        self.config.token_store()
    }

    /// Resolve a token from `--token-file`, `RCE_TOKEN`, or the configured store.
    pub(crate) fn resolve_token(&self) -> Result<ResolvedToken> {
        let store = self.token_store();
        let inputs = TokenInputs {
            token_file: self.token_file.as_deref(),
            env_token: env::var(TOKEN_ENV).ok(),
        };
        resolve_token(&inputs, store.as_ref(), &self.config.profile)
    }

    /// Resolve and check the token, emit any expiry notice, and build [`Account`].
    pub(crate) fn account(&self, output: &Output) -> Result<Account> {
        let resolved = self.resolve_token()?;
        if let Some(notice) = check_token(&resolved.token, SystemTime::now())? {
            output.notice(&notice);
        }
        Account::new(resolved.token, self.config.account_options())
    }

    /// Find a live session host for `target`, unless `--no-host` is set.
    ///
    /// Emit any `stale_instance` notice to stderr through `output`.
    pub(crate) async fn host(
        &self,
        target: &TargetArgs,
        output: &Output,
    ) -> Result<Option<ApiClient>> {
        if target.no_host {
            return Ok(None);
        }
        let dir = InstanceDir::new(&self.config.paths.state_dir);
        let (found, notices) =
            find_host(&dir, &self.config.profile, target.device.as_deref()).await?;
        output.notices(&notices);
        Ok(found.map(|inst| inst.client))
    }

    /// Find a live session host for `device`, or return `NotFound` when none matches.
    pub(crate) async fn require_host(
        &self,
        device: Option<&str>,
        output: &Output,
    ) -> Result<ApiClient> {
        let dir = InstanceDir::new(&self.config.paths.state_dir);
        let (found, notices) = find_host(&dir, &self.config.profile, device).await?;
        output.notices(&notices);
        found.map(|inst| inst.client).ok_or_else(|| {
            Error::new(
                ErrorKind::NotFound,
                "no session host runs for this profile; start one with roku-vision serve <DEVICE>",
            )
        })
    }

    /// Build [`Account`] and resolve the [`Control`] handle for `target`.
    pub(crate) async fn control(&self, target: &TargetArgs, output: &Output) -> Result<Control> {
        let account = self.account(output)?;
        account
            .control(
                target.device.as_deref(),
                ControlOptions {
                    allow_foreign: target.allow_foreign,
                    allow_protected: target.allow_protected,
                },
            )
            .await
    }

    /// Build [`Account`] and resolve the [`MediaTarget`] handle for `target`.
    pub(crate) async fn media(&self, target: &TargetArgs, output: &Output) -> Result<MediaTarget> {
        let account = self.account(output)?;
        account
            .media(
                target.device.as_deref(),
                ControlOptions {
                    allow_foreign: target.allow_foreign,
                    allow_protected: target.allow_protected,
                },
            )
            .await
    }
}
