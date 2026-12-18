//! Token resolution, expiry checks, login, status, and logout.

use std::fs;
use std::path::Path;
use std::time::SystemTime;

use rce_client::{EXPIRY_WARNING, Secret, TokenExpiry, check_expiry};
use serde::Serialize;

use crate::account::{self, AccountOptions};
use crate::time::format_timestamp;
use crate::token_store::TokenStore;
use crate::views::{
    AuthStatus, ExpiryState, LogoutOutcome, Notice, NoticeCode, OrganisationView, TokenExpiryView,
    UserView,
};
use crate::{Error, ErrorKind, Result};

/// The environment variable that supplies a personal access token.
pub const TOKEN_ENV: &str = "RCE_TOKEN";

const SECONDS_PER_DAY: u64 = 24 * 60 * 60;

/// The source that supplied a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenSource {
    /// Read from the path given by `--token-file`.
    TokenFile,
    /// Read from `RCE_TOKEN`.
    Environment,
    /// Read from the configured [`TokenStore`].
    KeyStore,
}

/// A resolved token together with its source.
#[derive(Debug, Clone)]
pub struct ResolvedToken {
    /// The personal access token.
    pub token: Secret,
    /// Where the token came from.
    pub source: TokenSource,
}

/// External token inputs that the surface passes into [`resolve_token`].
#[derive(Debug, Clone, Default)]
pub struct TokenInputs<'a> {
    /// The path passed to `--token-file`.
    pub token_file: Option<&'a Path>,
    /// The value of `RCE_TOKEN`.
    pub env_token: Option<String>,
}

/// Resolve a token in order: `--token-file`, `RCE_TOKEN`, then `store`.
///
/// An empty `RCE_TOKEN` counts as not set. An empty token file is an `Auth` error.
pub fn resolve_token(
    inputs: &TokenInputs<'_>,
    store: &dyn TokenStore,
    profile: &str,
) -> Result<ResolvedToken> {
    if let Some(path) = inputs.token_file {
        let token = read_token_file(path)?;
        return Ok(ResolvedToken {
            token,
            source: TokenSource::TokenFile,
        });
    }

    if let Some(raw) = inputs.env_token.as_deref() {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Ok(ResolvedToken {
                token: Secret::new(trimmed),
                source: TokenSource::Environment,
            });
        }
    }

    if let Some(token) = store.load(profile)? {
        return Ok(ResolvedToken {
            token,
            source: TokenSource::KeyStore,
        });
    }

    Err(Error::new(
        ErrorKind::Auth,
        "no token is set; run 'roku-vision auth login', set RCE_TOKEN, or pass --token-file",
    ))
}

/// Read and trim a token from `path`.
pub fn read_token_file(path: &Path) -> Result<Secret> {
    let raw = fs::read_to_string(path).map_err(|err| {
        Error::new(
            ErrorKind::Auth,
            format!("cannot read token file {}: {err}", path.display()),
        )
        .with_source(err)
    })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::new(
            ErrorKind::Auth,
            format!("the token file {} is empty", path.display()),
        ));
    }
    Ok(Secret::new(trimmed))
}

/// Check `token` expiry against `now`.
///
/// An expired token returns an `Auth` error. A token that expires soon returns a notice.
pub fn check_token(token: &Secret, now: SystemTime) -> Result<Option<Notice>> {
    match check_expiry(token, now, EXPIRY_WARNING) {
        TokenExpiry::Expired { expires_at } => {
            let date = format_timestamp(expires_at);
            Err(Error::new(
                ErrorKind::Auth,
                format!("the token expired at {date}"),
            ))
        }
        TokenExpiry::Soon { expires_at } => {
            let date = format_timestamp(expires_at);
            let days = whole_days_until(now, expires_at);
            let unit = if days == 1 { "day" } else { "days" };
            Ok(Some(Notice {
                code: NoticeCode::TokenExpiresSoon,
                message: format!("the token expires at {date} ({days} {unit} left)"),
            }))
        }
        TokenExpiry::Valid { .. } | TokenExpiry::Unknown => Ok(None),
    }
}

/// Build a [`TokenExpiryView`] for `token` at `now`.
pub fn expiry_view(token: &Secret, now: SystemTime) -> TokenExpiryView {
    match check_expiry(token, now, EXPIRY_WARNING) {
        TokenExpiry::Valid { expires_at } => TokenExpiryView {
            state: ExpiryState::Valid,
            expires_at: Some(format_timestamp(expires_at)),
            days_left: Some(whole_days_until(now, expires_at)),
        },
        TokenExpiry::Soon { expires_at } => TokenExpiryView {
            state: ExpiryState::Soon,
            expires_at: Some(format_timestamp(expires_at)),
            days_left: Some(whole_days_until(now, expires_at)),
        },
        TokenExpiry::Expired { expires_at } => TokenExpiryView {
            state: ExpiryState::Expired,
            expires_at: Some(format_timestamp(expires_at)),
            days_left: Some(whole_days_until(now, expires_at)),
        },
        TokenExpiry::Unknown => TokenExpiryView {
            state: ExpiryState::Unknown,
            expires_at: None,
            days_left: None,
        },
    }
}

