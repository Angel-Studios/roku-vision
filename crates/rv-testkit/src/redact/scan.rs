//! Second-pass text replacement and leak scan on redacted output files.

use std::collections::BTreeSet;
use std::net::Ipv4Addr;

use serde_json::Value;

use super::{Finding, Maps};

/// Minimum length of a private string for the second pass and the leak scan.
const MIN_PRIVATE_STRING_LEN: usize = 4;

/// Minimum digit count of a mapped number for the second pass and the leak scan.
const MIN_PRIVATE_NUMBER_DIGITS: usize = 3;

/// Number keys that hold a count, a time, or a limit. A value there is not an ID, so the
/// number scan skips it, also when it is equal to a private ID.
const COUNT_KEYS: [&str; 14] = [
    "status",
    "runtime",
    "max_runtime",
    "max_project_runtime",
    "max_devices",
    "max_snapshots",
    "mins_limit",
    "mins_used",
    "value",
    "tv",
    "stb",
    "code",
    "error_code",
    "sdpMLineIndex",
];

/// Return a list of private strings sorted from longest to shortest.
fn sorted_private_strings(maps: &Maps) -> Vec<(&str, &str, &str)> {
    let mut entries: Vec<(&str, &str, &str)> = maps
        .private_strings
        .iter()
        .filter(|(raw, (_, replacement))| {
            raw.len() >= MIN_PRIVATE_STRING_LEN && raw.as_str() != replacement.as_str()
        })
        .map(|(raw, (key, replacement))| (raw.as_str(), key.as_str(), replacement.as_str()))
        .collect();
    entries.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(b.0)));
    entries
}

/// Return a list of mapped numbers (3 or more digits) sorted from longest to shortest.
fn sorted_private_numbers(maps: &Maps) -> Vec<(&str, &str)> {
    let mut entries: Vec<(&str, &str)> = maps
        .private_numbers
        .iter()
        .filter(|(raw, replacement)| {
            digit_count(raw) >= MIN_PRIVATE_NUMBER_DIGITS && raw.as_str() != replacement.as_str()
        })
        .map(|(raw, replacement)| (raw.as_str(), replacement.as_str()))
        .collect();
    entries.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(b.0)));
    entries
}

/// Replace each private value from the maps in `text` without a second scan of the output.
pub(super) fn replace_private_values(text: &str, maps: &Maps) -> String {
    let strings = sorted_private_strings(maps);
    let numbers = sorted_private_numbers(maps);
    if strings.is_empty() && numbers.is_empty() {
        return text.to_owned();
    }

    let mut out = String::with_capacity(text.len());
    let mut index = 0;

    while index < text.len() {
        let slice = &text[index..];
        let mut matched: Option<(usize, &str)> = None;

        for &(raw, _, replacement) in &strings {
            if slice.starts_with(raw) {
                matched = Some((raw.len(), replacement));
                break;
            }
        }

        if let Some((num_len, num_rep)) = match_whole_number(text, index, &numbers)
            && matched.is_none_or(|(str_len, _)| num_len > str_len)
        {
            matched = Some((num_len, num_rep));
        }

        if let Some((len, replacement)) = matched {
            out.push_str(replacement);
            index += len;
        } else {
            let Some(ch) = slice.chars().next() else {
                break;
            };
            out.push(ch);
            index += ch.len_utf8();
        }
    }

    out
}

/// Scan a parsed output record JSON value and add each finding to `findings`.
pub(super) fn scan_record(file: &str, record: &Value, maps: &Maps, findings: &mut Vec<Finding>) {
    let strings = sorted_private_strings(maps);
    let numbers = sorted_private_numbers(maps);
    let made_up_numbers: BTreeSet<&str> =
        maps.private_numbers.values().map(String::as_str).collect();
    let mut reasons: BTreeSet<String> = BTreeSet::new();
    scan_value(
        record,
        None,
        &strings,
        &numbers,
        &made_up_numbers,
        &mut reasons,
    );

    for reason in reasons {
        findings.push(Finding {
            file: file.to_owned(),
            reason,
        });
    }
}

fn scan_value(
    value: &Value,
    key: Option<&str>,
    strings: &[(&str, &str, &str)],
    numbers: &[(&str, &str)],
    made_up_numbers: &BTreeSet<&str>,
    reasons: &mut BTreeSet<String>,
) {
    match value {
        Value::String(text) => scan_text(text, strings, numbers, reasons),
        Value::Array(items) => {
            for item in items {
                scan_value(item, key, strings, numbers, made_up_numbers, reasons);
            }
        }
        Value::Object(map) => {
            for (child_key, val) in map {
                scan_value(
                    val,
                    Some(child_key.as_str()),
                    strings,
                    numbers,
                    made_up_numbers,
                    reasons,
                );
            }
        }
        Value::Number(number) => {
            if !key.is_some_and(|k| COUNT_KEYS.contains(&k)) {
                scan_number(&number.to_string(), numbers, made_up_numbers, reasons);
            }
        }
        Value::Null | Value::Bool(_) => {}
    }
}

