//! Allowed API origins and instance base URL construction.

use url::Url;

use crate::{Error, ErrorKind, Result};

const PRODUCTION_CORE: &str = "https://api.rce.roku.com";
const PRODUCTION_INSTANCE: &str = "https://device.rce.roku.com";

/// The base origins for the RCE Core API and the RCE Instance API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    core: Url,
    instance_origin: Url,
}

impl Endpoints {
    /// Return the production RCE endpoints.
    pub fn production() -> Self {
        Self {
            core: Url::parse(PRODUCTION_CORE).expect("production Core API URL is valid"),
            instance_origin: Url::parse(PRODUCTION_INSTANCE)
                .expect("production Instance API URL is valid"),
        }
    }

    /// Use one base origin for the Core API and the Instance API.
    ///
    /// Use this method for a test server or a developer option only.
    pub fn test_server(base: Url) -> Self {
        Self {
            core: base.clone(),
            instance_origin: base,
        }
    }

    /// Return the Core API base URL.
    pub fn core(&self) -> &Url {
        &self.core
    }

    /// Return the Instance API origin URL.
    pub fn instance_origin(&self) -> &Url {
        &self.instance_origin
    }

    /// Return `true` when `url` has the same origin as `core` or `instance_origin`.
    pub(crate) fn is_permitted(&self, url: &Url) -> bool {
        same_origin(url, &self.core) || same_origin(url, &self.instance_origin)
    }

    /// Build and verify the base URL for an instance.
    ///
    /// When `instance_api_url` is `Some`, this method trims spaces and final `/` characters.
    /// It adds the scheme of `instance_origin` when the URL has no scheme.
    /// It returns [`ErrorKind::UntrustedHost`] when the origin does not match `instance_origin`.
    /// When `instance_api_url` is `None`, it builds `<instance_origin>/instance/<instance_uuid>`.
    pub fn instance_base(
        &self,
        instance_api_url: Option<&str>,
        instance_uuid: &str,
    ) -> Result<Url> {
        if let Some(text) = instance_api_url {
            let trimmed = text.trim().trim_end_matches('/');
            let candidate = if trimmed.contains("://") {
                trimmed.to_owned()
            } else {
                format!("{}://{trimmed}", self.instance_origin.scheme())
            };
            let parsed = Url::parse(&candidate).map_err(|err| {
                Error::new(
                    ErrorKind::Protocol,
                    format!("The instance API URL is not valid: {err}"),
                )
            })?;
            if !same_origin(&parsed, &self.instance_origin) {
                return Err(Error::new(
                    ErrorKind::UntrustedHost,
                    "The instance API URL does not match the instance origin.",
                ));
            }
            return Ok(parsed);
        }

        if instance_uuid.is_empty()
            || !instance_uuid
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(Error::new(
                ErrorKind::Protocol,
                "The instance UUID is not valid.",
            ));
        }

        let origin = self.instance_origin.as_str().trim_end_matches('/');
        Url::parse(&format!("{origin}/instance/{instance_uuid}")).map_err(|err| {
            Error::new(
                ErrorKind::Protocol,
                format!("The instance API URL is not valid: {err}"),
            )
        })
    }
}

impl Default for Endpoints {
    fn default() -> Self {
        Self::production()
    }
}

fn same_origin(left: &Url, right: &Url) -> bool {
    left.origin().is_tuple() && left.origin() == right.origin()
}

#[cfg(test)]
mod tests {
    use url::Url;

    use super::Endpoints;
    use crate::ErrorKind;

    const UUID: &str = "00000000-0000-4000-8000-000000000001";

    #[test]
    fn production_instance_base_variants() {
        let ep = Endpoints::default();
        let expected = format!("https://device.rce.roku.com/instance/{UUID}");

        let no_scheme = ep
            .instance_base(Some(&format!("device.rce.roku.com/instance/{UUID}")), UUID)
            .expect("accepted");
        assert_eq!(no_scheme.as_str(), expected);

        let with_scheme = ep
            .instance_base(
                Some(&format!("https://device.rce.roku.com/instance/{UUID}/")),
                UUID,
            )
            .expect("accepted");
        assert_eq!(with_scheme.as_str(), expected);

        let from_uuid = ep.instance_base(None, UUID).expect("accepted");
        assert_eq!(from_uuid.as_str(), expected);
    }

    #[test]
    fn refuses_untrusted_instance_urls() {
        let ep = Endpoints::production();
        let cases = [
            "https://evil.example.com/instance/abc",
            "evil.example.com/instance/abc",
            "http://device.rce.roku.com/instance/abc",
            "https://device.rce.roku.com:8443/instance/abc",
            "device.rce.roku.com:8443/instance/abc",
        ];
        for raw in cases {
            let err = ep.instance_base(Some(raw), UUID).expect_err("refused");
            assert_eq!(err.kind(), ErrorKind::UntrustedHost, "raw: {raw}");
        }
    }

    #[test]
    fn rejects_invalid_url_or_uuid() {
        let ep = Endpoints::production();
        let bad_url = ep.instance_base(Some(""), UUID).expect_err("invalid");
        assert_eq!(bad_url.kind(), ErrorKind::Protocol);

        for bad_uuid in ["", "../escape", "abc/def", "abc def", "abc_def"] {
            let err = ep.instance_base(None, bad_uuid).expect_err("invalid");
            assert_eq!(err.kind(), ErrorKind::Protocol, "uuid: {bad_uuid}");
        }
    }

    #[test]
    fn test_server_instance_base_uses_http() {
        let base = Url::parse("http://127.0.0.1:4567").expect("valid");
        let ep = Endpoints::test_server(base);
        let url = ep
            .instance_base(Some(&format!("127.0.0.1:4567/instance/{UUID}")), UUID)
            .expect("accepted");
        assert_eq!(
            url.as_str(),
            format!("http://127.0.0.1:4567/instance/{UUID}")
        );
    }

    #[test]
    fn is_permitted_checks_origin() {
        let ep = Endpoints::production();
        assert!(ep.is_permitted(&Url::parse("https://api.rce.roku.com/api/v1/user/me").unwrap()));
        assert!(ep.is_permitted(&Url::parse("https://api.rce.roku.com:443/x").unwrap()));
        assert!(ep.is_permitted(&Url::parse("https://device.rce.roku.com/instance/a").unwrap()));
        assert!(!ep.is_permitted(&Url::parse("http://api.rce.roku.com/x").unwrap()));
        assert!(!ep.is_permitted(&Url::parse("https://api.rce.roku.com:8443/x").unwrap()));
        assert!(!ep.is_permitted(&Url::parse("https://evil.example.com/x").unwrap()));
    }
}
