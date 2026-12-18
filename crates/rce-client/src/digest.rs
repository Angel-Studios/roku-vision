//! HTTP digest authentication (RFC 7616 and RFC 2617) for the developer installer.

use std::fmt::Write as _;

use md5::{Digest as _, Md5};
use sha2::Sha256;

use crate::{Error, ErrorKind, Result};

/// Hash algorithm declared by a `Digest` challenge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Algorithm {
    /// `MD5`
    Md5,
    /// `MD5-sess`
    Md5Sess,
    /// `SHA-256`
    Sha256,
    /// `SHA-256-sess`
    Sha256Sess,
}

impl Algorithm {
    fn as_str(self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Md5Sess => "MD5-sess",
            Self::Sha256 => "SHA-256",
            Self::Sha256Sess => "SHA-256-sess",
        }
    }

    fn is_session(self) -> bool {
        matches!(self, Self::Md5Sess | Self::Sha256Sess)
    }
}

/// Parsed fields of an HTTP `Digest` challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Challenge {
    pub(crate) realm: String,
    pub(crate) nonce: String,
    pub(crate) opaque: Option<String>,
    pub(crate) qop: Vec<String>,
    pub(crate) algorithm: Algorithm,
    #[allow(dead_code)] // Parsed per RFC 7616; reserved for future stale-nonce handling.
    pub(crate) stale: bool,
}

/// Input parameters to compute an HTTP `Digest` response header.
pub(crate) struct DigestInput<'a> {
    pub(crate) username: &'a str,
    pub(crate) password: &'a str,
    pub(crate) method: &'a str,
    pub(crate) uri: &'a str,
    pub(crate) nc: u32,
    pub(crate) cnonce: &'a str,
}

/// Find the first valid `Digest` challenge in one or more `WWW-Authenticate` values.
pub(crate) fn find_challenge<'a>(values: impl IntoIterator<Item = &'a str>) -> Option<Challenge> {
    for value in values {
        if let Some(params) = strip_digest_scheme(value)
            && let Ok(challenge) = parse_params_to_challenge(params)
        {
            return Some(challenge);
        }
    }
    None
}

/// Parse a `Digest` challenge, with or without the leading `Digest ` scheme name.
#[cfg(test)]
pub(crate) fn parse_challenge(value: &str) -> Result<Challenge> {
    let params = strip_digest_scheme(value).unwrap_or_else(|| value.trim());
    parse_params_to_challenge(params)
}

/// Generate a client nonce of 16 random bytes formatted as lower-case hex.
pub(crate) fn new_cnonce() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("system random source is available");
    hex_lower(&bytes)
}

/// Build the full `Authorization` header value with the `Digest ` prefix.
///
/// Returns [`ErrorKind::Protocol`] when `qop` is present and does not include `auth`.
pub(crate) fn authorization(challenge: &Challenge, input: &DigestInput<'_>) -> Result<String> {
    let use_auth = if challenge.qop.is_empty() {
        false
    } else if challenge.qop.iter().any(|q| q == "auth") {
        true
    } else {
        return Err(Error::new(
            ErrorKind::Protocol,
            "The digest challenge has no supported qop value.",
        ));
    };

    let mut ha1 = hash_hex(
        challenge.algorithm,
        &format!("{}:{}:{}", input.username, challenge.realm, input.password),
    );
    if challenge.algorithm.is_session() {
        ha1 = hash_hex(
            challenge.algorithm,
            &format!("{ha1}:{}:{}", challenge.nonce, input.cnonce),
        );
    }

    let ha2 = hash_hex(
        challenge.algorithm,
        &format!("{}:{}", input.method, input.uri),
    );

    let (response, nc_hex) = if use_auth {
        let nc_hex = format!("{:08x}", input.nc);
        let resp = hash_hex(
            challenge.algorithm,
            &format!(
                "{ha1}:{}:{nc_hex}:{}:auth:{ha2}",
                challenge.nonce, input.cnonce
            ),
        );
        (resp, Some(nc_hex))
    } else {
        let resp = hash_hex(
            challenge.algorithm,
            &format!("{ha1}:{}:{ha2}", challenge.nonce),
        );
        (resp, None)
    };

    let mut parts = vec![
        format!("username={}", quote_value(input.username)),
        format!("realm={}", quote_value(&challenge.realm)),
        format!("nonce={}", quote_value(&challenge.nonce)),
        format!("uri={}", quote_value(input.uri)),
        format!("algorithm={}", challenge.algorithm.as_str()),
        format!("response={}", quote_value(&response)),
    ];
    if let Some(opaque) = &challenge.opaque {
        parts.push(format!("opaque={}", quote_value(opaque)));
    }
    if let Some(nc_hex) = nc_hex {
        parts.push("qop=auth".to_owned());
        parts.push(format!("nc={nc_hex}"));
        parts.push(format!("cnonce={}", quote_value(input.cnonce)));
    }

    Ok(format!("Digest {}", parts.join(", ")))
}

