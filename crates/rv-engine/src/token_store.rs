//! Store and load personal access tokens by profile name.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write as _};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use keyring::{Entry, Error as KeyringError};
use rce_client::Secret;

use crate::{Error, ErrorKind, Result};

/// The service name for [`KeyringStore`] entries.
pub const KEYRING_SERVICE: &str = "roku-vision";

const MAX_PROFILE_LEN: usize = 64;

/// A backend that saves, loads, and removes a token for each profile.
pub trait TokenStore: Send + Sync {
    /// Load the stored token for `profile`, or return `None` when absent.
    fn load(&self, profile: &str) -> Result<Option<Secret>>;

    /// Save `token` for `profile`.
    fn save(&self, profile: &str, token: &Secret) -> Result<()>;

    /// Remove the token for `profile`.
    ///
    /// Return `false` when no entry exists.
    fn remove(&self, profile: &str) -> Result<bool>;

    /// Return the backend name (`"os"`, `"file"`, or `"memory"`).
    fn name(&self) -> &'static str;
}

/// The key store of the operating system, backed by `keyring`.
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyringStore;

impl KeyringStore {
    fn entry(profile: &str) -> Result<Entry> {
        Entry::new(KEYRING_SERVICE, profile).map_err(keyring_store_error)
    }
}

impl TokenStore for KeyringStore {
    fn load(&self, profile: &str) -> Result<Option<Secret>> {
        validate_profile(profile)?;
        let entry = Self::entry(profile)?;
        match entry.get_password() {
            Ok(password) => Ok(Some(Secret::new(password))),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(err) => Err(keyring_store_error(err)),
        }
    }

    fn save(&self, profile: &str, token: &Secret) -> Result<()> {
        validate_profile(profile)?;
        let entry = Self::entry(profile)?;
        entry
            .set_password(token.expose())
            .map_err(keyring_store_error)
    }

    fn remove(&self, profile: &str) -> Result<bool> {
        validate_profile(profile)?;
        let entry = Self::entry(profile)?;
        match entry.delete_credential() {
            Ok(()) => Ok(true),
            Err(KeyringError::NoEntry) => Ok(false),
            Err(err) => Err(keyring_store_error(err)),
        }
    }

    fn name(&self) -> &'static str {
        "os"
    }
}

/// A developer token store that keeps one `<profile>.token` file in a folder.
#[derive(Debug, Clone)]
pub struct FileStore {
    dir: PathBuf,
}

impl FileStore {
    /// Create a file store in `dir`.
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn token_path(&self, profile: &str) -> PathBuf {
        self.dir.join(format!("{profile}.token"))
    }
}

impl TokenStore for FileStore {
    fn load(&self, profile: &str) -> Result<Option<Secret>> {
        validate_profile(profile)?;
        let path = self.token_path(profile);
        match fs::read_to_string(&path) {
            Ok(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(Secret::new(trimmed)))
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(file_store_error("cannot read", &path, err)),
        }
    }

    fn save(&self, profile: &str, token: &Secret) -> Result<()> {
        validate_profile(profile)?;
        create_private_dir(&self.dir)?;
        let path = self.token_path(profile);
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options
            .open(&path)
            .map_err(|err| file_store_error("cannot open", &path, err))?;
        file.write_all(token.expose().as_bytes())
            .and_then(|()| file.write_all(b"\n"))
            .map_err(|err| file_store_error("cannot write", &path, err))?;
        Ok(())
    }

    fn remove(&self, profile: &str) -> Result<bool> {
        validate_profile(profile)?;
        let path = self.token_path(profile);
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(file_store_error("cannot remove", &path, err)),
        }
    }

    fn name(&self) -> &'static str {
        "file"
    }
}

/// An in-memory token store for tests.
#[derive(Default)]
pub struct MemoryStore {
    entries: Mutex<HashMap<String, String>>,
}

impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryStore").finish_non_exhaustive()
    }
}

impl MemoryStore {
    fn lock_entries(&self) -> Result<std::sync::MutexGuard<'_, HashMap<String, String>>> {
        self.entries
            .lock()
            .map_err(|_| Error::new(ErrorKind::Store, "the memory token store lock failed"))
    }
}

impl TokenStore for MemoryStore {
    fn load(&self, profile: &str) -> Result<Option<Secret>> {
        validate_profile(profile)?;
        let guard = self.lock_entries()?;
        Ok(guard.get(profile).cloned().map(Secret::new))
    }

    fn save(&self, profile: &str, token: &Secret) -> Result<()> {
        validate_profile(profile)?;
        let mut guard = self.lock_entries()?;
        guard.insert(profile.to_owned(), token.expose().to_owned());
        Ok(())
    }

