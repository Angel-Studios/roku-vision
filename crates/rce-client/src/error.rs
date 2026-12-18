//! Error types and the map from HTTP status codes to [`Error`].

use std::fmt;

use serde_json::Value;

const MAX_BODY_CHARS: usize = 300;

/// The result type of `rce-client`.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The category of an [`Error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Authentication failed or the token is not valid.
    Auth,
    /// The target resource or match does not exist.
    NotFound,
    /// A selection name matches two or more items.
    Ambiguous,
    /// The target resource is busy or in conflict.
    Busy,
    /// An account limit or quota stopped the request.
    AccountLimit,
    /// A wait reached its time limit.
    TimeLimit,
    /// The service or instance is not available.
    Unavailable,
    /// The device refused the request or the developer password.
    DeviceRefused,
    /// The request input or parameters are not valid.
    Invalid,
    /// A URL or redirect points to a host that is not permitted.
    UntrustedHost,
    /// The client cannot parse or validate the server reply.
    Protocol,
    /// An installer step or another status failed.
    Failed,
}

impl ErrorKind {
    /// Return the process exit code for this error kind.
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Auth => 3,
            Self::NotFound => 4,
            Self::Ambiguous => 2,
            Self::Busy => 5,
            Self::AccountLimit => 6,
            Self::TimeLimit => 7,
            Self::Unavailable => 8,
            Self::DeviceRefused => 9,
            Self::Invalid | Self::UntrustedHost | Self::Protocol | Self::Failed => 1,
        }
    }
}

/// An error returned by an `rce-client` operation.
///
/// The message never contains a secret.
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    message: String,
    status: Option<u16>,
    api_code: Option<String>,
    timeout: bool,
    source: Option<Box<dyn std::error::Error + Send + Sync + 'static>>,
}

impl Error {
    /// Create a new error with the given kind and message.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            status: None,
            api_code: None,
            timeout: false,
            source: None,
        }
    }

    /// Return the error kind.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Return the human-readable message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Return the HTTP status code, when present.
    pub fn status(&self) -> Option<u16> {
        self.status
    }

    /// Return the API error code, when present.
    pub fn api_code(&self) -> Option<&str> {
        self.api_code.as_deref()
    }

    /// Return `true` when the error came from a timeout.
    pub fn is_timeout(&self) -> bool {
        self.timeout
    }

    /// Attach an HTTP status code to this error.
    pub(crate) fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    /// Attach an API error code to this error.
    pub(crate) fn with_api_code(mut self, code: impl Into<String>) -> Self {
        self.api_code = Some(code.into());
        self
    }

    /// Mark this error as a timeout.
    pub(crate) fn with_timeout(mut self) -> Self {
        self.timeout = true;
        self
    }

    /// Attach an inner error source to this error.
    pub(crate) fn with_source(
        mut self,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        self.source = Some(Box::new(source));
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)?;
        if let Some(status) = self.status {
            write!(f, " (HTTP {status})")?;
        }
        if let Some(code) = &self.api_code {
            write!(f, " [{code}]")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|err| err as &(dyn std::error::Error + 'static))
    }
}

/// Which RCE API returned an HTTP answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Api {
    /// The Core API.
    Core,
    /// The Instance API.
    Instance,
}

impl Api {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Instance => "instance",
        }
    }
}

/// Convert an HTTP status code and response body into an [`Error`].
///
/// Set `gateway_404` to `true` when an Instance API `404` has no
/// `x-envoy-upstream-service-time` header.
pub(crate) fn error_from_status(api: Api, status: u16, gateway_404: bool, body: &[u8]) -> Error {
    let (api_code, parsed_message) = parse_error_body(body);
    let message = parsed_message.unwrap_or_else(|| format!("HTTP status {status}"));

    let kind = match status {
        401 => ErrorKind::Auth,
        403 => match api {
            Api::Core => ErrorKind::Auth,
            Api::Instance => ErrorKind::DeviceRefused,
        },
        404 => match api {
            Api::Core => ErrorKind::NotFound,
            Api::Instance if gateway_404 => ErrorKind::Unavailable,
            Api::Instance => ErrorKind::NotFound,
        },
        409 => ErrorKind::Busy,
        402 | 429 => ErrorKind::AccountLimit,
        400 if api_code.as_deref() == Some("trial_max_runtime_exceeded") => ErrorKind::AccountLimit,
        400 | 422 => ErrorKind::Invalid,
        500..=599 => ErrorKind::Unavailable,
        _ => ErrorKind::Failed,
    };

    let mut err = Error::new(kind, message).with_status(status);
    if let Some(code) = api_code {
        err = err.with_api_code(code);
    }
    err
}

fn parse_error_body(body: &[u8]) -> (Option<String>, Option<String>) {
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (None, None);
    }

    if let Ok(Value::Object(root)) = serde_json::from_slice::<Value>(body)
        && let Some(detail) = root.get("detail")
    {
        match detail {
            Value::String(msg) => {
                let message = (!msg.trim().is_empty()).then(|| msg.clone());
                return (None, message);
            }
            Value::Object(obj) => {
                let code = obj.get("code").and_then(Value::as_str).map(str::to_owned);
                let message = obj
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| Some(detail.to_string()));
                return (code, message);
            }
            Value::Array(items) => {
                let parts: Vec<&str> = items
                    .iter()
                    .filter_map(|item| item.get("msg").and_then(Value::as_str))
                    .collect();
                let message = if parts.is_empty() {
                    Some(detail.to_string())
                } else {
                    Some(parts.join("; "))
                };
                return (None, message);
            }
            _ => {}
        }
    }

    let cut = truncate_chars(trimmed, MAX_BODY_CHARS);
    (None, Some(cut.to_owned()))
}

