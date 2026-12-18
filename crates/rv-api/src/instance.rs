//! Instance files for local session host discovery.

use std::fmt;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rv_engine::{Error, ErrorKind, Result, Secret};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::token::ApiToken;

/// The schema version written to each instance file.
pub const INSTANCE_FILE_VERSION: u32 = 1;

/// Metadata written by a live session host under `<state>/instances/<device id>.json`.
#[derive(Clone)]
pub struct InstanceFile {
    /// The file format version. Must be [`INSTANCE_FILE_VERSION`].
    pub version: u32,
    /// The process ID of the host.
    pub pid: u32,
    /// The profile name of the host.
    pub profile: String,
    /// The numeric device ID.
    pub device_id: i64,
    /// The device name.
    pub device_name: String,
    /// The base loopback URL of the host API.
    pub api_url: String,
    /// The per-host bearer token.
    pub token: ApiToken,
    /// The RFC 3339 start timestamp of the host.
    pub started_at: String,
    /// `false` for `serve`, `true` for a host with a window.
    pub window: bool,
}

struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl fmt::Debug for InstanceFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstanceFile")
            .field("version", &self.version)
            .field("pid", &self.pid)
            .field("profile", &self.profile)
            .field("device_id", &self.device_id)
            .field("device_name", &self.device_name)
            .field("api_url", &self.api_url)
            .field("token", &Redacted)
            .field("started_at", &self.started_at)
            .field("window", &self.window)
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
struct RawInstanceFile {
    version: u32,
    pid: u32,
    profile: String,
    device_id: i64,
    device_name: String,
    api_url: String,
    token: String,
    started_at: String,
    window: bool,
}

impl Serialize for InstanceFile {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let raw = RawInstanceFile {
            version: self.version,
            pid: self.pid,
            profile: self.profile.clone(),
            device_id: self.device_id,
            device_name: self.device_name.clone(),
            api_url: self.api_url.clone(),
            token: self.token.expose().to_owned(),
            started_at: self.started_at.clone(),
            window: self.window,
        };
        raw.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for InstanceFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = RawInstanceFile::deserialize(deserializer)?;
        if raw.version != INSTANCE_FILE_VERSION {
            return Err(serde::de::Error::custom(format!(
                "unsupported instance file version {}",
                raw.version
            )));
        }
        Ok(Self {
            version: raw.version,
            pid: raw.pid,
            profile: raw.profile,
            device_id: raw.device_id,
            device_name: raw.device_name,
            api_url: raw.api_url,
            token: ApiToken::from_secret(Secret::new(raw.token)),
            started_at: raw.started_at,
            window: raw.window,
        })
    }
}

/// The `instances` folder under a state directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceDir {
    path: PathBuf,
}

impl InstanceDir {
    /// Create a handle for `<state_dir>/instances`.
    pub fn new(state_dir: &Path) -> Self {
        Self {
            path: state_dir.join("instances"),
        }
    }

    /// Return the path to the `instances` folder.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Return `<dir>/<device_id>.json`.
    pub fn file_path(&self, device_id: i64) -> PathBuf {
        self.path.join(format!("{device_id}.json"))
    }

    /// Make the folder (mode 0700 on Unix), write a temporary file (mode 0600 on Unix) in
    /// the folder, and rename it to the file path. Give a guard that removes the file.
    pub fn write(&self, file: &InstanceFile) -> Result<InstanceGuard> {
        ensure_private_dir(&self.path)?;
        let target = self.file_path(file.device_id);
        let mut encoded = serde_json::to_string_pretty(file).map_err(|_| {
            Error::new(
                ErrorKind::Store,
                format!("cannot encode instance file {}", target.display()),
            )
        })?;
        encoded.push('\n');

        let tmp_path = self
            .path
            .join(format!(".{}.{}.tmp", file.device_id, file.pid));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut handle = options
            .open(&tmp_path)
            .map_err(|err| store_error("cannot create", &tmp_path, err))?;

        let write_result = handle
            .write_all(encoded.as_bytes())
            .and_then(|()| handle.sync_all());
        drop(handle);
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(store_error("cannot write", &tmp_path, err));
        }

        if let Err(err) = fs::rename(&tmp_path, &target) {
            let _ = fs::remove_file(&tmp_path);
            return Err(store_error("cannot rename to", &target, err));
        }

