//! Redaction of recorded Janus signaling messages.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::{
    Maps, RedactError, RedactReport, check_output_dir, i128_to_number, is_janus_file_name,
    number_as_i128, scan, sdp,
};

const SECRET_KEYS: [&str; 4] = ["apisecret", "pin", "token", "secret"];
const ID_KEYS: [&str; 4] = ["session_id", "handle_id", "sender", "id"];
const KEPT_KEYS: [&str; 13] = [
    "janus",
    "plugin",
    "request",
    "streaming",
    "status",
    "type",
    "sdpMid",
    "sdpMLineIndex",
    "completed",
    "reason",
    "error",
    "error_code",
    "code",
];

struct LoadedJanus {
    raw_name: String,
    fields: Map<String, Value>,
}

pub(super) fn redact_janus_dir(
    maps: &mut Maps,
    raw: &Path,
    out: &Path,
) -> Result<RedactReport, RedactError> {
    check_output_dir(out)?;

    let input_paths = list_janus_files(raw)?;
    let mut records = Vec::with_capacity(input_paths.len());
    for path in &input_paths {
        records.push(read_janus_record(path)?);
    }

    for record in &mut records {
        if let Some(body) = record.fields.get_mut("body") {
            redact_value(body, None, None, maps);
        }
    }

    for record in &mut records {
        if let Some(body) = record.fields.get_mut("body") {
            second_pass(body, None, maps);
        }
    }

    let mut prepared = Vec::with_capacity(records.len());
    for (index, record) in records.into_iter().enumerate() {
        let direction = record
            .fields
            .get("direction")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let janus_type = record
            .fields
            .get("body")
            .and_then(|body| body.get("janus"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let file_name = output_file_name(index + 1, &record.raw_name, direction, janus_type);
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
        scan::scan_record(file_name, &value, maps, &mut findings);
    }

    Ok(RedactReport {
        files: written_paths.len(),
        findings,
    })
}

fn list_janus_files(raw: &Path) -> Result<Vec<PathBuf>, RedactError> {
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
        if path.is_file() && is_janus_file_name(&path) {
            files.push(path);
        }
    }
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    Ok(files)
}

fn read_janus_record(path: &Path) -> Result<LoadedJanus, RedactError> {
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
    if fields.get("api").and_then(Value::as_str) != Some("janus") {
        return Err(RedactError::InvalidRecord {
            file,
            detail: "field \"api\" must be \"janus\"".to_owned(),
        });
    }
    if !matches!(
        fields.get("direction").and_then(Value::as_str),
        Some("in" | "out")
    ) {
        return Err(RedactError::InvalidRecord {
            file,
            detail: "field \"direction\" must be \"in\" or \"out\"".to_owned(),
        });
    }
    if !fields.contains_key("body") {
        return Err(RedactError::InvalidRecord {
            file,
            detail: "field \"body\" is not present".to_owned(),
        });
    }
    Ok(LoadedJanus {
        raw_name: file,
        fields,
    })
}

fn output_file_name(
    sequence: usize,
    raw_name: &str,
    fallback_dir: &str,
    fallback_type: &str,
) -> String {
    let (dir, kind) = raw_name
        .split_once("-janus-")
        .and_then(|(_, rest)| rest.strip_suffix(".json"))
        .and_then(|stem| stem.split_once('-'))
        .filter(|(d, k)| matches!(*d, "in" | "out") && !k.is_empty())
        .unwrap_or((fallback_dir, fallback_type));

    let clean_dir = sanitize_segment(dir);
    let clean_kind = sanitize_segment(kind);
    format!("{sequence:03}-janus-{clean_dir}-{clean_kind}.json")
}

fn sanitize_segment(text: &str) -> String {
    let mut out: String = text
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    while out.contains("..") {
        out = out.replace("..", "_");
    }
    if out.is_empty() {
        "unknown".to_owned()
    } else {
        out
    }
}

fn redact_value(value: &mut Value, parent_key: Option<&str>, key: Option<&str>, maps: &mut Maps) {
    match value {
        Value::Object(map) => {
            for (child_key, child_val) in map.iter_mut() {
                redact_value(child_val, key, Some(child_key.as_str()), maps);
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                redact_value(item, parent_key, key, maps);
            }
        }
        Value::Null | Value::Bool(_) => {}
        Value::Number(num) => {
            if let Some(k) = key {
                if SECRET_KEYS.contains(&k) {
                    let raw = num.to_string();
                    maps.record_private_string(&raw, k, "made-up-secret");
                    *value = Value::String("made-up-secret".to_owned());
                } else if ID_KEYS.contains(&k)
                    && let Some(raw) = number_as_i128(num)
                    && let Some(mapped) = i128_to_number(maps.map_number(raw))
                {
                    *num = mapped;
                }
            }
        }
        Value::String(text) => {
            let Some(k) = key else {
                return;
            };
            if SECRET_KEYS.contains(&k) {
                maps.record_private_string(text, k, "made-up-secret");
                *text = "made-up-secret".to_owned();
                return;
            }
            if ID_KEYS.contains(&k) {
                if let Ok(raw) = text.parse::<i128>() {
                    *text = maps.map_number(raw).to_string();
                } else {
                    *text = maps.map_uuid(text, k);
                }
                return;
            }
            if k == "transaction" {
                *text = maps.map_name(text, "transaction");
                return;
            }
            if parent_key == Some("jsep") && k == "sdp" {
                *text = sdp::redact_sdp(text, maps);
                return;
            }
            if parent_key == Some("candidate") && k == "candidate" {
                *text = sdp::redact_candidate(text, maps);
                return;
            }
            if KEPT_KEYS.contains(&k) {
                return;
            }
            if !text.is_empty() {
                let replacement = format!("made-up-{k}");
                maps.record_private_string(text, k, &replacement);
                *text = replacement;
            }
        }
    }
}

fn second_pass(value: &mut Value, key: Option<&str>, maps: &Maps) {
    match value {
        Value::Object(map) => {
            for (child_key, child_val) in map.iter_mut() {
                second_pass(child_val, Some(child_key.as_str()), maps);
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                second_pass(item, key, maps);
            }
        }
        Value::String(text) => {
            if let Some(k) = key
                && KEPT_KEYS.contains(&k)
            {
                *text = scan::replace_private_values(text, maps);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}