fn truncate_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => &text[..idx],
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;
    use std::io;

    use super::{Api, Error, ErrorKind, error_from_status};

    #[test]
    fn exit_codes_match_design() {
        let cases = [
            (ErrorKind::Auth, 3),
            (ErrorKind::NotFound, 4),
            (ErrorKind::Ambiguous, 2),
            (ErrorKind::Busy, 5),
            (ErrorKind::AccountLimit, 6),
            (ErrorKind::TimeLimit, 7),
            (ErrorKind::Unavailable, 8),
            (ErrorKind::DeviceRefused, 9),
            (ErrorKind::Invalid, 1),
            (ErrorKind::UntrustedHost, 1),
            (ErrorKind::Protocol, 1),
            (ErrorKind::Failed, 1),
        ];
        for (kind, expected) in cases {
            assert_eq!(kind.exit_code(), expected, "kind: {kind:?}");
        }
    }

    #[test]
    fn display_and_builders() {
        let inner = io::Error::other("inner");
        let err = Error::new(ErrorKind::Busy, "device busy")
            .with_status(409)
            .with_api_code("already_active")
            .with_timeout()
            .with_source(inner);
        assert_eq!(err.kind(), ErrorKind::Busy);
        assert_eq!(err.message(), "device busy");
        assert_eq!(err.status(), Some(409));
        assert_eq!(err.api_code(), Some("already_active"));
        assert!(err.is_timeout());
        assert!(err.source().is_some());
        assert_eq!(err.to_string(), "device busy (HTTP 409) [already_active]");

        let plain = Error::new(ErrorKind::Failed, "boom");
        assert_eq!(plain.to_string(), "boom");
        assert!(!plain.is_timeout());
        assert!(plain.source().is_none());
    }

    #[test]
    fn status_map_rows() {
        let trial_body = br#"{"detail":{"code":"trial_max_runtime_exceeded","message":"limit"}}"#;
        let cases: &[(Api, u16, bool, &[u8], ErrorKind)] = &[
            (Api::Core, 401, false, b"", ErrorKind::Auth),
            (Api::Instance, 401, false, b"", ErrorKind::Auth),
            (Api::Core, 403, false, b"", ErrorKind::Auth),
            (Api::Instance, 403, false, b"", ErrorKind::DeviceRefused),
            (Api::Core, 404, false, b"", ErrorKind::NotFound),
            (Api::Core, 404, true, b"", ErrorKind::NotFound),
            (Api::Instance, 404, false, b"", ErrorKind::NotFound),
            (Api::Instance, 404, true, b"", ErrorKind::Unavailable),
            (Api::Core, 409, false, b"", ErrorKind::Busy),
            (Api::Core, 402, false, b"", ErrorKind::AccountLimit),
            (Api::Core, 429, false, b"", ErrorKind::AccountLimit),
            (Api::Core, 400, false, trial_body, ErrorKind::AccountLimit),
            (Api::Core, 400, false, b"", ErrorKind::Invalid),
            (Api::Core, 422, false, b"", ErrorKind::Invalid),
            (Api::Core, 500, false, b"", ErrorKind::Unavailable),
            (Api::Instance, 503, false, b"", ErrorKind::Unavailable),
            (Api::Core, 599, false, b"", ErrorKind::Unavailable),
            (Api::Core, 418, false, b"", ErrorKind::Failed),
            (Api::Core, 600, false, b"", ErrorKind::Failed),
        ];
        for &(api, status, gateway_404, body, expected) in cases {
            let err = error_from_status(api, status, gateway_404, body);
            assert_eq!(err.kind(), expected, "{api:?} {status} gw={gateway_404}");
            assert_eq!(err.status(), Some(status));
        }
    }

    #[test]
    fn body_forms() {
        let str_err = error_from_status(Api::Core, 400, false, br#"{"detail":"bad name"}"#);
        assert_eq!(str_err.message(), "bad name");
        assert_eq!(str_err.api_code(), None);

        let obj_err = error_from_status(
            Api::Core,
            402,
            false,
            br#"{"detail":{"code":"trial_exhausted","message":"no quota left"}}"#,
        );
        assert_eq!(obj_err.message(), "no quota left");
        assert_eq!(obj_err.api_code(), Some("trial_exhausted"));

        let any_obj = error_from_status(Api::Core, 400, false, br#"{"detail":{"reason":"other"}}"#);
        assert_eq!(any_obj.message(), r#"{"reason":"other"}"#);
        assert_eq!(any_obj.api_code(), None);

        let validation = error_from_status(
            Api::Core,
            422,
            false,
            br#"{"detail":[{"loc":["body","name"],"msg":"field required","type":"missing"},{"loc":["body","id"],"msg":"must be positive","type":"value"}]}"#,
        );
        assert_eq!(validation.message(), "field required; must be positive");
        assert_eq!(validation.api_code(), None);
    }

    #[test]
    fn long_non_json_and_empty_body() {
        let long_body = "é".repeat(350);
        let err = error_from_status(Api::Core, 502, false, long_body.as_bytes());
        assert_eq!(err.message().chars().count(), 300);

        let empty = error_from_status(Api::Core, 500, false, b"   ");
        assert_eq!(empty.message(), "HTTP status 500");
    }
}
