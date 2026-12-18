//! Lazy account cache that drops the stored account on an `auth` error.

use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex};

use rv_engine::{Account, ErrorKind, Result};

/// Makes an `Account` for an account tool. The binary resolves the token at each call.
pub type AccountSource = Arc<dyn Fn() -> Result<Account> + Send + Sync>;

/// Holds an [`AccountSource`] and one cached [`Account`].
pub(crate) struct AccountCell {
    source: AccountSource,
    stored: Mutex<Option<Arc<Account>>>,
}

impl fmt::Debug for AccountCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let has_stored = self
            .stored
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_some();
        f.debug_struct("AccountCell")
            .field("stored", &has_stored)
            .finish_non_exhaustive()
    }
}

impl AccountCell {
    /// Create a cell with no stored account.
    pub(crate) fn new(source: AccountSource) -> Self {
        Self {
            source,
            stored: Mutex::new(None),
        }
    }

    /// Return the stored account, or call the source and store the new account.
    pub(crate) fn get(&self) -> Result<Arc<Account>> {
        let mut guard = self
            .stored
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(account) = guard.as_ref() {
            return Ok(Arc::clone(account));
        }
        let account = Arc::new((self.source)()?);
        *guard = Some(Arc::clone(&account));
        Ok(account)
    }

    /// Run an async operation with the cached account.
    ///
    /// Drop the stored account when the operation returns an error of kind `auth`.
    pub(crate) async fn run<T, F, Fut>(&self, op: F) -> Result<T>
    where
        F: FnOnce(Arc<Account>) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let account = self.get()?;
        let outcome = op(Arc::clone(&account)).await;
        if let Err(ref err) = outcome
            && err.kind() == ErrorKind::Auth
        {
            let mut guard = self
                .stored
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if guard
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &account))
            {
                *guard = None;
            }
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
    use rv_engine::{Account, AccountOptions, Endpoints, Error, ErrorKind, ProtectList, Secret};

    use super::{AccountCell, AccountSource};

    fn test_account(token: &str) -> Account {
        rv_engine::install_crypto_provider();
        let options = AccountOptions {
            endpoints: Endpoints::test_server(
                "http://127.0.0.1:1".parse().expect("valid local URL"),
            ),
            profile: String::from("default"),
            protect: ProtectList::default(),
            default_max_runtime: DEFAULT_MAX_RUNTIME,
            journal_path: PathBuf::from("/nonexistent/journal.json"),
            request_timeout: Duration::from_secs(5),
            poll_interval: Duration::from_millis(20),
            start_run_wait: START_RUN_WAIT,
            record_dir: None,
        };
        Account::new(Secret::new(token), options).expect("create test account")
    }

    #[tokio::test]
    async fn reuses_stored_account_across_calls() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let source: AccountSource = Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(test_account("fake-token-1"))
        });
        let cell = AccountCell::new(source);

        let first = cell.get().expect("first get");
        let second = cell.get().expect("second get");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let value = cell
            .run(|account| async move {
                assert!(Arc::ptr_eq(&first, &account));
                Ok(42_u32)
            })
            .await
            .expect("run");
        assert_eq!(value, 42);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn auth_error_drops_stored_account() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let source: AccountSource = Arc::new(move || {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            Ok(test_account(&format!("fake-token-{n}")))
        });
        let cell = AccountCell::new(source);

        let err = cell
            .run::<(), _, _>(|_| async { Err(Error::new(ErrorKind::NotFound, "missing")) })
            .await
            .expect_err("not found error");
        assert_eq!(err.kind(), ErrorKind::NotFound);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let _ = cell.get().expect("still cached after non-auth error");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let err = cell
            .run::<(), _, _>(|_| async { Err(Error::new(ErrorKind::Auth, "expired")) })
            .await
            .expect_err("auth error");
        assert_eq!(err.kind(), ErrorKind::Auth);

        let _ = cell.get().expect("reloaded after auth error");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn source_error_is_returned_and_not_stored() {
        let calls = Arc::new(AtomicUsize::new(0));
        let fail = Arc::new(AtomicBool::new(true));
        let counter = Arc::clone(&calls);
        let should_fail = Arc::clone(&fail);
        let source: AccountSource = Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            if should_fail.load(Ordering::SeqCst) {
                Err(Error::new(ErrorKind::Auth, "no token is set"))
            } else {
                Ok(test_account("fake-token-ok"))
            }
        });
        let cell = AccountCell::new(source);

        let err = cell
            .run::<(), _, _>(|_| async { Ok(()) })
            .await
            .expect_err("source error");
        assert_eq!(err.kind(), ErrorKind::Auth);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        fail.store(false, Ordering::SeqCst);
        let _ = cell.get().expect("succeeds after failure");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
