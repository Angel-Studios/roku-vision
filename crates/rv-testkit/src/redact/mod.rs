//! Redaction tool for recorded RCE API answers and Janus signaling records.
//!
//! It removes each secret, account name, and device serial number before a commit
//! (the source rule in `docs/architecture.md` section 4).

mod janus;
mod scan;
mod sdp;
mod url;
mod xml;

use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Number, Value};
use time::format_description::FormatItem;
use time::macros::{datetime, format_description};
use time::{Duration, PrimitiveDateTime};

/// Format of the first 19 characters of a timestamp.
const TIMESTAMP_FORMAT: &[FormatItem<'static>] =
    format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]");

/// Target value for the earliest timestamp across all record files.
const TARGET_EPOCH: PrimitiveDateTime = datetime!(2026-01-01 00:00:00);

/// Length in bytes of the `YYYY-MM-DDTHH:MM:SS` prefix.
const TIMESTAMP_LEN: usize = 19;

/// Secret key names that always map to `made-up-secret`.
const EXACT_SECRET_KEYS: [&str; 3] = ["janus_pin", "janus_token", "credential"];

/// Name key names that map to `made-up-<key>-<n>`.
const NAME_KEYS: [&str; 8] = [
    "name",
    "username",
    "full_name",
    "creator_username",
    "note",
    "serial_number",
    "snapshot_name",
    "last_snapshot_name",
];

/// Email key names that map to `user<n>@example.com`.
const EMAIL_KEYS: [&str; 2] = ["email", "user_email"];

/// Key names whose string values stay unchanged in the first pass.
const KEPT_KEYS: [&str; 13] = [
    "status",
    "device_type",
    "plan_status",
    "interval",
    "display_name",
    "firmware_version_display_name",
    "response",
    "status_message",
    "detail",
    "api",
    "method",
    "route",
    "content_type",
];

/// Stateful redactor that keeps one set of value maps across all record files.
#[derive(Debug, Default)]
pub struct Redactor {
    maps: Maps,
}

impl Redactor {
    /// Create a redactor with empty value maps.
    pub fn new() -> Self {
        Self { maps: Maps::new() }
    }

    /// Read each `*.json` file in `raw`, redact it, write it to `out`, and run the leak scan.
    ///
    /// This method creates `out` if it does not exist. It returns [`RedactError::OutputNotEmpty`]
    /// if `out` already holds an entry.
    pub fn redact_dir(&mut self, raw: &Path, out: &Path) -> Result<RedactReport, RedactError> {
        check_output_dir(out)?;

        let input_paths = list_json_files(raw)?;
        let mut records = Vec::with_capacity(input_paths.len());
        for path in &input_paths {
            records.push(read_record(path)?);
        }

        let offset = compute_time_offset(&records);

        for record in &mut records {
            let content_type = record.content_type();
            let route = record.route().to_owned();
            if let Some(body) = record.fields.get_mut("body") {
                redact_body(
                    body,
                    &route,
                    content_type.as_deref(),
                    &mut self.maps,
                    offset,
                );
            }
        }

        for record in &mut records {
            if let Some(body) = record.fields.get_mut("body") {
                second_pass_body(body, &self.maps);
            }
        }

        let mut prepared = Vec::with_capacity(records.len());
        for (index, record) in records.into_iter().enumerate() {
            let file_name = output_file_name(index + 1, record.method(), record.route());
            let value = Value::Object(record.fields);
            let mut text =
                serde_json::to_string_pretty(&value).map_err(|source| RedactError::Json {
                    file: file_name.clone(),
                    source,
                })?;
            text.push('\n');
            prepared.push((file_name, text));
        }

        fs::create_dir_all(out).map_err(|source| RedactError::Io {
            path: out.to_path_buf(),
            source,
        })?;

        let mut written_paths = Vec::with_capacity(prepared.len());
        for (file_name, text) in &prepared {
            let path = out.join(file_name);
            fs::write(&path, text).map_err(|source| RedactError::Io {
                path: path.clone(),
                source,
            })?;
            written_paths.push((file_name.clone(), path));
        }

        let mut findings = Vec::new();
        for (file_name, path) in &written_paths {
            let text = fs::read_to_string(path).map_err(|source| RedactError::Io {
                path: path.clone(),
                source,
            })?;
            let value: Value = serde_json::from_str(&text).map_err(|source| RedactError::Json {
                file: file_name.clone(),
                source,
            })?;
            scan::scan_record(file_name, &value, &self.maps, &mut findings);
        }

        Ok(RedactReport {
            files: written_paths.len(),
            findings,
        })
    }