fn strip_digest_scheme(value: &str) -> Option<&str> {
    let trimmed = value.trim_start();
    let prefix = trimmed.get(..6)?;
    if prefix.eq_ignore_ascii_case("digest") {
        let rest = &trimmed[6..];
        if rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_whitespace()) {
            return Some(rest.trim_start());
        }
    }
    None
}

fn parse_params_to_challenge(input: &str) -> Result<Challenge> {
    let params = parse_params(input)?;
    let mut realm = None;
    let mut nonce = None;
    let mut opaque = None;
    let mut qop = Vec::new();
    let mut algorithm = Algorithm::Md5;
    let mut stale = false;

    for (name, value) in params {
        match name.to_ascii_lowercase().as_str() {
            "realm" => realm = Some(value),
            "nonce" => nonce = Some(value),
            "opaque" => opaque = Some(value),
            "qop" => {
                qop = value
                    .split(',')
                    .map(|item| item.trim().to_ascii_lowercase())
                    .filter(|item| !item.is_empty())
                    .collect();
            }
            "algorithm" => {
                algorithm = match value.to_ascii_uppercase().as_str() {
                    "MD5" => Algorithm::Md5,
                    "MD5-SESS" => Algorithm::Md5Sess,
                    "SHA-256" => Algorithm::Sha256,
                    "SHA-256-SESS" => Algorithm::Sha256Sess,
                    _ => {
                        return Err(Error::new(
                            ErrorKind::Protocol,
                            format!("Unsupported digest algorithm '{value}'."),
                        ));
                    }
                };
            }
            "stale" => stale = value.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }

    let realm =
        realm.ok_or_else(|| Error::new(ErrorKind::Protocol, "Digest challenge has no realm."))?;
    let nonce =
        nonce.ok_or_else(|| Error::new(ErrorKind::Protocol, "Digest challenge has no nonce."))?;

    Ok(Challenge {
        realm,
        nonce,
        opaque,
        qop,
        algorithm,
        stale,
    })
}

fn parse_params(input: &str) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut chars = input.chars().peekable();

    loop {
        while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            chars.next();
        }
        if chars.peek().is_none() {
            break;
        }

        let mut name = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' {
                break;
            }
            if c.is_ascii_whitespace() || c == ',' || c == '"' {
                return Err(Error::new(
                    ErrorKind::Protocol,
                    "Invalid parameter name in digest challenge.",
                ));
            }
            name.push(c);
            chars.next();
        }
        if name.is_empty() || chars.next() != Some('=') {
            return Err(Error::new(
                ErrorKind::Protocol,
                "Invalid parameter in digest challenge.",
            ));
        }

        while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            chars.next();
        }

        let value = if chars.peek() == Some(&'"') {
            chars.next();
            let mut val = String::new();
            let mut closed = false;
            while let Some(c) = chars.next() {
                if c == '\\' {
                    let escaped = chars.next().ok_or_else(|| {
                        Error::new(
                            ErrorKind::Protocol,
                            "Incomplete escape sequence in digest challenge.",
                        )
                    })?;
                    val.push(escaped);
                } else if c == '"' {
                    closed = true;
                    break;
                } else {
                    val.push(c);
                }
            }
            if !closed {
                return Err(Error::new(
                    ErrorKind::Protocol,
                    "Unclosed quoted value in digest challenge.",
                ));
            }
            val
        } else {
            let mut val = String::new();
            while let Some(&c) = chars.peek() {
                if c == ',' || c.is_ascii_whitespace() {
                    break;
                }
                if c == '"' {
                    return Err(Error::new(
                        ErrorKind::Protocol,
                        "Unexpected quote in digest challenge.",
                    ));
                }
                val.push(c);
                chars.next();
            }
            if val.is_empty() {
                return Err(Error::new(
                    ErrorKind::Protocol,
                    "Empty parameter value in digest challenge.",
                ));
            }
            val
        };

        out.push((name, value));

        while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            chars.next();
        }
        match chars.peek() {
            Some(&',') => {
                chars.next();
            }
            None => break,
            Some(_) => {
                return Err(Error::new(
                    ErrorKind::Protocol,
                    "Expected a comma between digest parameters.",
                ));
            }
        }
    }

    Ok(out)
}