        Ok(InstanceGuard {
            dir: self.clone(),
            device_id: file.device_id,
            pid: file.pid,
            active: true,
        })
    }

    /// Read each `<digits>.json` file, ordered by device ID.
    ///
    /// A file that does not parse is skipped. An absent folder gives an empty list.
    pub fn list(&self) -> Result<Vec<InstanceFile>> {
        let entries = match fs::read_dir(&self.path) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(store_error("cannot read", &self.path, err)),
        };

        let mut files = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| store_error("cannot read", &self.path, err))?;
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let Some(device_id) = parse_device_filename(name) else {
                continue;
            };
            let path = self.file_path(device_id);
            let text = match fs::read_to_string(&path) {
                Ok(text) => text,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(store_error("cannot read", &path, err)),
            };
            if let Ok(parsed) = serde_json::from_str::<InstanceFile>(&text) {
                files.push(parsed);
            }
        }
        files.sort_by_key(|file| file.device_id);
        Ok(files)
    }

    /// Read the instance file of `device_id`, or return `Ok(None)` when absent.
    pub fn read(&self, device_id: i64) -> Result<Option<InstanceFile>> {
        let path = self.file_path(device_id);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(store_error("cannot read", &path, err)),
        };
        let parsed = serde_json::from_str::<InstanceFile>(&text).map_err(|err| {
            Error::new(
                ErrorKind::Store,
                format!(
                    "cannot parse instance file {}: line {}, column {}",
                    path.display(),
                    err.line(),
                    err.column()
                ),
            )
        })?;
        Ok(Some(parsed))
    }

    /// Remove the file of `device_id` when its `pid` matches `pid`.
    ///
    /// Return `true` when this call removed the file. An absent file is not an error.
    pub fn remove_if_pid(&self, device_id: i64, pid: u32) -> Result<bool> {
        let Some(existing) = self.read(device_id)? else {
            return Ok(false);
        };
        if existing.pid != pid {
            return Ok(false);
        }
        let path = self.file_path(device_id);
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(store_error("cannot remove", &path, err)),
        }
    }
}

/// Guard that removes an instance file when dropped if its `pid` still matches.
#[derive(Debug)]
pub struct InstanceGuard {
    dir: InstanceDir,
    device_id: i64,
    pid: u32,
    active: bool,
}

impl InstanceGuard {
    /// Remove the guarded instance file now and report any store error.
    pub fn remove(mut self) -> Result<()> {
        self.active = false;
        self.dir.remove_if_pid(self.device_id, self.pid)?;
        Ok(())
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            let _ = self.dir.remove_if_pid(self.device_id, self.pid);
        }
    }
}

fn ensure_private_dir(dir: &Path) -> Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder
        .create(dir)
        .map_err(|err| store_error("cannot create", dir, err))?;
    #[cfg(unix)]
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|err| store_error("cannot set permissions on", dir, err))?;
    Ok(())
}

fn parse_device_filename(name: &str) -> Option<i64> {
    let stem = name.strip_suffix(".json")?;
    if stem.is_empty() || !stem.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    stem.parse::<i64>().ok()
}

