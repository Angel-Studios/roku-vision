//! Media session input types and the TURN URL parser.

use std::fmt;
use std::net::Ipv6Addr;

use crate::error::{MediaError, MediaErrorKind, Stage};
use crate::secret::MediaSecret;

const DEFAULT_TURN_PORT: u16 = 3478;
const DEFAULT_TURNS_PORT: u16 = 5349;

struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MediaSecret(..)")
    }
}

/// The input parameters for one media session.
pub struct MediaParams {
    /// The Janus WebSocket URL (`ws://` or `wss://`).
    pub janus_url: String,
    /// The RCE bearer token for the gateway.
    pub bearer: MediaSecret,
    /// The Janus API secret from the run record.
    pub api_secret: MediaSecret,
    /// The Janus mountpoint identifier.
    pub mountpoint: u64,
    /// The optional mountpoint pin.
    pub pin: Option<MediaSecret>,
    /// The ICE server entries from the run record.
    pub ice_servers: Vec<IceServerConfig>,
}

impl fmt::Debug for MediaParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pin = self.pin.as_ref().map(|_| Redacted);
        f.debug_struct("MediaParams")
            .field("janus_url", &self.janus_url)
            .field("bearer", &Redacted)
            .field("api_secret", &Redacted)
            .field("mountpoint", &self.mountpoint)
            .field("pin", &pin)
            .field("ice_servers", &self.ice_servers)
            .finish()
    }
}

/// One ICE server entry with its URLs and optional credentials.
pub struct IceServerConfig {
    /// The server URLs in preference order.
    pub urls: Vec<String>,
    /// The optional TURN username.
    pub username: Option<MediaSecret>,
    /// The optional TURN credential.
    pub credential: Option<MediaSecret>,
}

impl fmt::Debug for IceServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let username = self.username.as_ref().map(|_| Redacted);
        let credential = self.credential.as_ref().map(|_| Redacted);
        f.debug_struct("IceServerConfig")
            .field("urls", &self.urls)
            .field("username", &username)
            .field("credential", &credential)
            .finish()
    }
}

/// The transport protocol for a TURN relay connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnTransport {
    /// TURN over UDP.
    Udp,
    /// TURN over TLS on TCP.
    Tls,
}

/// The transport selection rule for a media session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TurnPolicy {
    /// Try UDP first, and switch to TLS on fallback.
    #[default]
    Auto,
    /// Try UDP only.
    UdpOnly,
    /// Try TLS only.
    TlsOnly,
}

/// A parsed TURN server endpoint with its credentials.
pub struct TurnServer {
    /// The selected transport protocol.
    pub transport: TurnTransport,
    /// The host name or IP address, with no brackets around IPv6 literals.
    pub host: String,
    /// The server port.
    pub port: u16,
    /// The TURN username.
    pub username: MediaSecret,
    /// The TURN credential.
    pub credential: MediaSecret,
}

impl fmt::Debug for TurnServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnServer")
            .field("transport", &self.transport)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &Redacted)
            .field("credential", &Redacted)
            .finish()
    }
}

/// Parse usable TURN servers from the given ICE server entries.
///
/// This function skips an entry with no username or no credential. It skips
/// each URL that is not supported or not valid. The output keeps the order of
/// the input.
pub fn parse_turn_servers(servers: &[IceServerConfig]) -> Result<Vec<TurnServer>, MediaError> {
    let mut out = Vec::new();
    for server in servers {
        let (Some(username), Some(credential)) = (&server.username, &server.credential) else {
            continue;
        };
        for url in &server.urls {
            let Some((transport, host, port)) = parse_turn_url(url) else {
                continue;
            };
            out.push(TurnServer {
                transport,
                host: host.to_owned(),
                port,
                username: username.clone(),
                credential: credential.clone(),
            });
        }
    }

    if out.is_empty() {
        return Err(MediaError::new(
            MediaErrorKind::Config,
            Stage::Turn,
            "no usable TURN server",
        ));
    }

    Ok(out)
}