    /// Read each `*-janus-*.json` file in `raw`, redact it, write it to `out`, and run the leak scan.
    ///
    /// This method creates `out` if it does not exist. It returns [`RedactError::OutputNotEmpty`]
    /// if `out` already holds an entry.
    pub fn redact_janus_dir(
        &mut self,
        raw: &Path,
        out: &Path,
    ) -> Result<RedactReport, RedactError> {
        janus::redact_janus_dir(&mut self.maps, raw, out)
    }
}

/// Summary of one [`Redactor::redact_dir`] run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactReport {
    /// Number of record files that the redactor wrote.
    pub files: usize,
    /// Leak scan findings across the output files.
    pub findings: Vec<Finding>,
}

/// One leak scan finding for an output file.
///
/// The text in `reason` never contains a private value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Name of the output file that triggered the finding.
    pub file: String,
    /// Reason for the finding, with no private value.
    pub reason: String,
}

/// Error returned by [`Redactor::redact_dir`].
///
/// Its display text never contains a private value from a record body.
#[derive(Debug)]
pub enum RedactError {
    /// A file system operation failed.
    Io {
        /// Path of the file or folder.
        path: PathBuf,
        /// The source I/O error.
        source: io::Error,
    },
    /// The output folder already holds one or more entries.
    OutputNotEmpty {
        /// Path of the output folder.
        path: PathBuf,
    },
    /// A record file does not match the expected structure.
    InvalidRecord {
        /// Name of the record file.
        file: String,
        /// Short description of the problem.
        detail: String,
    },
    /// JSON decode or encode failed for a file.
    Json {
        /// Name of the file.
        file: String,
        /// The source JSON error.
        source: serde_json::Error,
    },
}

impl fmt::Display for RedactError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "I/O error at {}: {source}", path.display()),
            Self::OutputNotEmpty { path } => {
                write!(f, "output folder is not empty: {}", path.display())
            }
            Self::InvalidRecord { file, detail } => {
                write!(f, "invalid record file {file}: {detail}")
            }
            Self::Json { file, source } => write!(f, "JSON error in {file}: {source}"),
        }
    }
}

impl Error for RedactError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Json { source, .. } => Some(source),
            Self::OutputNotEmpty { .. } | Self::InvalidRecord { .. } => None,
        }
    }
}

#[derive(Debug)]
pub(super) struct Maps {
    numbers: HashMap<i128, i128>,
    next_number: i128,
    uuids: HashMap<String, String>,
    next_uuid: u64,
    names: HashMap<String, String>,
    next_name_by_key: HashMap<String, usize>,
    emails: HashMap<String, String>,
    next_email: usize,
    ipv4s: HashMap<String, String>,
    next_ipv4: u32,
    hosts: HashMap<String, String>,
    next_host: usize,
    ufrags: HashMap<String, String>,
    next_ufrag: usize,
    pwds: HashMap<String, String>,
    next_pwd: usize,
    foundations: HashMap<String, String>,
    next_foundation: usize,
    media_labels: HashMap<String, String>,
    next_media_label: usize,
    msids: HashMap<String, String>,
    next_msid: usize,
    pub(super) private_strings: BTreeMap<String, (String, String)>,
    pub(super) private_numbers: BTreeMap<String, String>,
}

impl Default for Maps {
    fn default() -> Self {
        Self::new()
    }
}

impl Maps {
    fn new() -> Self {
        Self {
            numbers: HashMap::new(),
            next_number: 1001,
            uuids: HashMap::new(),
            next_uuid: 1,
            names: HashMap::new(),
            next_name_by_key: HashMap::new(),
            emails: HashMap::new(),
            next_email: 1,
            ipv4s: HashMap::new(),
            next_ipv4: 1,
            hosts: HashMap::new(),
            next_host: 1,
            ufrags: HashMap::new(),
            next_ufrag: 1,
            pwds: HashMap::new(),
            next_pwd: 1,
            foundations: HashMap::new(),
            next_foundation: 1,
            media_labels: HashMap::new(),
            next_media_label: 1,
            msids: HashMap::new(),
            next_msid: 1,
            private_strings: BTreeMap::new(),
            private_numbers: BTreeMap::new(),
        }
    }

    pub(super) fn map_number(&mut self, raw: i128) -> i128 {
        let mapped = if let Some(&existing) = self.numbers.get(&raw) {
            existing
        } else {
            let value = self.next_number;
            self.next_number += 1;
            self.numbers.insert(raw, value);
            value
        };
        self.private_numbers
            .entry(raw.to_string())
            .or_insert_with(|| mapped.to_string());
        mapped
    }

