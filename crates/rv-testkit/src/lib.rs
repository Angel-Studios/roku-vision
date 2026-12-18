//! Stand-ins for the Core API, the Instance API, Janus, and TURN, with recorded data
//! for tests only.
#![forbid(unsafe_code)]

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

pub mod media;
pub mod rce;
pub mod redact;

fn testkit_dir() -> PathBuf {
    let build_time = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if build_time.is_dir() {
        return build_time;
    }
    if let Some(runtime) = env::var_os("CARGO_MANIFEST_DIR")
        && let Some(parent) = Path::new(&runtime).parent()
    {
        let sibling = parent.join("rv-testkit");
        if sibling.is_dir() {
            return sibling;
        }
    }
    build_time
}

/// Return the root folder of the workspace.
///
/// This function panics when `rv-testkit` has less than two parent folders.
pub fn workspace_root() -> PathBuf {
    testkit_dir()
        .parent()
        .and_then(Path::parent)
        .expect("rv-testkit sits two folders below the workspace root")
        .to_path_buf()
}

/// Return the path of binary target `name`.
///
/// This function reads `NEXTEST_BIN_EXE_<name>` first, and then `CARGO_BIN_EXE_<name>`.
/// It returns `build_time` when both variables are absent.
/// Give `env!("CARGO_BIN_EXE_<name>")` as `build_time`.
pub fn bin_path(name: &str, build_time: &str) -> PathBuf {
    for prefix in ["NEXTEST_BIN_EXE_", "CARGO_BIN_EXE_"] {
        if let Some(value) = env::var_os(format!("{prefix}{name}")) {
            return PathBuf::from(value);
        }
    }
    PathBuf::from(build_time)
}

/// Build a command that runs the `redact` example of `rv-testkit`.
///
/// When the build-time `CARGO` file exists, the command runs `cargo run` for the example.
/// On a host that runs a nextest archive, `cargo` and the build folder are absent.
/// In that case, the command runs the `redact` binary in the adjacent `examples` folder.
pub fn redact_example() -> Command {
    let cargo = Path::new(env!("CARGO"));
    if cargo.is_file() {
        let mut cmd = Command::new(cargo);
        cmd.args([
            "run",
            "--quiet",
            "--locked",
            "-p",
            "rv-testkit",
            "--example",
            "redact",
            "--",
        ]);
        return cmd;
    }
    let exe = env::current_exe().expect("read current test binary path");
    let target_dir = exe
        .parent()
        .and_then(Path::parent)
        .expect("test binary sits inside a subfolder of the target directory");
    let bin = target_dir
        .join("examples")
        .join(format!("redact{}", env::consts::EXE_SUFFIX));
    Command::new(bin)
}

/// Return the folder that holds the redacted RCE answers from live check 1.
pub fn recorded_dir() -> PathBuf {
    testkit_dir().join("testdata/rce/live-check-1")
}

/// Return the path to the trimmed 15 s live clip from live check 2.
pub fn media_clip_path() -> PathBuf {
    testkit_dir().join("testdata/media/live-check-2/clip.rvclip")
}

/// Return the path to the Annex-B H.264 file of the recorded clip from live check 2.
pub fn media_annexb_path() -> PathBuf {
    testkit_dir().join("testdata/media/live-check-2/clip.h264")
}

/// Return the path to the reference frame MD5 file of the recorded clip from live check 2.
pub fn media_framemd5_path() -> PathBuf {
    testkit_dir().join("testdata/media/live-check-2/clip.framemd5")
}

/// Return the folder for reference still images.
pub fn stills_dir() -> PathBuf {
    testkit_dir().join("testdata/stills")
}

/// Return the folder that holds the redacted Janus signaling records from live check 2.
pub fn janus_recorded_dir() -> PathBuf {
    testkit_dir().join("testdata/janus/live-check-2")
}
