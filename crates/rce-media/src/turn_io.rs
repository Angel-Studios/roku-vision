//! UDP and TLS socket transport for a TURN server.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, ReadHalf, WriteHalf};
use tokio::net::{TcpStream, UdpSocket, lookup_host};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::error::{MediaError, MediaErrorKind, Stage};
use crate::params::{TurnServer, TurnTransport};
use crate::stun::StreamFramer;

const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const READ_BUF_LEN: usize = 65_536;

pub(crate) struct TlsLink {
    reader: ReadHalf<TlsStream<TcpStream>>,
    writer: WriteHalf<TlsStream<TcpStream>>,
    local: SocketAddr,
    framer: StreamFramer,
    scratch: Vec<u8>,
}

/// A connected TURN transport socket over UDP or framed TLS.
pub(crate) enum TurnSocket {
    Udp(UdpSocket),
    Tls(TlsLink),
}

impl TurnSocket {
    /// Resolve `server.host` to its first IPv4 address and connect.
    pub(crate) async fn connect(
        server: &TurnServer,
        tls: &Arc<ClientConfig>,
    ) -> Result<Self, MediaError> {
        let mut addrs = lookup_host((server.host.as_str(), server.port))
            .await
            .map_err(|err| turn_unavailable("TURN DNS lookup failed", err))?;
        let Some(addr) = addrs.find(SocketAddr::is_ipv4) else {
            return Err(MediaError::new(
                MediaErrorKind::Unavailable,
                Stage::Turn,
                "TURN host has no IPv4 address",
            ));
        };

        match server.transport {
            TurnTransport::Udp => {
                let socket = UdpSocket::bind("0.0.0.0:0")
                    .await
                    .map_err(|err| turn_unavailable("TURN UDP bind failed", err))?;
                socket
                    .connect(addr)
                    .await
                    .map_err(|err| turn_unavailable("TURN UDP connect failed", err))?;
                Ok(Self::Udp(socket))
            }
            TurnTransport::Tls => {
                let tcp = match tokio::time::timeout(TCP_CONNECT_TIMEOUT, TcpStream::connect(addr))
                    .await
                {
                    Ok(Ok(stream)) => stream,
                    Ok(Err(err)) => return Err(turn_unavailable("TURN TCP connect failed", err)),
                    Err(_) => {
                        return Err(MediaError::new(
                            MediaErrorKind::Timeout,
                            Stage::Turn,
                            "TURN TCP connect reached its time limit",
                        ));
                    }
                };
                tcp.set_nodelay(true)
                    .map_err(|err| turn_unavailable("TURN TCP nodelay setup failed", err))?;
                let local = tcp
                    .local_addr()
                    .map_err(|err| turn_unavailable("TURN local address read failed", err))?;
                let server_name = ServerName::try_from(server.host.clone())
                    .map_err(|err| turn_unavailable("TURN TLS server name is not valid", err))?;
                let connector = TlsConnector::from(Arc::clone(tls));
                let stream = connector
                    .connect(server_name, tcp)
                    .await
                    .map_err(|err| turn_unavailable("TURN TLS handshake failed", err))?;
                let (reader, writer) = tokio::io::split(stream);
                Ok(Self::Tls(TlsLink {
                    reader,
                    writer,
                    local,
                    framer: StreamFramer::new(),
                    scratch: vec![0u8; READ_BUF_LEN],
                }))
            }
        }
    }

    /// Return the bound local socket address.
    pub(crate) fn local_addr(&self) -> SocketAddr {
        match self {
            Self::Udp(socket) => socket
                .local_addr()
                .expect("bound UDP socket has a local address"),
            Self::Tls(link) => link.local,
        }
    }

    /// Transmit one STUN message or `ChannelData` frame.
    pub(crate) async fn send(&mut self, bytes: &[u8]) -> Result<(), MediaError> {
        match self {
            Self::Udp(socket) => {
                socket
                    .send(bytes)
                    .await
                    .map_err(|err| turn_unavailable("TURN UDP send failed", err))?;
                Ok(())
            }
            Self::Tls(link) => {
                link.writer
                    .write_all(bytes)
                    .await
                    .map_err(|err| turn_unavailable("TURN TLS write failed", err))?;
                link.writer
                    .flush()
                    .await
                    .map_err(|err| turn_unavailable("TURN TLS flush failed", err))?;
                Ok(())
            }
        }
    }

