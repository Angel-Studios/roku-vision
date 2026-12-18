//! SDP and ICE candidate redaction helpers for Janus signaling records.

use std::fmt::Write as _;
use std::net::{Ipv4Addr, Ipv6Addr};

use super::Maps;

/// Redact an SDP text and keep the line-end form of the input.
pub(super) fn redact_sdp(sdp: &str, maps: &mut Maps) -> String {
    let mut out = String::with_capacity(sdp.len());
    for chunk in sdp.split_inclusive('\n') {
        let (line, ending) = if let Some(stripped) = chunk.strip_suffix("\r\n") {
            (stripped, "\r\n")
        } else if let Some(stripped) = chunk.strip_suffix('\n') {
            (stripped, "\n")
        } else {
            (chunk, "")
        };
        out.push_str(&redact_sdp_line(line, maps));
        out.push_str(ending);
    }
    out
}

/// Redact a trickle candidate string (`candidate:...` or empty).
pub(super) fn redact_candidate(value: &str, maps: &mut Maps) -> String {
    if value.is_empty() {
        return String::new();
    }
    if let Some(rest) = value.strip_prefix("candidate:") {
        return format!("candidate:{}", redact_candidate_body(rest, maps));
    }
    if let Some(rest) = value.strip_prefix("a=candidate:") {
        return format!("a=candidate:{}", redact_candidate_body(rest, maps));
    }
    maps.record_private_string(value, "candidate", "made-up-candidate");
    "made-up-candidate".to_owned()
}

fn redact_sdp_line(line: &str, maps: &mut Maps) -> String {
    if let Some(rest) = line.strip_prefix("o=") {
        return format!("o={}", redact_origin(rest, maps));
    }
    if let Some(rest) = line.strip_prefix("c=") {
        return format!("c={}", redact_connection(rest, maps));
    }
    if let Some(rest) = line.strip_prefix("a=ice-ufrag:") {
        return format!("a=ice-ufrag:{}", maps.map_ufrag(rest));
    }
    if let Some(rest) = line.strip_prefix("a=ice-pwd:") {
        return format!("a=ice-pwd:{}", maps.map_pwd(rest));
    }
    if let Some(rest) = line.strip_prefix("a=fingerprint:") {
        return format!("a=fingerprint:{}", redact_fingerprint(rest, maps));
    }
    if let Some(rest) = line.strip_prefix("a=candidate:") {
        return format!("a=candidate:{}", redact_candidate_body(rest, maps));
    }
    if let Some(rest) = line.strip_prefix("a=ssrc:") {
        return format!("a=ssrc:{}", redact_ssrc(rest, maps));
    }
    if let Some(rest) = line.strip_prefix("a=ssrc-group:") {
        return format!("a=ssrc-group:{}", redact_ssrc_group(rest, maps));
    }
    if let Some(rest) = line.strip_prefix("a=msid:") {
        return format!("a=msid:{}", maps.map_msid(rest));
    }
    if let Some(rest) = line.strip_prefix("a=msid-semantic:") {
        return format!("a=msid-semantic:{}", redact_msid_semantic(rest, maps));
    }
    line.to_owned()
}

fn redact_origin(rest: &str, maps: &mut Maps) -> String {
    let mut parts: Vec<String> = rest.split_whitespace().map(str::to_owned).collect();
    if parts.len() < 6 {
        return rest.to_owned();
    }
    if parts[0] != "-" && !parts[0].is_empty() {
        maps.record_private_string(&parts[0], "origin_user", "made-up");
        parts[0] = "made-up".to_owned();
    }
    parts[1] = map_sdp_number(&parts[1], "origin_sess_id", maps);
    parts[2] = map_sdp_number(&parts[2], "origin_sess_version", maps);
    let addr = &parts[5];
    if addr.parse::<Ipv6Addr>().is_ok() {
        parts[4] = "IP4".to_owned();
    }
    parts[5] = map_sdp_address(&parts[5], maps);
    parts.join(" ")
}

fn redact_connection(rest: &str, maps: &mut Maps) -> String {
    let mut parts: Vec<String> = rest.split_whitespace().map(str::to_owned).collect();
    if parts.len() < 3 {
        return rest.to_owned();
    }
    let (addr, suffix) = parts[2]
        .split_once('/')
        .map_or((parts[2].as_str(), ""), |(head, tail)| (head, tail));
    let is_v6 = addr.parse::<Ipv6Addr>().is_ok();
    let mapped = map_sdp_address(addr, maps);
    let new_conn = if suffix.is_empty() {
        mapped
    } else {
        format!("{mapped}/{suffix}")
    };
    if is_v6 {
        parts[1] = "IP4".to_owned();
    }
    parts[2] = new_conn;
    parts.join(" ")
}

