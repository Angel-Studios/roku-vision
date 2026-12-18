//! Optional recorder for Janus signaling messages.

use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write as _};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;

/// The travel direction of a recorded Janus message.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Direction {
    In,
    Out,
}

impl Direction {
    fn as_str(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
        }
    }
}

#[derive(Serialize)]
struct RecordEnvelope<'a> {
    api: &'static str,
    direction: &'static str,
    body: &'a Value,
}

/// Writes one JSON file for each Janus message in each direction.
#[derive(Debug)]
pub(crate) struct Recorder {
    folder: PathBuf,
    pid: u32,
    sequence: AtomicU64,
}

impl Recorder {
    /// Create a recorder that writes files into `folder`.
    pub(crate) fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            pid: std::process::id(),
            sequence: AtomicU64::new(1),
        }
    }

    /// Write one record file and ignore any write failure.
    pub(crate) fn record(&self, direction: Direction, body: &Value) {
        let _ = self.try_record(direction, body);
    }

    fn try_record(&self, direction: Direction, body: &Value) -> io::Result<()> {
        ensure_private_dir(&self.folder)?;

        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis());
        let seq = self.sequence.fetch_add(1, Ordering::Relaxed);
        let dir_label = direction.as_str();
        let janus_kind = sanitize_kind(
            body.get("janus")
                .and_then(Value::as_str)
                .unwrap_or("unknown"),
        );
        let name = format!(
            "{millis:013}-{}-{seq:04}-janus-{dir_label}-{janus_kind}.json",
            self.pid
        );
        let path = self.folder.join(name);

        let payload = serde_json::to_vec(&RecordEnvelope {
            api: "janus",
            direction: dir_label,
            body,
        })
        .map_err(io::Error::other)?;

        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(path)?;
        file.write_all(&payload)?;
        Ok(())
    }
}

fn ensure_private_dir(folder: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(folder)
}

fn sanitize_kind(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
        .collect();
    if cleaned.is_empty() {
        "unknown".to_owned()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;
    use tempfile::tempdir;

    use super::{Direction, Recorder};

    #[test]
    fn recorder_writes_envelope_name_and_ignores_write_failure() {
        let root = tempdir().expect("tempdir");
        let folder = root.path().join("records");
        let recorder = Recorder::new(folder.clone());
        recorder.record(
            Direction::Out,
            &json!({"janus": "create", "transaction": "t1"}),
        );

        let entries: Vec<_> = fs::read_dir(&folder)
            .expect("read folder")
            .map(|entry| entry.expect("dir entry"))
            .collect();
        assert_eq!(entries.len(), 1);
        let name = entries[0].file_name().to_string_lossy().into_owned();
        assert!(name.contains("-0001-janus-out-create.json"), "name: {name}");

        let body: serde_json::Value =
            serde_json::from_slice(&fs::read(entries[0].path()).expect("read file"))
                .expect("valid JSON");
        assert_eq!(body["api"], "janus");
        assert_eq!(body["direction"], "out");
        assert_eq!(body["body"]["janus"], "create");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let dir_mode = fs::metadata(&folder).unwrap().permissions().mode() & 0o777;
            let file_mode = fs::metadata(entries[0].path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        // Write failure (path points to a regular file) is ignored.
        let blocker = root.path().join("blocker");
        fs::write(&blocker, b"x").unwrap();
        let bad = Recorder::new(blocker);
        bad.record(Direction::In, &json!({"janus": "ack"}));
    }
}