    pub(super) fn map_uuid(&mut self, raw: &str, key_label: &str) -> String {
        if raw.is_empty() {
            return String::new();
        }
        let lookup = if url::is_uuid(raw) {
            raw.to_ascii_lowercase()
        } else {
            raw.to_owned()
        };
        let mapped = if let Some(existing) = self.uuids.get(&lookup) {
            existing.clone()
        } else {
            let value = format!("00000000-0000-4000-8000-{:012}", self.next_uuid);
            self.next_uuid += 1;
            self.uuids.insert(lookup.clone(), value.clone());
            value
        };
        self.record_private_string(raw, key_label, &mapped);
        if lookup != raw {
            self.record_private_string(&lookup, key_label, &mapped);
        }
        mapped
    }

    pub(super) fn map_name(&mut self, raw: &str, key: &str) -> String {
        if raw.is_empty() {
            return String::new();
        }
        let mapped = if let Some(existing) = self.names.get(raw) {
            existing.clone()
        } else {
            let counter = self.next_name_by_key.entry(key.to_owned()).or_insert(1);
            let value = format!("made-up-{key}-{}", *counter);
            *counter += 1;
            self.names.insert(raw.to_owned(), value.clone());
            value
        };
        self.record_private_string(raw, key, &mapped);
        mapped
    }

    fn map_email(&mut self, raw: &str, key: &str) -> String {
        if raw.is_empty() {
            return String::new();
        }
        let mapped = if let Some(existing) = self.emails.get(raw) {
            existing.clone()
        } else {
            let value = format!("user{}@example.com", self.next_email);
            self.next_email += 1;
            self.emails.insert(raw.to_owned(), value.clone());
            value
        };
        self.record_private_string(raw, key, &mapped);
        mapped
    }

    pub(super) fn map_ipv4(&mut self, raw: &str) -> String {
        let mapped = if let Some(existing) = self.ipv4s.get(raw) {
            existing.clone()
        } else {
            let octet = ((self.next_ipv4 - 1) % 254) + 1;
            self.next_ipv4 += 1;
            let value = format!("192.0.2.{octet}");
            self.ipv4s.insert(raw.to_owned(), value.clone());
            value
        };
        self.record_private_string(raw, "host", &mapped);
        mapped
    }

    pub(super) fn map_host(&mut self, raw: &str) -> String {
        let lookup = raw.to_ascii_lowercase();
        let mapped = if let Some(existing) = self.hosts.get(&lookup) {
            existing.clone()
        } else {
            let value = format!("host-{}.example.invalid", self.next_host);
            self.next_host += 1;
            self.hosts.insert(lookup.clone(), value.clone());
            value
        };
        self.record_private_string(raw, "host", &mapped);
        if lookup != raw {
            self.record_private_string(&lookup, "host", &mapped);
        }
        mapped
    }

    pub(super) fn record_private_string(&mut self, raw: &str, key_label: &str, replacement: &str) {
        if raw.is_empty() {
            return;
        }
        self.private_strings
            .entry(raw.to_owned())
            .or_insert_with(|| (key_label.to_owned(), replacement.to_owned()));
    }

    pub(super) fn map_ufrag(&mut self, raw: &str) -> String {
        let mapped = if let Some(existing) = self.ufrags.get(raw) {
            existing.clone()
        } else {
            let value = format!("mufrag{}", self.next_ufrag);
            self.next_ufrag += 1;
            self.ufrags.insert(raw.to_owned(), value.clone());
            value
        };
        self.record_private_string(raw, "ice-ufrag", &mapped);
        mapped
    }

    pub(super) fn map_pwd(&mut self, raw: &str) -> String {
        let mapped = if let Some(existing) = self.pwds.get(raw) {
            existing.clone()
        } else {
            let mut value = format!("madeuppassword{}", self.next_pwd);
            while value.len() < 24 {
                value.push('0');
            }
            self.next_pwd += 1;
            self.pwds.insert(raw.to_owned(), value.clone());
            value
        };
        self.record_private_string(raw, "ice-pwd", &mapped);
        mapped
    }

    pub(super) fn map_foundation(&mut self, raw: &str) -> String {
        let mapped = if let Some(existing) = self.foundations.get(raw) {
            existing.clone()
        } else {
            let value = self.next_foundation.to_string();
            self.next_foundation += 1;
            self.foundations.insert(raw.to_owned(), value.clone());
            value
        };
        self.record_private_string(raw, "foundation", &mapped);
        mapped
    }

