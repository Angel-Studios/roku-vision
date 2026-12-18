//! The integration tests of the launcher on Unix.

#![cfg(unix)]
#![forbid(unsafe_code)]

use std::env;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A counter that makes each temporary folder name unique.
static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

/// A temporary folder that removes itself when it drops.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Create a unique temporary folder in the system temporary folder.
    fn new(label: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let name = format!("roku-vision-window-test-{}-{id}-{label}", process::id());
        let path = env::temp_dir().join(name);
        fs::create_dir(&path).expect("create the temporary folder");
        Self { path }
    }

    /// The path of the temporary folder.
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Return the path of the `roku-vision-window` binary for the current test run.
fn launcher_bin() -> PathBuf {
    for var in [
        "NEXTEST_BIN_EXE_roku-vision-window",
        "CARGO_BIN_EXE_roku-vision-window",
    ] {
        if let Some(value) = env::var_os(var) {
            return PathBuf::from(value);
        }
    }
    PathBuf::from(env!("CARGO_BIN_EXE_roku-vision-window"))
}

/// Copy the built launcher into the given folder.
fn copy_launcher(dir: &Path) -> PathBuf {
    let dest = dir.join("roku-vision-window");
    fs::copy(launcher_bin(), &dest).expect("copy the launcher");
    dest
}

#[test]
fn launches_sibling_and_logs_output() {
    let bin_dir = TempDir::new("ok-bin");
    let log_dir = TempDir::new("ok-log");
    let launcher = copy_launcher(bin_dir.path());

    let sibling = bin_dir.path().join("roku-vision");
    let script =
        "#!/bin/sh\nfor arg in \"$@\"; do\n    printf '%s\\n' \"$arg\" >&2\ndone\nexit 3\n";
    fs::write(&sibling, script).expect("write the stand-in script");
    fs::set_permissions(&sibling, Permissions::from_mode(0o755)).expect("set the executable mode");

    let status = Command::new(&launcher)
        .args(["open", "a b"])
        .env("TMPDIR", log_dir.path())
        .status()
        .expect("run the launcher");
    assert_eq!(status.code(), Some(3));

    let log_path = log_dir.path().join("roku-vision-window.log");
    let log = fs::read_to_string(&log_path).expect("read the log file");
    assert_eq!(log, "open\na b\n");
}

#[test]
fn logs_error_when_sibling_is_absent() {
    let bin_dir = TempDir::new("missing-bin");
    let log_dir = TempDir::new("missing-log");
    let launcher = copy_launcher(bin_dir.path());

    let status = Command::new(&launcher)
        .env("TMPDIR", log_dir.path())
        .status()
        .expect("run the launcher");
    assert_eq!(status.code(), Some(1));

    let log_path = log_dir.path().join("roku-vision-window.log");
    let log = fs::read_to_string(&log_path).expect("read the log file");
    assert!(
        log.contains("cannot start"),
        "expected 'cannot start' in log, got: {log:?}"
    );
}
