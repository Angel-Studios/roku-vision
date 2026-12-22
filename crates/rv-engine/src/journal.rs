//! Record owned device runs in `<state>/journal.json`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::{Error, ErrorKind, Result};

const JOURNAL_VERSION: u32 = 1;

/// The lock for each read and write of a journal file in this process.
///
/// Two sessions in one process can change the journal at the same time. The lock keeps
/// each read, change, and write of the list together. Two processes can still race, as
/// in version 0.1.0.
static JOURNAL_LOCK: Mutex<()> = Mutex::new(());

/// The counter that makes each temporary file name of this process different.
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn journal_lock() -> MutexGuard<'static, ()> {
    JOURNAL_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One owned device run stored in the journal file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntry {
    /// The profile name that started the run.
    pub profile: String,
    /// The numeric device ID.
    pub device_id: i64,
    /// The device name at start time.
    pub device_name: String,
    /// The numeric run ID.
    pub run_id: i64,
    /// The start timestamp in RFC 3339 UTC format.
    pub started_at: String,
    /// The requested maximum run time in seconds.
    pub max_runtime_secs: u32,
}

#[derive(Debug, Serialize, Deserialize)]
struct JournalFile {
    version: u32,
    runs: Vec<JournalEntry>,
}

/// Persistent list of device runs owned by this host.
#[derive(Debug, Clone)]
pub struct Journal {
    path: PathBuf,
}

impl Journal {
    /// Create a journal backed by `path`.
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Read all recorded entries.
    ///
    /// Return an empty list when the file does not exist.
    pub fn entries(&self) -> Result<Vec<JournalEntry>> {
        let _lock = journal_lock();
        self.read_entries()
    }

    fn read_entries(&self) -> Result<Vec<JournalEntry>> {
        let content = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(store_error("cannot read", &self.path, err)),
        };

        let parsed: JournalFile = serde_json::from_str(&content)
            .map_err(|err| store_error("cannot parse", &self.path, err))?;
        if parsed.version != JOURNAL_VERSION {
            return Err(Error::new(
                ErrorKind::Store,
                format!(
                    "{}: unsupported journal version {}",
                    self.path.display(),
                    parsed.version
                ),
            ));
        }

        Ok(parsed.runs)
    }

    /// Record `entry` in the journal file.
    pub fn record(&self, entry: JournalEntry) -> Result<()> {
        let _lock = journal_lock();
        let mut runs = self.read_entries()?;
        runs.retain(|item| !(item.profile == entry.profile && item.run_id == entry.run_id));
        runs.push(entry);
        self.write_entries(runs)
    }

    /// Remove the entry for `profile` and `run_id`.
    ///
    /// Return `false` when no matching entry exists.
    pub fn remove(&self, profile: &str, run_id: i64) -> Result<bool> {
        let _lock = journal_lock();
        let mut runs = self.read_entries()?;
        let before = runs.len();
        runs.retain(|item| !(item.profile == profile && item.run_id == run_id));
        if runs.len() == before {
            return Ok(false);
        }
        self.write_entries(runs)?;
        Ok(true)
    }

    /// Return `true` when the journal holds an entry for `profile` and `run_id`.
    pub fn contains(&self, profile: &str, run_id: i64) -> Result<bool> {
        let runs = self.entries()?;
        Ok(runs
            .iter()
            .any(|item| item.profile == profile && item.run_id == run_id))
    }

    /// Write `runs` to the journal file. The caller holds [`JOURNAL_LOCK`].
    fn write_entries(&self, runs: Vec<JournalEntry>) -> Result<()> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| store_error("cannot create", parent, err))?;
        }

        let payload = serde_json::to_vec(&JournalFile {
            version: JOURNAL_VERSION,
            runs,
        })
        .map_err(|err| store_error("cannot encode", &self.path, err))?;

        let file_name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("journal.json");
        let counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path = self
            .path
            .with_file_name(format!("{file_name}.tmp-{}-{counter}", std::process::id()));

        if let Err(err) = fs::write(&tmp_path, payload) {
            let _ = fs::remove_file(&tmp_path);
            return Err(store_error("cannot write", &tmp_path, err));
        }
        if let Err(err) = fs::rename(&tmp_path, &self.path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(store_error("cannot replace", &self.path, err));
        }

        Ok(())
    }
}

