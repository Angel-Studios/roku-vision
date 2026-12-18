//! Redaction helpers for URL strings and UUID values.

use std::net::Ipv4Addr;

use super::Maps;

/// The public RCE domain. Each host in it is a Roku service host, for example the API
/// hosts and the TURN host, so it stays unchanged.
const RCE_DOMAIN: &str = "rce.roku.com";

/// URL scheme prefixes that trigger URL redaction, longest first.
const SCHEME_PREFIXES: [&str; 12] = [
    "https://", "http://", "turns://", "turn://", "stuns://", "stun://", "wss://", "ws://",
    "turns:", "turn:", "stuns:", "stun:",
];

/// Return true when `text` is a standard 36-character UUID with ASCII hex digits.
pub(super) fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            if *byte != b'-' {
                return false;
            }
        } else if !byte.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Return true when `text` starts with a URL scheme that the rules cover.
pub(super) fn is_url(text: &str) -> bool {
    scheme_prefix(text).is_some()
}

/// Redact a URL string with the rules of this module.
pub(super) fn redact_url(text: &str, maps: &mut Maps) -> String {
    let Some(prefix) = scheme_prefix(text) else {
        return text.to_owned();
    };
    let rest = &text[prefix.len()..];

    // Drop any fragment so it cannot hold a private value.
    let without_fragment = rest.split_once('#').map_or(rest, |(head, _)| head);
    let (before_query, query) = without_fragment
        .split_once('?')
        .map_or((without_fragment, None), |(head, tail)| (head, Some(tail)));
    let (authority, path) = before_query
        .split_once('/')
        .map_or((before_query, ""), |(head, _)| {
            (&before_query[..head.len()], &before_query[head.len()..])
        });

    let mut out = String::with_capacity(text.len());
    out.push_str(prefix);
    out.push_str(&redact_authority(authority, maps));
    out.push_str(&redact_path(path, maps));

    if let Some(query_text) = query {
        let kept = redact_query(query_text, maps);
        if !kept.is_empty() {
            out.push('?');
            out.push_str(&kept);
        }
    }

    out
}

fn scheme_prefix(text: &str) -> Option<&str> {
    for prefix in SCHEME_PREFIXES {
        if text.len() >= prefix.len()
            && text.is_char_boundary(prefix.len())
            && text[..prefix.len()].eq_ignore_ascii_case(prefix)
        {
            return Some(&text[..prefix.len()]);
        }
    }
    None
}

fn redact_authority(authority: &str, maps: &mut Maps) -> String {
    if authority.is_empty() {
        return String::new();
    }

    let (userinfo, host_port) = authority
        .rsplit_once('@')
        .map_or((None, authority), |(u, h)| (Some(u), h));

    let mut out = String::new();
    if let Some(info) = userinfo {
        if !info.is_empty() {
            maps.record_private_string(info, "userinfo", "made-up");
        }
        out.push_str("made-up@");
    }

    let (host, port) = split_host_port(host_port);
    if !host.is_empty() {
        out.push_str(&redact_host(host, maps));
    }
    if let Some(port_text) = port {
        out.push(':');
        out.push_str(port_text);
    }
    out
}

fn split_host_port(host_port: &str) -> (&str, Option<&str>) {
    if let Some(after_open) = host_port.strip_prefix('[') {
        if let Some(close) = after_open.find(']') {
            let host = &after_open[..close];
            let tail = &after_open[close + 1..];
            let port = tail
                .strip_prefix(':')
                .filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
            return (host, port);
        }
        return (host_port, None);
    }

    if let Some((head, tail)) = host_port.rsplit_once(':')
        && !tail.is_empty()
        && tail.bytes().all(|b| b.is_ascii_digit())
    {
        return (head, Some(tail));
    }
    (host_port, None)
}

fn redact_host(host: &str, maps: &mut Maps) -> String {
    if is_public_rce_host(host) {
        return host.to_owned();
    }
    if host.parse::<Ipv4Addr>().is_ok() {
        return maps.map_ipv4(host);
    }
    maps.map_host(host)
}

fn redact_path(path: &str, maps: &mut Maps) -> String {
    if path.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(path.len());
    for (index, segment) in path.split('/').enumerate() {
        if index > 0 {
            out.push('/');
        }
        if is_uuid(segment) {
            out.push_str(&maps.map_uuid(segment, "url_uuid"));
        } else {
            out.push_str(segment);
        }
    }
    out
}

fn redact_query(query: &str, maps: &mut Maps) -> String {
    let mut kept = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair
            .split_once('=')
            .map_or((pair, None), |(k, v)| (k, Some(v)));
        if key.eq_ignore_ascii_case("transport") {
            kept.push(pair);
        } else if let Some(val) = value
            && is_secret_query_key(key)
        {
            maps.record_private_string(val, key, "made-up-secret");
        }
    }
    kept.join("&")
}

fn is_secret_query_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("token")
        || lower.contains("secret")
        || lower.contains("password")
        || lower.contains("credential")
}

/// Return `true` for `rce.roku.com` and for each host below it.
fn is_public_rce_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    lower == RCE_DOMAIN
        || lower
            .strip_suffix(RCE_DOMAIN)
            .is_some_and(|head| head.ends_with('.'))
}

#[cfg(test)]
mod tests {
    use super::is_public_rce_host;

    #[test]
    fn public_rce_hosts_stay() {
        for host in [
            "api.rce.roku.com",
            "device.rce.roku.com",
            "ice.rce.roku.com",
            "RCE.ROKU.COM",
        ] {
            assert!(is_public_rce_host(host), "host: {host}");
        }
        for host in [
            "evilrce.roku.com",
            "rce.roku.com.example.org",
            "host-1.example.invalid",
        ] {
            assert!(!is_public_rce_host(host), "host: {host}");
        }
    }
}