fn parse_turn_url(url: &str) -> Option<(TurnTransport, &str, u16)> {
    let (transport, default_port, rest) = if let Some(rest) = url.strip_prefix("turn:") {
        (TurnTransport::Udp, DEFAULT_TURN_PORT, rest)
    } else {
        let rest = url.strip_prefix("turns:")?;
        (TurnTransport::Tls, DEFAULT_TURNS_PORT, rest)
    };

    let (authority, query) = match rest.split_once('?') {
        Some((authority, query)) => (authority, Some(query)),
        None => (rest, None),
    };

    match (transport, query) {
        (TurnTransport::Udp, None | Some("transport=udp"))
        | (TurnTransport::Tls, None | Some("transport=tcp")) => {}
        _ => return None,
    }

    let (host, port) = parse_authority(authority, default_port)?;
    Some((transport, host, port))
}

fn parse_authority(authority: &str, default_port: u16) -> Option<(&str, u16)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        host.parse::<Ipv6Addr>().ok()?;
        let port = if after.is_empty() {
            default_port
        } else {
            parse_port(after.strip_prefix(':')?)?
        };
        return Some((host, port));
    }

    let (host, port) = match authority.split_once(':') {
        Some((host, port_text)) => (host, parse_port(port_text)?),
        None => (authority, default_port),
    };

    if host.is_empty()
        || host.bytes().any(|byte| {
            byte.is_ascii_whitespace()
                || byte.is_ascii_control()
                || matches!(byte, b'/' | b'\\' | b'@' | b'#' | b'[' | b']')
        })
    {
        return None;
    }

    Some((host, port))
}

fn parse_port(text: &str) -> Option<u16> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let port: u16 = text.parse().ok()?;
    (port != 0).then_some(port)
}

#[cfg(test)]
mod tests {
    use super::{IceServerConfig, MediaParams, TurnServer, TurnTransport, parse_turn_servers};
    use crate::error::{MediaErrorKind, Stage};
    use crate::secret::MediaSecret;

    fn entry(urls: &[&str], user: &str, pass: &str) -> IceServerConfig {
        IceServerConfig {
            urls: urls.iter().map(|url| (*url).to_owned()).collect(),
            username: Some(MediaSecret::new(user)),
            credential: Some(MediaSecret::new(pass)),
        }
    }

    #[test]
    fn parse_url_table_and_default_ports() {
        let servers = [entry(
            &[
                "turn:turn.example.com",
                "turn:turn.example.com:3479",
                "turn:turn.example.com?transport=udp",
                "turn:192.0.2.1:3480?transport=udp",
                "turns:turn.example.com",
                "turns:turn.example.com:5350",
                "turns:turn.example.com?transport=tcp",
                "turns:turn.example.com:443?transport=tcp",
                "turn:turn.example.com?transport=tcp",
                "turns:turn.example.com?transport=udp",
                "stun:stun.example.com:3478",
                "stuns:stun.example.com:5349",
                "turn:turn.example.com?other=1",
                "turn:turn.example.com?transport=udp&other=1",
                "turn:turn.example.com:0",
                "turn:turn.example.com:70000",
                "turn:turn.example.com:abc",
                "turn:turn.example.com:",
                "turn:turn.example.com:+443",
                "turn://turn.example.com:3478",
                "turn:turn.example.com/path",
                "turn::3478",
                "turn:",
                "http://turn.example.com",
                "not-a-url",
            ],
            "test-user",
            "test-pass",
        )];

        let parsed = parse_turn_servers(&servers).expect("usable TURN servers");
        let summary: Vec<(TurnTransport, &str, u16)> = parsed
            .iter()
            .map(|server| (server.transport, server.host.as_str(), server.port))
            .collect();

        assert_eq!(
            summary,
            vec![
                (TurnTransport::Udp, "turn.example.com", 3478),
                (TurnTransport::Udp, "turn.example.com", 3479),
                (TurnTransport::Udp, "turn.example.com", 3478),
                (TurnTransport::Udp, "192.0.2.1", 3480),
                (TurnTransport::Tls, "turn.example.com", 5349),
                (TurnTransport::Tls, "turn.example.com", 5350),
                (TurnTransport::Tls, "turn.example.com", 5349),
                (TurnTransport::Tls, "turn.example.com", 443),
            ]
        );
    }

