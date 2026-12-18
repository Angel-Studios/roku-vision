//! Stand-ins for the Core API, the Instance API, Janus, and TURN, with recorded data
//! for tests only.
#![forbid(unsafe_code)]

use std::path::PathBuf;

pub mod media;
pub mod rce;
pub mod redact;

/// Return the folder that holds the redacted RCE answers from live check 1.
pub fn recorded_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/rce/live-check-1")
}

/// Return the path to the trimmed 15 s live clip from live check 2.
pub fn media_clip_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/media/live-check-2/clip.rvclip")
}

/// Return the path to the Annex-B H.264 file of the recorded clip from live check 2.
pub fn media_annexb_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/media/live-check-2/clip.h264")
}

/// Return the path to the reference frame MD5 file of the recorded clip from live check 2.
pub fn media_framemd5_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/media/live-check-2/clip.framemd5")
}

/// Return the folder for reference still images.
pub fn stills_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/stills")
}

/// Return the folder that holds the redacted Janus signaling records from live check 2.
pub fn janus_recorded_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/janus/live-check-2")
}