fn store_error(
    action: &str,
    path: &Path,
    err: impl std::error::Error + Send + Sync + 'static,
) -> Error {
    Error::new(
        ErrorKind::Store,
        format!("{action} {}: {err}", path.display()),
    )
    .with_source(err)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::{Journal, JournalEntry};
    use crate::ErrorKind;

    fn entry(profile: &str, run_id: i64) -> JournalEntry {
        JournalEntry {
            profile: profile.to_owned(),
            device_id: 101,
            device_name: String::from("dev-1"),
            run_id,
            started_at: String::from("2026-01-01T00:00:00Z"),
            max_runtime_secs: 3_600,
        }
    }

    #[test]
    fn missing_file_gives_empty_list_and_record_creates_folder() {
        let root = TempDir::new().expect("temp dir");
        let path = root
            .path()
            .join("nested")
            .join("state")
            .join("journal.json");
        let journal = Journal::new(path.clone());

        assert!(journal.entries().expect("empty").is_empty());
        assert!(!journal.contains("default", 5001).expect("contains"));

        let first = entry("default", 5001);
        let second = entry("other", 5002);
        journal.record(first.clone()).expect("record first");
        journal.record(second.clone()).expect("record second");

        assert!(path.is_file());
        assert_eq!(journal.entries().expect("entries"), vec![first, second]);
        assert!(journal.contains("default", 5001).expect("contains first"));
        assert!(!journal.contains("default", 5002).expect("wrong profile"));
        assert!(journal.contains("other", 5002).expect("contains second"));

        assert!(journal.remove("default", 5001).expect("remove first"));
        assert!(!journal.remove("default", 5001).expect("remove again"));
        assert!(!journal.contains("default", 5001).expect("gone"));
    }

    #[test]
    fn two_sessions_in_one_process_keep_each_entry() {
        let root = TempDir::new().expect("temp dir");
        let path = root.path().join("journal.json");
        let threads: Vec<_> = (0..8_i64)
            .map(|thread| {
                let journal = Journal::new(path.clone());
                std::thread::spawn(move || {
                    for index in 0..20_i64 {
                        journal
                            .record(entry("default", thread * 100 + index))
                            .expect("record");
                    }
                    for index in 0..10_i64 {
                        assert!(
                            journal
                                .remove("default", thread * 100 + index)
                                .expect("remove")
                        );
                    }
                })
            })
            .collect();
        for handle in threads {
            handle.join().expect("thread");
        }

        let mut ids: Vec<i64> = Journal::new(path)
            .entries()
            .expect("entries")
            .into_iter()
            .map(|item| item.run_id)
            .collect();
        ids.sort_unstable();
        let expected: Vec<i64> = (0..8_i64)
            .flat_map(|thread| (10..20_i64).map(move |index| thread * 100 + index))
            .collect();
        assert_eq!(ids, expected);
        let leftovers = fs::read_dir(root.path())
            .expect("read dir")
            .filter(|item| {
                item.as_ref()
                    .is_ok_and(|item| item.file_name().to_string_lossy().contains(".tmp-"))
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn refuses_bad_json_and_unknown_version() {
        let root = TempDir::new().expect("temp dir");
        let bad_path = root.path().join("bad.json");
        fs::write(&bad_path, "{not valid json").expect("write bad");
        let bad_err = Journal::new(bad_path.clone())
            .entries()
            .expect_err("bad json");
        assert_eq!(bad_err.kind(), ErrorKind::Store);
        assert!(bad_err.message().contains("bad.json"));

        let version_path = root.path().join("version.json");
        fs::write(&version_path, r#"{"version":99,"runs":[]}"#).expect("write version");
        let version_err = Journal::new(version_path)
            .entries()
            .expect_err("bad version");
        assert_eq!(version_err.kind(), ErrorKind::Store);
        assert!(version_err.message().contains("version.json"));
    }
}
