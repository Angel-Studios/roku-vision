//! The TCP listener with the loopback address check.

use std::net::SocketAddr;
use std::str::FromStr;

use rv_engine::{Error, ErrorKind, Result};
use tokio::net::TcpListener;

/// The default listen address of the local API server.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:0";

const LOOPBACK_MESSAGE: &str = "the API address must be a loopback address (127.0.0.1 or ::1)";

/// A bound TCP listener on a loopback address.
#[derive(Debug)]
pub struct ApiListener {
    listener: TcpListener,
    addr: SocketAddr,
}

impl ApiListener {
    /// Bind `addr` on a loopback interface.
    ///
    /// An address that is not loopback (`127.0.0.0/8` or `::1`) gives a `Usage` error.
    /// A bind failure gives a `Busy` error that names the address.
    pub async fn bind(addr: SocketAddr) -> Result<Self> {
        check_loopback(addr)?;
        let listener = TcpListener::bind(addr).await.map_err(|err| {
            Error::new(ErrorKind::Busy, format!("cannot listen on {addr}: {err}"))
        })?;
        let local = listener.local_addr().map_err(|err| {
            Error::new(ErrorKind::Busy, format!("cannot listen on {addr}: {err}"))
        })?;
        Ok(Self {
            listener,
            addr: local,
        })
    }

    /// Return the local socket address of this listener.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub(crate) fn into_listener(self) -> TcpListener {
        self.listener
    }
}

/// Parse the text of `--api-listen` in the form `<ip>:<port>`.
///
/// Only a numeric loopback IP address is valid. Each failure gives a `Usage` error.
pub fn parse_listen(text: &str) -> Result<SocketAddr> {
    let addr = SocketAddr::from_str(text).map_err(|err| {
        Error::new(
            ErrorKind::Usage,
            format!("invalid API address '{text}': {err}"),
        )
    })?;
    check_loopback(addr)?;
    Ok(addr)
}

fn check_loopback(addr: SocketAddr) -> Result<()> {
    if !addr.ip().is_loopback() {
        return Err(Error::new(ErrorKind::Usage, LOOPBACK_MESSAGE));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    use rv_engine::ErrorKind;

    use super::{ApiListener, DEFAULT_LISTEN, LOOPBACK_MESSAGE, parse_listen};

    #[test]
    fn parse_listen_accepts_loopback_addresses() {
        assert_eq!(
            parse_listen("127.0.0.1:7101").expect("ipv4 loopback"),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 7101)
        );
        assert_eq!(
            parse_listen("[::1]:0").expect("ipv6 loopback"),
            "[::1]:0".parse().expect("socket addr")
        );
        assert_eq!(
            parse_listen(DEFAULT_LISTEN).expect("default listen"),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
        );
    }

    #[test]
    fn parse_listen_refuses_non_loopback_and_bad_text() {
        for text in ["0.0.0.0:1", "192.0.2.1:1"] {
            let err = parse_listen(text).expect_err("non-loopback refused");
            assert_eq!(err.kind(), ErrorKind::Usage, "input: {text}");
            assert_eq!(err.message(), LOOPBACK_MESSAGE, "input: {text}");
        }
        for text in ["localhost:1", "7101"] {
            let err = parse_listen(text).expect_err("invalid address refused");
            assert_eq!(err.kind(), ErrorKind::Usage, "input: {text}");
        }
    }

    #[tokio::test]
    async fn bind_refuses_non_loopback_and_busy_port() {
        let non_loopback: SocketAddr = "0.0.0.0:0".parse().expect("addr");
        let err = ApiListener::bind(non_loopback)
            .await
            .expect_err("non-loopback bind");
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert_eq!(err.message(), LOOPBACK_MESSAGE);

        let first = ApiListener::bind(parse_listen(DEFAULT_LISTEN).expect("default"))
            .await
            .expect("first bind");
        let addr = first.local_addr();
        assert_ne!(addr.port(), 0);

        let busy = ApiListener::bind(addr).await.expect_err("second bind");
        assert_eq!(busy.kind(), ErrorKind::Busy);
        assert!(
            busy.message()
                .starts_with(&format!("cannot listen on {addr}:")),
            "unexpected message: {}",
            busy.message()
        );
    }
}