/// Give a finding for a JSON number that is a private ID and not a made-up value.
fn scan_number(
    text: &str,
    numbers: &[(&str, &str)],
    made_up_numbers: &BTreeSet<&str>,
    reasons: &mut BTreeSet<String>,
) {
    let private = numbers.iter().any(|&(raw, _)| raw == text);
    if private && !made_up_numbers.contains(text) {
        reasons.insert(String::from("private ID number in a JSON number"));
    }
}

fn scan_text(
    text: &str,
    strings: &[(&str, &str, &str)],
    numbers: &[(&str, &str)],
    reasons: &mut BTreeSet<String>,
) {
    for &(raw, key, _) in strings {
        if text.contains(raw) {
            reasons.insert(format!("private string value of key \"{key}\""));
        }
    }

    if !numbers.is_empty() {
        for (index, _) in text.char_indices() {
            if match_whole_number(text, index, numbers).is_some() {
                reasons.insert("private mapped number in string".to_owned());
                break;
            }
        }
    }

    if contains_disallowed_ipv4(text) {
        reasons.insert("IPv4 address outside 192.0.2.0/24".to_owned());
    }

    if contains_disallowed_candidate(text) {
        reasons.insert("candidate address outside 192.0.2.0/24".to_owned());
    }

    if text.contains("eyJ") {
        reasons.insert("JWT text".to_owned());
    }
}

fn match_whole_number<'a>(
    text: &str,
    index: usize,
    numbers: &[(&str, &'a str)],
) -> Option<(usize, &'a str)> {
    let slice = &text[index..];
    let prev = text[..index].chars().next_back();
    if prev.is_some_and(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    for &(raw, replacement) in numbers {
        if let Some(rest) = slice.strip_prefix(raw) {
            let after = rest.chars().next();
            if after.is_none_or(|c| !c.is_ascii_alphanumeric()) {
                return Some((raw.len(), replacement));
            }
        }
    }
    None
}

fn digit_count(text: &str) -> usize {
    text.bytes().filter(u8::is_ascii_digit).count()
}

/// Return true when `text` contains an IPv4 address outside `192.0.2.0/24` and `127.0.0.1`.
fn contains_disallowed_ipv4(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        if i > 0
            && (bytes[i - 1].is_ascii_digit()
                || (bytes[i - 1] == b'.' && i >= 2 && bytes[i - 2].is_ascii_digit()))
        {
            i += 1;
            continue;
        }

        let start = i;
        let mut dots = 0usize;
        let mut j = i;
        while j < bytes.len() {
            if bytes[j].is_ascii_digit() {
                j += 1;
            } else if bytes[j] == b'.' && j + 1 < bytes.len() && bytes[j + 1].is_ascii_digit() {
                dots += 1;
                j += 1;
            } else {
                break;
            }
        }

        if dots == 3
            && let Ok(addr) = text[start..j].parse::<Ipv4Addr>()
        {
            let octets = addr.octets();
            let is_doc_range = octets[0] == 192 && octets[1] == 0 && octets[2] == 2;
            let is_loopback = addr == Ipv4Addr::LOCALHOST;
            if !is_doc_range && !is_loopback {
                return true;
            }
        }

        i = j;
    }

    false
}

/// Give `true` when `text` holds a candidate line whose address or `raddr` is
/// not in `192.0.2.0/24` and is not a `.invalid` host.
fn contains_disallowed_candidate(text: &str) -> bool {
    const PREFIX: &str = "candidate:";
    for raw_line in text.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        let mut search_from = 0;
        while let Some(rel) = line[search_from..].find(PREFIX) {
            let pos = search_from + rel;
            let boundary_ok = pos == 0
                || line[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|ch| !ch.is_ascii_alphanumeric());
            if boundary_ok && candidate_tail_has_disallowed_addr(&line[pos + PREFIX.len()..]) {
                return true;
            }
            search_from = pos + PREFIX.len();
        }
    }
    false
}

fn candidate_tail_has_disallowed_addr(tail: &str) -> bool {
    let tokens: Vec<&str> = tail.split_whitespace().collect();
    if let Some(&addr) = tokens.get(4)
        && !is_allowed_candidate_addr(addr)
    {
        return true;
    }
    let mut idx = 6;
    while idx + 1 < tokens.len() {
        if tokens[idx] == "raddr" && !is_allowed_candidate_addr(tokens[idx + 1]) {
            return true;
        }
        idx += 1;
    }
    false
}

fn is_allowed_candidate_addr(addr: &str) -> bool {
    if let Ok(ip) = addr.parse::<Ipv4Addr>() {
        let octets = ip.octets();
        return octets[0] == 192 && octets[1] == 0 && octets[2] == 2;
    }
    addr.to_ascii_lowercase().ends_with(".invalid")
}