fn hash_hex(algorithm: Algorithm, data: &str) -> String {
    match algorithm {
        Algorithm::Md5 | Algorithm::Md5Sess => hex_lower(&Md5::digest(data.as_bytes())),
        Algorithm::Sha256 | Algorithm::Sha256Sess => hex_lower(&Sha256::digest(data.as_bytes())),
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn quote_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        if c == '\\' || c == '"' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::{
        Algorithm, DigestInput, authorization, find_challenge, new_cnonce, parse_challenge,
    };
    use crate::ErrorKind;

    #[test]
    fn rfc_2617_section_3_5_vector() {
        let challenge = parse_challenge(
            r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#,
        )
        .unwrap();
        let header = authorization(
            &challenge,
            &DigestInput {
                username: "Mufasa",
                password: "Circle Of Life",
                method: "GET",
                uri: "/dir/index.html",
                nc: 1,
                cnonce: "0a4f113b",
            },
        )
        .unwrap();
        assert!(header.starts_with("Digest "));
        assert!(header.contains(r#"response="6629fae49393a05397450978507c4ef1""#));
        assert!(header.contains("algorithm=MD5"));
        assert!(header.contains("qop=auth"));
        assert!(header.contains("nc=00000001"));
        assert!(header.contains(r#"cnonce="0a4f113b""#));
        assert!(header.contains(r#"opaque="5ccc069c403ebaf9f0171e9517f40e41""#));
    }

    #[test]
    fn rfc_7616_section_3_9_1_md5_and_sha256_vectors() {
        let input = DigestInput {
            username: "Mufasa",
            password: "Circle of Life",
            method: "GET",
            uri: "/dir/index.html",
            nc: 1,
            cnonce: "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ",
        };

        let md5_challenge = parse_challenge(
            r#"realm="http-auth@example.org", qop="auth, auth-int", algorithm=MD5, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v""#,
        )
        .unwrap();
        let md5_header = authorization(&md5_challenge, &input).unwrap();
        assert!(md5_header.contains(r#"response="8ca523f5e9506fed4657c9700eebdbec""#));

        let sha_challenge = parse_challenge(
            r#"Digest realm="http-auth@example.org", qop="auth, auth-int", algorithm=SHA-256, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v""#,
        )
        .unwrap();
        assert_eq!(sha_challenge.algorithm, Algorithm::Sha256);
        let sha_header = authorization(&sha_challenge, &input).unwrap();
        assert!(sha_header.contains(
            r#"response="753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1""#
        ));
    }

    #[test]
    fn parse_and_find_challenges() {
        let with_comma =
            parse_challenge(r#"Digest qop="auth", realm="rokudev", nonce="abc,def", extra="ok""#)
                .unwrap();
        assert_eq!(with_comma.realm, "rokudev");
        assert_eq!(with_comma.nonce, "abc,def");
        assert_eq!(with_comma.qop, vec!["auth"]);
        assert_eq!(with_comma.algorithm, Algorithm::Md5);

        let escaped = parse_challenge(r#"digest realm="a\"b", nonce="n", stale=true"#).unwrap();
        assert_eq!(escaped.realm, r#"a"b"#);
        assert!(escaped.stale);

        let bad_alg =
            parse_challenge(r#"Digest realm="r", nonce="n", algorithm=SHA-512"#).unwrap_err();
        assert_eq!(bad_alg.kind(), ErrorKind::Protocol);

        let no_nonce = parse_challenge(r#"Digest realm="r""#).unwrap_err();
        assert_eq!(no_nonce.kind(), ErrorKind::Protocol);

        let found = find_challenge([r#"Basic realm="x""#, r#"Digest realm="r", nonce="n""#])
            .expect("found digest");
        assert_eq!(found.realm, "r");
        assert_eq!(found.nonce, "n");
    }

    #[test]
    fn no_qop_and_auth_int_only() {
        let challenge = parse_challenge(r#"Digest realm="rokudev", nonce="nonce1""#).unwrap();
        let header = authorization(
            &challenge,
            &DigestInput {
                username: "rokudev",
                password: "made-up-password",
                method: "POST",
                uri: "/sideload/plugin_install",
                nc: 1,
                cnonce: "unused",
            },
        )
        .unwrap();
        assert!(!header.contains("qop="));
        assert!(!header.contains("nc="));
        assert!(!header.contains("cnonce="));

        let auth_int = parse_challenge(r#"Digest realm="r", nonce="n", qop="auth-int""#).unwrap();
        let err = authorization(
            &auth_int,
            &DigestInput {
                username: "u",
                password: "p",
                method: "GET",
                uri: "/",
                nc: 1,
                cnonce: "c",
            },
        )
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Protocol);
    }

    #[test]
    fn cnonce_format_and_uniqueness() {
        let a = new_cnonce();
        let b = new_cnonce();
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(a, b);
    }
}