/// Verify `token` against RCE and save it in `store` for `options.profile`.
pub async fn login(
    token: Secret,
    store: &dyn TokenStore,
    options: &AccountOptions,
    now: SystemTime,
) -> Result<AuthStatus> {
    let _ = check_token(&token, now)?;
    let api = account::client(token.clone(), options)?;
    let user = api.user_me().await?;
    store.save(&options.profile, &token)?;
    Ok(AuthStatus {
        profile: options.profile.clone(),
        source: TokenSource::KeyStore,
        user: UserView::from(&user),
        organisation: OrganisationView::from(&user),
        token: expiry_view(&token, now),
    })
}

/// Verify `resolved` against RCE and return the authentication status.
pub async fn status(
    resolved: ResolvedToken,
    options: &AccountOptions,
    now: SystemTime,
) -> Result<AuthStatus> {
    let _ = check_token(&resolved.token, now)?;
    let api = account::client(resolved.token.clone(), options)?;
    let user = api.user_me().await?;
    Ok(AuthStatus {
        profile: options.profile.clone(),
        source: resolved.source,
        user: UserView::from(&user),
        organisation: OrganisationView::from(&user),
        token: expiry_view(&resolved.token, now),
    })
}

/// Remove the stored token for `profile` from `store`.
pub fn logout(store: &dyn TokenStore, profile: &str) -> Result<LogoutOutcome> {
    let removed = store.remove(profile)?;
    Ok(LogoutOutcome {
        profile: profile.to_owned(),
        removed,
    })
}