    pub(super) fn map_media_label(&mut self, raw: &str, key: &str) -> String {
        if raw.split_whitespace().all(sdp::is_public_label) {
            return raw.to_owned();
        }
        let mapped = if let Some(existing) = self.media_labels.get(raw) {
            existing.clone()
        } else {
            let value = format!("made-up-{}", self.next_media_label);
            self.next_media_label += 1;
            self.media_labels.insert(raw.to_owned(), value.clone());
            value
        };
        self.record_private_string(raw, key, &mapped);
        mapped
    }

    pub(super) fn map_msid(&mut self, raw: &str) -> String {
        if raw.split_whitespace().all(sdp::is_public_label) {
            return raw.to_owned();
        }
        let mapped = if let Some(existing) = self.msids.get(raw) {
            existing.clone()
        } else {
            let value = format!("made-up-stream made-up-track-{}", self.next_msid);
            self.next_msid += 1;
            self.msids.insert(raw.to_owned(), value.clone());
            value
        };
        self.record_private_string(raw, "msid", &mapped);
        for token in raw.split_whitespace() {
            if token != "made-up-stream" && !sdp::is_public_label(token) {
                self.record_private_string(token, "msid", &mapped);
            }
        }
        mapped
    }
}

struct LoadedRecord {
    fields: Map<String, Value>,
}

impl LoadedRecord {
    fn method(&self) -> &str {
        self.fields
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    fn route(&self) -> &str {
        self.fields
            .get("route")
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    fn content_type(&self) -> Option<String> {
        self.fields
            .get("content_type")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }
}

pub(super) fn check_output_dir(out: &Path) -> Result<(), RedactError> {
    if !out.exists() {
        return Ok(());
    }
    let metadata = fs::metadata(out).map_err(|source| RedactError::Io {
        path: out.to_path_buf(),
        source,
    })?;
    if !metadata.is_dir() {
        return Err(RedactError::OutputNotEmpty {
            path: out.to_path_buf(),
        });
    }
    let mut entries = fs::read_dir(out).map_err(|source| RedactError::Io {
        path: out.to_path_buf(),
        source,
    })?;
    if entries
        .next()
        .transpose()
        .map_err(|source| RedactError::Io {
            path: out.to_path_buf(),
            source,
        })?
        .is_some()
    {
        return Err(RedactError::OutputNotEmpty {
            path: out.to_path_buf(),
        });
    }
    Ok(())
}

pub(super) fn is_janus_file_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.contains("-janus-") && name.ends_with(".json"))
}

fn list_json_files(raw: &Path) -> Result<Vec<PathBuf>, RedactError> {
    let entries = fs::read_dir(raw).map_err(|source| RedactError::Io {
        path: raw.to_path_buf(),
        source,
    })?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| RedactError::Io {
            path: raw.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.is_file()
            && path.extension().and_then(|e| e.to_str()) == Some("json")
            && !is_janus_file_name(&path)
        {
            files.push(path);
        }
    }
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    Ok(files)
}