    /// Receive one UDP datagram or one framed TLS message.
    pub(crate) async fn recv(&mut self) -> Result<Vec<u8>, MediaError> {
        match self {
            Self::Udp(socket) => {
                let mut buf = vec![0u8; READ_BUF_LEN];
                let n = socket
                    .recv(&mut buf)
                    .await
                    .map_err(|err| turn_unavailable("TURN UDP receive failed", err))?;
                buf.truncate(n);
                Ok(buf)
            }
            Self::Tls(link) => loop {
                if let Some(frame) = link
                    .framer
                    .next_frame()
                    .map_err(|err| turn_unavailable("TURN TLS frame is not valid", err))?
                {
                    return Ok(frame);
                }
                let n = link
                    .reader
                    .read(&mut link.scratch)
                    .await
                    .map_err(|err| turn_unavailable("TURN TLS read failed", err))?;
                if n == 0 {
                    return Err(MediaError::new(
                        MediaErrorKind::Unavailable,
                        Stage::Turn,
                        "TURN TLS stream closed",
                    ));
                }
                link.framer.push(&link.scratch[..n]);
            },
        }
    }
}

fn turn_unavailable(
    message: &str,
    err: impl std::error::Error + Send + Sync + 'static,
) -> MediaError {
    MediaError::new(MediaErrorKind::Unavailable, Stage::Turn, message).with_source(err)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use rustls::pki_types::CertificateDer;
    use rv_testkit::media::{TurnStandIn, TurnStandInConfig};

    use super::TurnSocket;
    use crate::params::{IceServerConfig, parse_turn_servers};
    use crate::secret::MediaSecret;
    use crate::tls::{TlsRoots, client_config};
    use crate::turn::{TurnClient, TurnConfig, TurnEvent, TurnState};

    async fn allocate_over(
        url: String,
        username: &str,
        password: &str,
        roots: &TlsRoots,
    ) -> TurnClient {
        let servers = parse_turn_servers(&[IceServerConfig {
            urls: vec![url],
            username: Some(MediaSecret::new(username)),
            credential: Some(MediaSecret::new(password)),
        }])
        .expect("parse stand-in TURN URL");
        let server = &servers[0];

        let tls = client_config(roots).expect("TLS config");
        let mut socket = TurnSocket::connect(server, &tls)
            .await
            .expect("connect TURN socket");
        let _ = socket.local_addr();

        let mut client = TurnClient::new(
            TurnConfig {
                transport: server.transport,
                username: username.to_owned(),
                password: MediaSecret::new(password),
                software: "roku-vision",
                request_timeout: Duration::from_secs(5),
            },
            Instant::now(),
        );

        loop {
            while let Some(packet) = client.poll_transmit() {
                socket.send(&packet).await.expect("send TURN packet");
            }
            if matches!(client.state(), TurnState::Allocated { .. }) {
                return client;
            }
            let raw = socket.recv().await.expect("receive TURN packet");
            let events = client
                .handle_input(&raw, Instant::now())
                .expect("handle TURN input");
            if events
                .iter()
                .any(|event| matches!(event, TurnEvent::Allocated { .. }))
            {
                return client;
            }
        }
    }

    #[tokio::test]
    async fn turn_socket_allocates_over_udp_and_tls() {
        tokio::time::timeout(Duration::from_secs(20), async {
            let stand_in = TurnStandIn::start(TurnStandInConfig::default()).await;
            let roots = TlsRoots::Custom(vec![CertificateDer::from(stand_in.certificate_der())]);

            let udp_client = allocate_over(
                stand_in.udp_url(),
                stand_in.username(),
                stand_in.password(),
                &roots,
            )
            .await;
            assert!(udp_client.relay_addr().is_some());

            let tls_client = allocate_over(
                stand_in.tls_url(),
                stand_in.username(),
                stand_in.password(),
                &roots,
            )
            .await;
            assert!(tls_client.relay_addr().is_some());
        })
        .await
        .expect("TURN socket test timed out");
    }
}