fn redact_fingerprint(rest: &str, maps: &mut Maps) -> String {
    let Some((alg, hex)) = rest.split_once(' ') else {
        return rest.to_owned();
    };
    let pair_count = hex.split(':').filter(|part| !part.is_empty()).count();
    let mut mapped = String::with_capacity(pair_count.saturating_mul(3));
    for idx in 0..pair_count {
        if idx > 0 {
            mapped.push(':');
        }
        let _ = write!(&mut mapped, "{:02x}", idx & 0xff);
    }
    maps.record_private_string(hex, "fingerprint", &mapped);
    format!("{alg} {mapped}")
}

fn redact_candidate_body(rest: &str, maps: &mut Maps) -> String {
    let mut tokens: Vec<String> = rest.split_whitespace().map(str::to_owned).collect();
    if tokens.is_empty() {
        return String::new();
    }
    tokens[0] = maps.map_foundation(&tokens[0]);
    if tokens.len() > 4 {
        tokens[4] = map_sdp_address(&tokens[4], maps);
    }
    let mut idx = 6;
    while idx + 1 < tokens.len() {
        if tokens[idx] == "raddr" {
            tokens[idx + 1] = map_sdp_address(&tokens[idx + 1], maps);
            idx += 2;
        } else if tokens[idx] == "ufrag" {
            tokens[idx + 1] = maps.map_ufrag(&tokens[idx + 1]);
            idx += 2;
        } else {
            idx += 1;
        }
    }
    tokens.join(" ")
}

fn redact_ssrc(rest: &str, maps: &mut Maps) -> String {
    let Some((ssrc_raw, attr)) = rest.split_once(' ') else {
        return map_sdp_number(rest, "ssrc", maps);
    };
    let mapped_ssrc = map_sdp_number(ssrc_raw, "ssrc", maps);
    if let Some((key, value)) = attr.split_once(':')
        && matches!(key, "cname" | "msid" | "mslabel" | "label")
    {
        let mapped_val = maps.map_media_label(value, key);
        if key == "msid" {
            for token in value.split_whitespace() {
                if token != "made-up-stream" && !is_public_label(token) {
                    maps.record_private_string(token, key, &mapped_val);
                }
            }
        }
        return format!("{mapped_ssrc} {key}:{mapped_val}");
    }
    format!("{mapped_ssrc} {attr}")
}

fn redact_ssrc_group(rest: &str, maps: &mut Maps) -> String {
    let mut parts: Vec<String> = rest.split_whitespace().map(str::to_owned).collect();
    for item in parts.iter_mut().skip(1) {
        *item = map_sdp_number(item, "ssrc", maps);
    }
    parts.join(" ")
}

/// Return `true` for a fixed stream label of the Janus server, for example `janus`,
/// `janusa`, or `janusv`, and for `*`. These labels are the same in each Janus session.
/// They hold no private value, so the redaction keeps them.
pub(super) fn is_public_label(token: &str) -> bool {
    token == "*"
        || (token.starts_with("janus")
            && token.len() <= 10
            && token.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn redact_msid_semantic(rest: &str, maps: &mut Maps) -> String {
    let leading = if rest.starts_with(' ') { " " } else { "" };
    let mut parts: Vec<String> = rest.split_whitespace().map(str::to_owned).collect();
    for token in parts.iter_mut().skip(1) {
        if !is_public_label(token) && token != "made-up-stream" {
            maps.record_private_string(token, "msid", "made-up-stream");
            *token = "made-up-stream".to_owned();
        }
    }
    format!("{leading}{}", parts.join(" "))
}

fn map_sdp_number(raw: &str, label: &str, maps: &mut Maps) -> String {
    if let Ok(num) = raw.parse::<i128>() {
        return maps.map_number(num).to_string();
    }
    maps.map_media_label(raw, label)
}

fn map_sdp_address(addr: &str, maps: &mut Maps) -> String {
    if addr.parse::<Ipv4Addr>().is_ok() || addr.parse::<Ipv6Addr>().is_ok() {
        maps.map_ipv4(addr)
    } else {
        maps.map_host(addr)
    }
}