fn whole_days_until(now: SystemTime, expires_at: SystemTime) -> i64 {
    if let Ok(ahead) = expires_at.duration_since(now) {
        return i64::try_from(ahead.as_secs() / SECONDS_PER_DAY).unwrap_or(i64::MAX);
    }
    if let Ok(behind) = now.duration_since(expires_at) {
        let secs = behind.as_secs();
        let days = secs / SECONDS_PER_DAY;
        let has_remainder = !secs.is_multiple_of(SECONDS_PER_DAY) || behind.subsec_nanos() > 0;
        let total = if has_remainder {
            days.saturating_add(1)
        } else {
            days
        };
        return -i64::try_from(total).unwrap_or(i64::MAX);
    }
    0
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, UNIX_EPOCH};

    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use rce_client::Secret;
    use tempfile::TempDir;

    use super::{
        SECONDS_PER_DAY, TokenInputs, TokenSource, check_token, expiry_view, resolve_token,
    };
    use crate::ErrorKind;
    use crate::token_store::{MemoryStore, TokenStore as _};
    use crate::views::{ExpiryState, NoticeCode};

    const NOW_SECS: u64 = 1_767_225_600; // 2026-01-01T00:00:00Z

    fn make_jwt(exp_secs: u64) -> Secret {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(format!(r#"{{"exp":{exp_secs}}}"#));
        Secret::new(format!("{header}.{payload}.sig"))
    }

    /// A key store that fails on each call, as the macOS Keychain can for a new build.
    struct FailedStore;

    impl crate::token_store::TokenStore for FailedStore {
        fn load(&self, _profile: &str) -> crate::Result<Option<Secret>> {
            Err(crate::Error::new(
                ErrorKind::Store,
                "the key store refused the read",
            ))
        }
        fn save(&self, _profile: &str, _token: &Secret) -> crate::Result<()> {
            Err(crate::Error::new(
                ErrorKind::Store,
                "the key store refused the write",
            ))
        }
        fn remove(&self, _profile: &str) -> crate::Result<bool> {
            Err(crate::Error::new(
                ErrorKind::Store,
                "the key store refused the delete",
            ))
        }
        fn name(&self) -> &'static str {
            "failed"
        }
    }

    #[test]
    fn resolve_token_skips_a_failed_store() {
        // Risk R10: `RCE_TOKEN` and `--token-file` work when the key store fails.
        let dir = TempDir::new().expect("temp dir");
        let file_path = dir.path().join("token.txt");
        fs::write(&file_path, "file-token\n").expect("write token file");

        let from_file = resolve_token(
            &TokenInputs {
                token_file: Some(&file_path),
                env_token: None,
            },
            &FailedStore,
            "default",
        )
        .expect("the token file works with a failed store");
        assert_eq!(from_file.source, TokenSource::TokenFile);

        let from_env = resolve_token(
            &TokenInputs {
                token_file: None,
                env_token: Some(String::from("env-token")),
            },
            &FailedStore,
            "default",
        )
        .expect("RCE_TOKEN works with a failed store");
        assert_eq!(from_env.source, TokenSource::Environment);
        assert_eq!(from_env.token.expose(), "env-token");

        let no_source = resolve_token(&TokenInputs::default(), &FailedStore, "default")
            .expect_err("the failed store gives its error");
        assert_eq!(no_source.kind(), ErrorKind::Store);
    }

    #[test]
    fn resolve_token_follows_source_order() {
        let dir = TempDir::new().expect("temp dir");
        let file_path = dir.path().join("token.txt");
        fs::write(&file_path, "  file-token \n").expect("write token file");

        let store = MemoryStore::default();
        store
            .save("default", &Secret::new("store-token"))
            .expect("save store token");

        let from_file = resolve_token(
            &TokenInputs {
                token_file: Some(&file_path),
                env_token: Some(String::from("env-token")),
            },
            &store,
            "default",
        )
        .expect("resolve from file");
        assert_eq!(from_file.source, TokenSource::TokenFile);
        assert_eq!(from_file.token.expose(), "file-token");

        let from_env = resolve_token(
            &TokenInputs {
                token_file: None,
                env_token: Some(String::from("  env-token  ")),
            },
            &store,
            "default",
        )
        .expect("resolve from env");
        assert_eq!(from_env.source, TokenSource::Environment);
        assert_eq!(from_env.token.expose(), "env-token");

        let skipped_empty_env = resolve_token(
            &TokenInputs {
                token_file: None,
                env_token: Some(String::from("   ")),
            },
            &store,
            "default",
        )
        .expect("resolve from store");
        assert_eq!(skipped_empty_env.source, TokenSource::KeyStore);
        assert_eq!(skipped_empty_env.token.expose(), "store-token");
    }

    #[test]
    fn resolve_token_refuses_empty_file_and_missing_source() {
        let dir = TempDir::new().expect("temp dir");
        let empty_path = dir.path().join("empty.txt");
        fs::write(&empty_path, " \n\t ").expect("write empty file");
        let store = MemoryStore::default();

        let empty_err = resolve_token(
            &TokenInputs {
                token_file: Some(&empty_path),
                env_token: Some(String::from("env-token")),
            },
            &store,
            "default",
        )
        .expect_err("empty file");
        assert_eq!(empty_err.kind(), ErrorKind::Auth);

        let missing_err =
            resolve_token(&TokenInputs::default(), &store, "default").expect_err("no source");
        assert_eq!(missing_err.kind(), ErrorKind::Auth);
        assert!(missing_err.message().contains("auth login"));
    }

    #[test]
    fn expiry_view_and_check_token_for_jwt_states() {
        let now = UNIX_EPOCH + Duration::from_secs(NOW_SECS);

        let valid = make_jwt(NOW_SECS + 30 * SECONDS_PER_DAY);
        let valid_view = expiry_view(&valid, now);
        assert_eq!(valid_view.state, ExpiryState::Valid);
        assert_eq!(valid_view.days_left, Some(30));
        assert!(valid_view.expires_at.is_some());
        assert_eq!(check_token(&valid, now).expect("valid token"), None);

        let soon = make_jwt(NOW_SECS + 3 * SECONDS_PER_DAY);
        let soon_view = expiry_view(&soon, now);
        assert_eq!(soon_view.state, ExpiryState::Soon);
        assert_eq!(soon_view.days_left, Some(3));
        let notice = check_token(&soon, now)
            .expect("soon token")
            .expect("notice");
        assert_eq!(notice.code, NoticeCode::TokenExpiresSoon);
        assert!(notice.message.contains("3 days"));
        assert!(
            notice
                .message
                .contains(soon_view.expires_at.as_deref().unwrap())
        );

        let expired = make_jwt(NOW_SECS - 10);
        let expired_view = expiry_view(&expired, now);
        assert_eq!(expired_view.state, ExpiryState::Expired);
        assert_eq!(expired_view.days_left, Some(-1));
        let expired_err = check_token(&expired, now).expect_err("expired token");
        assert_eq!(expired_err.kind(), ErrorKind::Auth);
        assert!(
            expired_err
                .message()
                .contains(expired_view.expires_at.as_deref().unwrap())
        );

        let unknown = Secret::new("not-a-jwt");
        let unknown_view = expiry_view(&unknown, now);
        assert_eq!(unknown_view.state, ExpiryState::Unknown);
        assert_eq!(unknown_view.expires_at, None);
        assert_eq!(unknown_view.days_left, None);
        assert_eq!(check_token(&unknown, now).expect("unknown token"), None);
    }
}
