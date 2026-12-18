//! TLS client configuration for WSS and TURN over TLS.

use std::sync::Arc;

use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, RootCertStore};
use rustls_platform_verifier::BuilderVerifierExt as _;

use crate::error::{MediaError, MediaErrorKind, Stage};

/// The root certificate store used for TLS connections.
#[derive(Debug, Clone, Default)]
pub enum TlsRoots {
    /// Use the operating system trust store.
    #[default]
    Platform,
    /// Trust only the given DER-encoded certificates (for tests).
    Custom(Vec<CertificateDer<'static>>),
}

/// Build a `rustls` client configuration with the `ring` crypto provider.
pub(crate) fn client_config(roots: &TlsRoots) -> Result<Arc<ClientConfig>, MediaError> {
    #[allow(deprecated)] // The design selects `ring` for rustls, as in `rce-client`.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| {
            MediaError::new(
                MediaErrorKind::Config,
                Stage::Signaling,
                "TLS protocol setup failed",
            )
            .with_source(err)
        })?;

    let config = match roots {
        TlsRoots::Platform => builder
            .with_platform_verifier()
            .map_err(|err| {
                MediaError::new(
                    MediaErrorKind::Config,
                    Stage::Signaling,
                    "TLS verifier setup failed",
                )
                .with_source(err)
            })?
            .with_no_client_auth(),
        TlsRoots::Custom(certs) => {
            let mut store = RootCertStore::empty();
            for cert in certs {
                store.add(cert.clone()).map_err(|err| {
                    MediaError::new(
                        MediaErrorKind::Config,
                        Stage::Signaling,
                        "custom TLS certificate is not valid",
                    )
                    .with_source(err)
                })?;
            }
            if store.is_empty() {
                return Err(MediaError::new(
                    MediaErrorKind::Config,
                    Stage::Signaling,
                    "custom TLS trust store is empty",
                ));
            }
            builder.with_root_certificates(store).with_no_client_auth()
        }
    };

    Ok(Arc::new(config))
}