    #[test]
    fn parse_ipv6_hosts_in_brackets() {
        let servers = [entry(
            &[
                "turn:[2001:db8::1]",
                "turn:[::1]:3479?transport=udp",
                "turns:[2001:db8::2]",
                "turns:[2001:db8::2]:443?transport=tcp",
                "turn:2001:db8::1",
                "turn:[not-ipv6]",
                "turn:[2001:db8::1",
                "turn:[2001:db8::1]extra",
                "turn:[2001:db8::1]:0",
            ],
            "test-user",
            "test-pass",
        )];

        let parsed = parse_turn_servers(&servers).expect("usable IPv6 servers");
        let summary: Vec<(TurnTransport, &str, u16)> = parsed
            .iter()
            .map(|server| (server.transport, server.host.as_str(), server.port))
            .collect();

        assert_eq!(
            summary,
            vec![
                (TurnTransport::Udp, "2001:db8::1", 3478),
                (TurnTransport::Udp, "::1", 3479),
                (TurnTransport::Tls, "2001:db8::2", 5349),
                (TurnTransport::Tls, "2001:db8::2", 443),
            ]
        );
    }

    #[test]
    fn parse_skips_entries_without_credentials_and_keeps_order() {
        let servers = [
            IceServerConfig {
                urls: vec!["turn:no-user.example.com".to_owned()],
                username: None,
                credential: Some(MediaSecret::new("pass")),
            },
            entry(
                &[
                    "turns:first.example.com:443?transport=tcp",
                    "turn:second.example.com",
                ],
                "user-1",
                "pass-1",
            ),
            IceServerConfig {
                urls: vec!["turn:no-pass.example.com".to_owned()],
                username: Some(MediaSecret::new("user")),
                credential: None,
            },
            entry(&["turn:third.example.com:3480"], "user-2", "pass-2"),
        ];

        let parsed = parse_turn_servers(&servers).expect("usable servers");
        let hosts: Vec<(&str, &str, &str)> = parsed
            .iter()
            .map(|server| {
                (
                    server.host.as_str(),
                    server.username.expose(),
                    server.credential.expose(),
                )
            })
            .collect();

        assert_eq!(
            hosts,
            vec![
                ("first.example.com", "user-1", "pass-1"),
                ("second.example.com", "user-1", "pass-1"),
                ("third.example.com", "user-2", "pass-2"),
            ]
        );
    }

    #[test]
    fn parse_errors_when_no_usable_server_exists() {
        let servers = [
            entry(
                &[
                    "stun:stun.example.com:3478",
                    "turn:a.example.com?transport=tcp",
                ],
                "u",
                "p",
            ),
            IceServerConfig {
                urls: vec!["turn:b.example.com".to_owned()],
                username: None,
                credential: None,
            },
        ];

        let err = parse_turn_servers(&servers).expect_err("no usable server");
        assert_eq!(err.kind(), MediaErrorKind::Config);
        assert_eq!(err.stage(), Stage::Turn);

        let empty_err = parse_turn_servers(&[]).expect_err("empty input");
        assert_eq!(empty_err.kind(), MediaErrorKind::Config);
        assert_eq!(empty_err.stage(), Stage::Turn);
    }

    #[test]
    fn debug_hides_secrets_in_params_and_turn_server() {
        let params = MediaParams {
            janus_url: "wss://device.example.com/janus".to_owned(),
            bearer: MediaSecret::new("secret-bearer"),
            api_secret: MediaSecret::new("secret-api"),
            mountpoint: 7,
            pin: Some(MediaSecret::new("secret-pin")),
            ice_servers: vec![entry(
                &["turn:turn.example.com"],
                "secret-turn-user",
                "secret-turn-pass",
            )],
        };

        let params_text = format!("{params:?}");
        for value in [
            "secret-bearer",
            "secret-api",
            "secret-pin",
            "secret-turn-user",
            "secret-turn-pass",
        ] {
            assert!(!params_text.contains(value), "leaked {value}");
        }
        assert!(params_text.contains("MediaSecret(..)"));

        let server = TurnServer {
            transport: TurnTransport::Tls,
            host: "turn.example.com".to_owned(),
            port: 443,
            username: MediaSecret::new("secret-turn-user"),
            credential: MediaSecret::new("secret-turn-pass"),
        };
        let server_text = format!("{server:?}");
        assert!(!server_text.contains("secret-turn-user"));
        assert!(!server_text.contains("secret-turn-pass"));
        assert!(server_text.contains("MediaSecret(..)"));
    }
}