fn read_record(path: &Path) -> Result<LoadedRecord, RedactError> {
    let file = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("record.json")
        .to_owned();
    let text = fs::read_to_string(path).map_err(|source| RedactError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let value: Value = serde_json::from_str(&text).map_err(|source| RedactError::Json {
        file: file.clone(),
        source,
    })?;
    let Value::Object(fields) = value else {
        return Err(RedactError::InvalidRecord {
            file,
            detail: "top-level value must be a JSON object".to_owned(),
        });
    };
    for required in ["api", "method", "route"] {
        if !fields.get(required).is_some_and(Value::is_string) {
            return Err(RedactError::InvalidRecord {
                file,
                detail: format!("field \"{required}\" must be a string"),
            });
        }
    }
    if !fields.get("status").is_some_and(Value::is_number) {
        return Err(RedactError::InvalidRecord {
            file,
            detail: "field \"status\" must be a number".to_owned(),
        });
    }
    if !fields.contains_key("body") {
        return Err(RedactError::InvalidRecord {
            file,
            detail: "field \"body\" is not present".to_owned(),
        });
    }
    Ok(LoadedRecord { fields })
}

fn output_file_name(sequence: usize, method: &str, route: &str) -> String {
    let clean_method: String = method
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let mut slug = String::with_capacity(route.len());
    for ch in route.chars() {
        match ch {
            '{' | '}' => {}
            '/' | '\\' => slug.push('_'),
            c if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' => slug.push(c),
            _ => slug.push('_'),
        }
    }
    while slug.contains("..") {
        slug = slug.replace("..", "_");
    }
    format!("{sequence:03}-{clean_method}-{slug}.json")
}

fn compute_time_offset(records: &[LoadedRecord]) -> Duration {
    let mut earliest: Option<PrimitiveDateTime> = None;
    for record in records {
        let content_type = record.content_type();
        if let Some(body) = record.fields.get("body") {
            if let Value::String(text) = body
                && xml::is_xml_body(content_type.as_deref(), text)
            {
                continue;
            }
            find_earliest_time(body, None, false, &mut earliest);
        }
    }
    earliest.map_or(Duration::ZERO, |first| TARGET_EPOCH - first)
}

fn find_earliest_time(
    value: &Value,
    key: Option<&str>,
    in_ice_server: bool,
    earliest: &mut Option<PrimitiveDateTime>,
) {
    match value {
        Value::String(text) => {
            if let Some(k) = key
                && (is_secret_key(k, in_ice_server)
                    || is_id_key(k)
                    || is_name_key(k)
                    || is_email_key(k))
            {
                return;
            }
            if let Some(dt) = parse_timestamp_prefix(text)
                && earliest.is_none_or(|cur| dt < cur)
            {
                *earliest = Some(dt);
            }
        }
        Value::Array(items) => {
            let child_ice = in_ice_server || key.is_some_and(is_ice_server_key);
            if key == Some("snapshots") {
                for item in items {
                    if item.is_object() {
                        find_earliest_time(item, None, child_ice, earliest);
                    }
                }
            } else {
                for item in items {
                    find_earliest_time(item, key, child_ice, earliest);
                }
            }
        }
        Value::Object(map) => {
            let child_ice =
                in_ice_server || key.is_some_and(is_ice_server_key) || looks_like_ice_server(map);
            for (k, v) in map {
                find_earliest_time(v, Some(k.as_str()), child_ice, earliest);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn redact_body(
    body: &mut Value,
    route: &str,
    content_type: Option<&str>,
    maps: &mut Maps,
    offset: Duration,
) {
    if let Value::String(text) = body {
        if xml::is_xml_body(content_type, text) {
            if !xml::is_kept_ecp_route(route) {
                *text = xml::redact_xml(text);
            }
            return;
        }
        if url::is_url(text) {
            *text = url::redact_url(text, maps);
        } else if let Some(shifted) = shift_timestamp(text, offset) {
            *text = shifted;
        }
        return;
    }
    redact_json_value(body, None, false, false, maps, offset);
}

fn redact_json_value(
    value: &mut Value,
    key: Option<&str>,
    in_ice_server: bool,
    in_snapshots: bool,
    maps: &mut Maps,
    offset: Duration,
) {
    match value {
        Value::Object(map) => {
            let child_ice =
                in_ice_server || key.is_some_and(is_ice_server_key) || looks_like_ice_server(map);
            for (k, v) in map.iter_mut() {
                redact_json_value(v, Some(k.as_str()), child_ice, false, maps, offset);
            }
        }
        Value::Array(items) => {
            let child_ice = in_ice_server || key.is_some_and(is_ice_server_key);
            let child_snapshots = key.is_some_and(is_id_list_key);
            for item in items.iter_mut() {
                if child_snapshots {
                    redact_json_value(item, key, child_ice, true, maps, offset);
                } else {
                    redact_json_value(item, key, child_ice, false, maps, offset);
                }
            }
        }
        Value::Null | Value::Bool(_) => {}
        Value::Number(num) => {
            if in_snapshots || key.is_some_and(is_id_key) {
                if let Some(raw) = number_as_i128(num) {
                    let mapped = maps.map_number(raw);
                    if let Some(n) = i128_to_number(mapped) {
                        *num = n;
                    }
                }
            } else if key.is_some_and(|k| is_secret_key(k, in_ice_server)) {
                let raw = num.to_string();
                maps.record_private_string(&raw, key.unwrap_or("secret"), "made-up-secret");
                *value = Value::String("made-up-secret".to_owned());
            }
        }
        Value::String(text) => {
            if let Some(k) = key {
                if is_secret_key(k, in_ice_server) {
                    maps.record_private_string(text, k, "made-up-secret");
                    *text = "made-up-secret".to_owned();
                    return;
                }
                if in_snapshots || is_id_key(k) {
                    let label = if in_snapshots { "snapshots" } else { k };
                    *text = maps.map_uuid(text, label);
                    return;
                }
                if is_name_key(k) {
                    *text = maps.map_name(text, k);
                    return;
                }
                if is_email_key(k) {
                    *text = maps.map_email(text, k);
                    return;
                }
            }
            if url::is_url(text) {
                *text = url::redact_url(text, maps);
                return;
            }
            if let Some(shifted) = shift_timestamp(text, offset) {
                *text = shifted;
                return;
            }
            if let Some(k) = key {
                if is_kept_key(k) {
                    return;
                }
                if !text.is_empty() {
                    *text = format!("made-up-{k}");
                }
            }
        }
    }
}

fn second_pass_body(body: &mut Value, maps: &Maps) {
    if let Value::String(text) = body {
        *text = scan::replace_private_values(text, maps);
        return;
    }
    second_pass_json(body, None, false, maps);
}

fn second_pass_json(value: &mut Value, key: Option<&str>, in_ice_server: bool, maps: &Maps) {
    match value {
        Value::Object(map) => {
            let child_ice =
                in_ice_server || key.is_some_and(is_ice_server_key) || looks_like_ice_server(map);
            for (k, v) in map.iter_mut() {
                second_pass_json(v, Some(k.as_str()), child_ice, maps);
            }
        }
        Value::Array(items) => {
            let child_ice = in_ice_server || key.is_some_and(is_ice_server_key);
            for item in items.iter_mut() {
                second_pass_json(item, key, child_ice, maps);
            }
        }
        Value::String(text) => {
            if let Some(k) = key
                && is_kept_key(k)
                && !is_secret_key(k, in_ice_server)
                && !url::is_url(text)
                && parse_timestamp_prefix(text).is_none()
            {
                *text = scan::replace_private_values(text, maps);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn is_secret_key(key: &str, in_ice_server: bool) -> bool {
    if in_ice_server && key == "username" {
        return true;
    }
    if EXACT_SECRET_KEYS.contains(&key) {
        return true;
    }
    let lower = key.to_ascii_lowercase();
    lower.contains("token")
        || lower.contains("secret")
        || lower.contains("password")
        || lower.contains("credential")
}

fn is_ice_server_key(key: &str) -> bool {
    key.to_ascii_lowercase().contains("ice_server")
}

fn looks_like_ice_server(map: &Map<String, Value>) -> bool {
    map.contains_key("urls") && (map.contains_key("username") || map.contains_key("credential"))
}

/// Return `true` for a key that holds a list of IDs, for example `snapshots` or `children`.
fn is_id_list_key(key: &str) -> bool {
    key == "snapshots" || key == "children" || key.ends_with("_ids")
}

fn is_id_key(key: &str) -> bool {
    key == "id" || key.ends_with("_id") || key == "instance_uuid"
}

fn is_name_key(key: &str) -> bool {
    NAME_KEYS.contains(&key)
}

fn is_email_key(key: &str) -> bool {
    EMAIL_KEYS.contains(&key)
}

fn is_kept_key(key: &str) -> bool {
    KEPT_KEYS.contains(&key)
}

pub(super) fn number_as_i128(num: &Number) -> Option<i128> {
    if let Some(v) = num.as_i64() {
        Some(i128::from(v))
    } else {
        num.as_u64().map(i128::from)
    }
}

pub(super) fn i128_to_number(value: i128) -> Option<Number> {
    if let Ok(v) = i64::try_from(value) {
        Some(Number::from(v))
    } else if let Ok(v) = u64::try_from(value) {
        Some(Number::from(v))
    } else {
        None
    }
}

fn parse_timestamp_prefix(text: &str) -> Option<PrimitiveDateTime> {
    let bytes = text.as_bytes();
    if bytes.len() < TIMESTAMP_LEN {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    for (index, byte) in bytes[..TIMESTAMP_LEN].iter().enumerate() {
        if matches!(index, 4 | 7 | 10 | 13 | 16) {
            continue;
        }
        if !byte.is_ascii_digit() {
            return None;
        }
    }
    PrimitiveDateTime::parse(&text[..TIMESTAMP_LEN], TIMESTAMP_FORMAT).ok()
}

fn shift_timestamp(text: &str, offset: Duration) -> Option<String> {
    let dt = parse_timestamp_prefix(text)?;
    let shifted = dt + offset;
    let formatted = shifted.format(TIMESTAMP_FORMAT).ok()?;
    Some(format!("{formatted}{}", &text[TIMESTAMP_LEN..]))
}