fn store_error(action: &str, path: &Path, err: io::Error) -> Error {
    Error::new(
        ErrorKind::Store,
        format!("{action} {}: {err}", path.display()),
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use rv_engine::{ErrorKind, Secret};
    use tempfile::TempDir;

    use super::{INSTANCE_FILE_VERSION, InstanceDir, InstanceFile};
    use crate::token::ApiToken;

    fn sample_file(device_id: i64, pid: u32, token: &str) -> InstanceFile {
        InstanceFile {
            version: INSTANCE_FILE_VERSION,
            pid,
            profile: String::from("default"),
            device_id,
            device_name: format!("box-{device_id}"),
            api_url: String::from("http://127.0.0.1:7101"),
            token: ApiToken::from_secret(Secret::new(token)),
            started_at: String::from("2026-12-17T20:00:00Z"),
            window: false,
        }
    }

    fn assert_same_file(left: &InstanceFile, right: &InstanceFile) {
        assert_eq!(left.version, right.version);
        assert_eq!(left.pid, right.pid);
        assert_eq!(left.profile, right.profile);
        assert_eq!(left.device_id, right.device_id);
        assert_eq!(left.device_name, right.device_name);
        assert_eq!(left.api_url, right.api_url);
        assert_eq!(left.token.expose(), right.token.expose());
        assert_eq!(left.started_at, right.started_at);
        assert_eq!(left.window, right.window);
    }

    #[test]
    fn write_read_and_list_round_trip_and_sort() {
        let temp = TempDir::new().expect("temp dir");
        let dir = InstanceDir::new(temp.path());
        assert!(dir.list().expect("empty list").is_empty());
        assert!(dir.read(1).expect("absent read").is_none());

        let file_20 = sample_file(20, 200, "token-twenty");
        let file_5 = sample_file(5, 100, "token-five");
        let _g20 = dir.write(&file_20).expect("write 20");
        let _g5 = dir.write(&file_5).expect("write 5");

        let read_5 = dir.read(5).expect("read 5").expect("present 5");
        assert_same_file(&read_5, &file_5);

        let listed = dir.list().expect("list");
        assert_eq!(listed.len(), 2);
        assert_same_file(&listed[0], &file_5);
        assert_same_file(&listed[1], &file_20);

        let raw = fs::read_to_string(dir.file_path(5)).expect("raw file");
        assert!(raw.ends_with('\n'));
    }

    #[cfg(unix)]
    #[test]
    fn write_sets_private_modes_on_unix() {
        let temp = TempDir::new().expect("temp dir");
        let dir = InstanceDir::new(temp.path());
        let file = sample_file(7, 700, "token-seven");
        let _guard = dir.write(&file).expect("write");

        let dir_mode = fs::metadata(dir.path())
            .expect("dir meta")
            .permissions()
            .mode()
            & 0o777;
        let file_mode = fs::metadata(dir.file_path(7))
            .expect("file meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);

        // An existing folder with mode 0755 is tightened to 0700.
        let wide_temp = TempDir::new().expect("wide temp dir");
        let wide_dir = InstanceDir::new(wide_temp.path());
        fs::create_dir_all(wide_dir.path()).expect("create wide dir");
        fs::set_permissions(wide_dir.path(), fs::Permissions::from_mode(0o755))
            .expect("set wide mode");
        let _wide_guard = wide_dir.write(&file).expect("write in wide dir");
        let tightened = fs::metadata(wide_dir.path())
            .expect("wide meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(tightened, 0o700);
    }

    #[test]
    fn remove_if_pid_checks_owner_pid() {
        let temp = TempDir::new().expect("temp dir");
        let dir = InstanceDir::new(temp.path());
        assert!(!dir.remove_if_pid(9, 100).expect("absent remove"));

        let file = sample_file(9, 100, "token-nine");
        let guard = dir.write(&file).expect("write");

        assert!(!dir.remove_if_pid(9, 101).expect("wrong pid"));
        assert!(dir.file_path(9).exists());

        assert!(dir.remove_if_pid(9, 100).expect("same pid"));
        assert!(!dir.file_path(9).exists());

        drop(guard);
    }

    #[test]
    fn guard_removes_on_drop_and_explicit_remove() {
        let temp = TempDir::new().expect("temp dir");
        let dir = InstanceDir::new(temp.path());

        let file_a = sample_file(1, 10, "token-a");
        {
            let _guard = dir.write(&file_a).expect("write a");
            assert!(dir.file_path(1).exists());
        }
        assert!(!dir.file_path(1).exists());

        let file_b = sample_file(2, 20, "token-b");
        let guard = dir.write(&file_b).expect("write b");
        assert!(dir.file_path(2).exists());
        guard.remove().expect("explicit remove");
        assert!(!dir.file_path(2).exists());
    }

    #[test]
    fn list_skips_invalid_json_non_numeric_names_and_wrong_version() {
        let temp = TempDir::new().expect("temp dir");
        let dir = InstanceDir::new(temp.path());
        let valid = sample_file(3, 30, "token-valid");
        let _guard = dir.write(&valid).expect("write valid");

        fs::write(dir.path().join("10.json"), "{not json").expect("write bad json");
        fs::write(dir.path().join("notes.json"), r#"{"note":"hi"}"#).expect("write notes");
        fs::write(
            dir.path().join("11.json"),
            r#"{"version":2,"pid":1,"profile":"default","device_id":11,"device_name":"b","api_url":"http://127.0.0.1:1","token":"t","started_at":"2026-01-01T00:00:00Z","window":false}"#,
        )
        .expect("write version 2");

        let listed = dir.list().expect("list");
        assert_eq!(listed.len(), 1);
        assert_same_file(&listed[0], &valid);

        let err = dir.read(11).expect_err("version 2 fails read");
        assert_eq!(err.kind(), ErrorKind::Store);
        assert!(
            err.message()
                .contains(&dir.file_path(11).display().to_string())
        );
    }

    #[test]
    fn debug_and_errors_hide_token() {
        let secret_token = "super-secret-instance-token-value-123456";
        let file = sample_file(4, 40, secret_token);

        let formatted = format!("{file:?}");
        assert!(formatted.contains("token: <redacted>"), "got: {formatted}");
        assert!(!formatted.contains(secret_token));

        // Use a regular file as the state directory so write fails.
        let temp = TempDir::new().expect("temp dir");
        let blocker = temp.path().join("not-a-dir");
        fs::write(&blocker, "x").expect("write blocker");
        let bad_dir = InstanceDir::new(&blocker);
        let err = bad_dir.write(&file).expect_err("write must fail");
        assert_eq!(err.kind(), ErrorKind::Store);
        assert!(
            err.message()
                .contains(&bad_dir.path().display().to_string())
        );
        assert!(!err.message().contains(secret_token));

        // Also verify a corrupt file that contains the token string does not leak it.
        let ok_temp = TempDir::new().expect("ok temp dir");
        let ok_dir = InstanceDir::new(ok_temp.path());
        fs::create_dir_all(ok_dir.path()).expect("create dir");
        fs::write(
            ok_dir.file_path(4),
            format!(r#"{{"version":"{secret_token}"}}"#),
        )
        .expect("write corrupt");
        let parse_err = ok_dir.read(4).expect_err("corrupt read fails");
        assert_eq!(parse_err.kind(), ErrorKind::Store);
        assert!(
            parse_err
                .message()
                .contains(&ok_dir.file_path(4).display().to_string())
        );
        assert!(!parse_err.message().contains(secret_token));
    }
}
