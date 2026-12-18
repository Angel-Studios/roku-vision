//! Optional recorder for RCE API answers.

use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write as _};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::header::{self, HeaderMap};
use serde::Serialize;
use serde_json::Value;
use url::Url;

use crate::error::Api;

/// Maximum recorded body length in bytes (1 MiB).
const MAX_BODY_BYTES: usize = 1024 * 1024;

/// Process-wide sequence number so two clients in one process write distinct files.
static NEXT_SEQUENCE: AtomicU64 = AtomicU64::new(1);

#[derive(Serialize)]
struct RecordFile<'a> {
    api: &'static str,
    method: &'a str,
    route: &'a str,
    status: u16,
    content_type: Option<&'a str>,
    body: Value,
}

/// Writes one JSON file per recorded HTTP answer or device state WebSocket text frame.
#[derive(Debug)]
pub(crate) struct Recorder {
    dir: PathBuf,
}

impl Recorder {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Write one record file. Ignore any write failure and skip bodies above 1 MiB.
    pub(crate) fn record(
        &self,
        api: Api,
        method: &str,
        url: &Url,
        status: u16,
        content_type: Option<&str>,
        body: &[u8],
    ) {
        if body.len() > MAX_BODY_BYTES {
            return;
        }
        let _ = self.try_record(api, method, url, status, content_type, body);
    }

    fn try_record(
        &self,
        api: Api,
        method: &str,
        url: &Url,
        status: u16,
        content_type: Option<&str>,
        body: &[u8],
    ) -> io::Result<()> {
        create_private_dir(&self.dir)?;

        let route = normalize_route(url.path());
        let slug = route_slug(&route);
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let pid = std::process::id();
        let seq = NEXT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let file_name = format!("{millis:013}-{pid}-{seq:04}-{method}-{slug}.json");
        let path = self.dir.join(file_name);

        let body_value = serde_json::from_slice::<Value>(body)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(body).into_owned()));

        let payload = serde_json::to_vec(&RecordFile {
            api: api.as_str(),
            method,
            route: &route,
            status,
            content_type,
            body: body_value,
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

pub(crate) fn content_type_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

fn create_private_dir(dir: &std::path::Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(dir)
}

fn normalize_route(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut prev: Option<&str> = None;
    for (index, segment) in path.split('/').enumerate() {
        if index > 0 {
            out.push('/');
        }
        let replaced = if segment.is_empty() {
            segment
        } else {
            match prev {
                Some("devices") => "{device_id}",
                Some("snapshots") => "{snapshot_id}",
                Some("instance") => "{instance_uuid}",
                Some("keypress" | "keydown" | "keyup") => "{key}",
                _ => segment,
            }
        };
        out.push_str(replaced);
        prev = Some(segment);
    }
    out
}

fn route_slug(route: &str) -> String {
    route.replace('/', "_").replace(['{', '}'], "")
}