    fn remove(&self, profile: &str) -> Result<bool> {
        validate_profile(profile)?;
        let mut guard = self.lock_entries()?;
        Ok(guard.remove(profile).is_some())
    }

    fn name(&self) -> &'static str {
        "memory"
    }
}

/// Check that `name` has 1 to 64 ASCII letters, digits, `-`, or `_`.
pub fn validate_profile(name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name.len() <= MAX_PROFILE_LEN
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if valid {
        Ok(())
    } else {
        Err(Error::new(
            ErrorKind::Usage,
            format!(
                "the profile name '{name}' is not valid; use 1 to {MAX_PROFILE_LEN} characters from A-Z, a-z, 0-9, '-', and '_'"
            ),
        ))
    }
}

fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder
        .create(dir)
        .map_err(|err| file_store_error("cannot create", dir, err))
}

fn keyring_store_error(err: KeyringError) -> Error {
    Error::new(
        ErrorKind::Store,
        format!(
            "the key store of the operating system failed: {err}; RCE_TOKEN and --token-file work with no key store"
        ),
    )
    .with_source(err)
}

fn file_store_error(action: &str, path: &Path, err: io::Error) -> Error {
    Error::new(
        ErrorKind::Store,
        format!("{action} {}: {err}", path.display()),
    )
    .with_source(err)
}

#[cfg(test)]
mod tests {
    use rce_client::Secret;
    use tempfile::TempDir;

    use super::{FileStore, MemoryStore, TokenStore, validate_profile};
    use crate::ErrorKind;

    fn exercise_store(store: &dyn TokenStore) {
        assert!(store.load("default").expect("load empty").is_none());

        store
            .save("default", &Secret::new("made-up-first"))
            .expect("save first");
        assert_eq!(
            store
                .load("default")
                .expect("load first")
                .expect("present")
                .expose(),
            "made-up-first"
        );

        store
            .save("default", &Secret::new("made-up-second"))
            .expect("overwrite");
        assert_eq!(
            store
                .load("default")
                .expect("load second")
                .expect("present")
                .expose(),
            "made-up-second"
        );

        assert!(store.remove("default").expect("remove first"));
        assert!(!store.remove("default").expect("remove second"));
        assert!(store.load("default").expect("load removed").is_none());
    }

    #[test]
    fn memory_and_file_store_round_trip() {
        let memory = MemoryStore::default();
        assert_eq!(memory.name(), "memory");
        exercise_store(&memory);

        let root = TempDir::new().expect("temp dir");
        let dir = root.path().join("dev-tokens");
        let file = FileStore::new(dir.clone());
        assert_eq!(file.name(), "file");
        exercise_store(&file);

        let token_path = dir.join("empty.token");
        std::fs::write(&token_path, "   \n").expect("write empty");
        assert!(file.load("empty").expect("load empty file").is_none());
    }

    #[test]
    fn refuses_invalid_profile_names() {
        let too_long = "a".repeat(65);
        let memory = MemoryStore::default();
        let root = TempDir::new().expect("temp dir");
        let file = FileStore::new(root.path().to_path_buf());
        let token = Secret::new("made-up-token");

        for bad in ["", "a/b", "..", "my profile", too_long.as_str()] {
            assert_eq!(validate_profile(bad).unwrap_err().kind(), ErrorKind::Usage);
            assert_eq!(memory.load(bad).unwrap_err().kind(), ErrorKind::Usage);
            assert_eq!(
                memory.save(bad, &token).unwrap_err().kind(),
                ErrorKind::Usage
            );
            assert_eq!(memory.remove(bad).unwrap_err().kind(), ErrorKind::Usage);
            assert_eq!(file.load(bad).unwrap_err().kind(), ErrorKind::Usage);
            assert_eq!(file.save(bad, &token).unwrap_err().kind(), ErrorKind::Usage);
            assert_eq!(file.remove(bad).unwrap_err().kind(), ErrorKind::Usage);
        }

        assert!(validate_profile(&"a".repeat(64)).is_ok());
        assert!(validate_profile("Dev_Team-01").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn file_store_sets_unix_permissions() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = TempDir::new().expect("temp dir");
        let dir = root.path().join("tokens");
        let store = FileStore::new(dir.clone());
        store
            .save("default", &Secret::new("made-up-secret"))
            .expect("save token");

        let dir_mode = std::fs::metadata(&dir)
            .expect("dir metadata")
            .permissions()
            .mode()
            & 0o777;
        let file_mode = std::fs::metadata(dir.join("default.token"))
            .expect("file metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }
}
