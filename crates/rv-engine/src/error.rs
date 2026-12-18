//! Error types, exit codes, and the map from `rce_client::Error`.

use std::fmt;

/// The result type of `rv-engine`.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The category of an [`Error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// No token exists, or the token is refused or expired.
    Auth,
    /// No such device, snapshot, or firmware exists.
    NotFound,
    /// Two or more items have the same name.
    Ambiguous,
    /// A `409` status, a device that runs, or a different run ID.
    Busy,
    /// A `402` or `429` status, or a `max_runtime` above the account limit.
    AccountLimit,
    /// A wait reached its time limit.
    TimeLimit,
    /// RCE or the network is not available.
    Unavailable,
    /// The Instance API returned `403`.
    DeviceRefused,
    /// An input value is not valid, for example a profile name or a time.
    Usage,
    /// A rule refused the operation.
    Refused,
    /// RCE returned `400` or `422`.
    Invalid,
    /// A config file is not valid.
    Config,
    /// The key store or a file of the program failed.
    Store,
    /// Each other failure.
    Failed,
}

impl ErrorKind {
    /// Return the process exit code for this error kind.
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Auth => 3,
            Self::NotFound => 4,
            Self::Ambiguous | Self::Usage | Self::Refused => 2,
            Self::Busy => 5,
            Self::AccountLimit => 6,
            Self::TimeLimit => 7,
            Self::Unavailable => 8,
            Self::DeviceRefused => 9,
            Self::Invalid | Self::Config | Self::Store | Self::Failed => 1,
        }
    }

    /// Return the snake_case name of this error kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::NotFound => "not_found",
            Self::Ambiguous => "ambiguous",
            Self::Busy => "busy",
            Self::AccountLimit => "account_limit",
            Self::TimeLimit => "time_limit",
            Self::Unavailable => "unavailable",
            Self::DeviceRefused => "device_refused",
            Self::Usage => "usage",
            Self::Refused => "refused",
            Self::Invalid => "invalid",
            Self::Config => "config",
            Self::Store => "store",
            Self::Failed => "failed",
        }
    }

    /// Return the [`ErrorKind`] for a snake_case name, or `None` when `text` is unknown.
    pub fn from_name(text: &str) -> Option<Self> {
        match text {
            "auth" => Some(Self::Auth),
            "not_found" => Some(Self::NotFound),
            "ambiguous" => Some(Self::Ambiguous),
            "busy" => Some(Self::Busy),
            "account_limit" => Some(Self::AccountLimit),
            "time_limit" => Some(Self::TimeLimit),
            "unavailable" => Some(Self::Unavailable),
            "device_refused" => Some(Self::DeviceRefused),
            "usage" => Some(Self::Usage),
            "refused" => Some(Self::Refused),
            "invalid" => Some(Self::Invalid),
            "config" => Some(Self::Config),
            "store" => Some(Self::Store),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// An error from an `rv-engine` operation.
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    message: String,
    api_code: Option<String>,
    source: Option<Box<dyn std::error::Error + Send + Sync + 'static>>,
}

impl Error {
    /// Create a new error with a kind and a message.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            api_code: None,
            source: None,
        }
    }

    /// Return the error kind.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Return the error message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Return the API error code, if present.
    pub fn api_code(&self) -> Option<&str> {
        self.api_code.as_deref()
    }

    /// Attach a source error to this error.
    pub(crate) fn with_source(
        mut self,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        self.source = Some(Box::new(source));
        self
    }

    /// Attach an API error code to this error.
    pub fn with_api_code(mut self, code: impl Into<String>) -> Self {
        self.api_code = Some(code.into());
        self
    }

    /// Put a prefix before the error message and keep the kind, API code, and source.
    pub(crate) fn with_prefix(mut self, prefix: &str) -> Self {
        self.message.insert_str(0, prefix);
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|err| err as &(dyn std::error::Error + 'static))
    }
}

impl From<rce_client::Error> for Error {
    fn from(err: rce_client::Error) -> Self {
        let kind = match err.kind() {
            rce_client::ErrorKind::Auth => ErrorKind::Auth,
            rce_client::ErrorKind::NotFound => ErrorKind::NotFound,
            rce_client::ErrorKind::Ambiguous => ErrorKind::Ambiguous,
            rce_client::ErrorKind::Busy => ErrorKind::Busy,
            rce_client::ErrorKind::AccountLimit => ErrorKind::AccountLimit,
            rce_client::ErrorKind::TimeLimit => ErrorKind::TimeLimit,
            rce_client::ErrorKind::Unavailable => ErrorKind::Unavailable,
            rce_client::ErrorKind::DeviceRefused => ErrorKind::DeviceRefused,
            rce_client::ErrorKind::Invalid => ErrorKind::Invalid,
            rce_client::ErrorKind::UntrustedHost
            | rce_client::ErrorKind::Protocol
            | rce_client::ErrorKind::Failed => ErrorKind::Failed,
            _ => ErrorKind::Failed,
        };
        let message = err.to_string();
        let api_code = err.api_code().map(str::to_owned);
        let mut mapped = Self::new(kind, message).with_source(err);
        if let Some(code) = api_code {
            mapped = mapped.with_api_code(code);
        }
        mapped
    }
}

fn map_media_error_kind(kind: rce_media::MediaErrorKind) -> ErrorKind {
    match kind {
        rce_media::MediaErrorKind::Unauthorized => ErrorKind::Auth,
        rce_media::MediaErrorKind::Refused
        | rce_media::MediaErrorKind::TurnAuth
        | rce_media::MediaErrorKind::Protocol
        | rce_media::MediaErrorKind::Config => ErrorKind::Failed,
        rce_media::MediaErrorKind::Unavailable => ErrorKind::Unavailable,
        rce_media::MediaErrorKind::Timeout => ErrorKind::TimeLimit,
        rce_media::MediaErrorKind::Io => ErrorKind::Store,
        _ => ErrorKind::Failed,
    }
}

impl From<rce_media::MediaError> for Error {
    fn from(err: rce_media::MediaError) -> Self {
        let kind = map_media_error_kind(err.kind());
        let message = err.to_string();
        Self::new(kind, message).with_source(err)
    }
}

impl From<rv_decode::DecodeError> for Error {
    fn from(err: rv_decode::DecodeError) -> Self {
        let detail = err.to_string();
        let message = match err.kind() {
            rv_decode::DecodeErrorKind::Unavailable => match rv_decode::host_fix() {
                Some(fix) => format!("No video decoder: {detail}. {fix}"),
                None => format!("No video decoder: {detail}."),
            },
            rv_decode::DecodeErrorKind::Encode => format!("The still encoder failed: {detail}"),
            _ => format!("The video decoder failed: {detail}"),
        };
        Self::new(ErrorKind::Failed, message).with_source(err)
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;
    use std::io;

    use super::{Error, ErrorKind};

    #[test]
    fn exit_codes_and_names_match_design() {
        let cases = [
            (ErrorKind::Auth, 3, "auth"),
            (ErrorKind::NotFound, 4, "not_found"),
            (ErrorKind::Ambiguous, 2, "ambiguous"),
            (ErrorKind::Busy, 5, "busy"),
            (ErrorKind::AccountLimit, 6, "account_limit"),
            (ErrorKind::TimeLimit, 7, "time_limit"),
            (ErrorKind::Unavailable, 8, "unavailable"),
            (ErrorKind::DeviceRefused, 9, "device_refused"),
            (ErrorKind::Usage, 2, "usage"),
            (ErrorKind::Refused, 2, "refused"),
            (ErrorKind::Invalid, 1, "invalid"),
            (ErrorKind::Config, 1, "config"),
            (ErrorKind::Store, 1, "store"),
            (ErrorKind::Failed, 1, "failed"),
        ];
        assert_eq!(cases.len(), 14);
        for (kind, exit_code, name) in cases {
            assert_eq!(kind.exit_code(), exit_code, "kind: {kind:?}");
            assert_eq!(kind.as_str(), name, "kind: {kind:?}");
        }
    }

    #[test]
    fn maps_each_rce_client_error_kind() {
        let cases = [
            (rce_client::ErrorKind::Auth, ErrorKind::Auth),
            (rce_client::ErrorKind::NotFound, ErrorKind::NotFound),
            (rce_client::ErrorKind::Ambiguous, ErrorKind::Ambiguous),
            (rce_client::ErrorKind::Busy, ErrorKind::Busy),
            (rce_client::ErrorKind::AccountLimit, ErrorKind::AccountLimit),
            (rce_client::ErrorKind::TimeLimit, ErrorKind::TimeLimit),
            (rce_client::ErrorKind::Unavailable, ErrorKind::Unavailable),
            (
                rce_client::ErrorKind::DeviceRefused,
                ErrorKind::DeviceRefused,
            ),
            (rce_client::ErrorKind::Invalid, ErrorKind::Invalid),
            (rce_client::ErrorKind::UntrustedHost, ErrorKind::Failed),
            (rce_client::ErrorKind::Protocol, ErrorKind::Failed),
            (rce_client::ErrorKind::Failed, ErrorKind::Failed),
        ];
        for (client_kind, expected) in cases {
            let client_err = rce_client::Error::new(client_kind, "client failure");
            let expected_message = client_err.to_string();
            let err = Error::from(client_err);
            assert_eq!(err.kind(), expected, "client kind: {client_kind:?}");
            assert_eq!(err.message(), expected_message);
            assert_eq!(err.api_code(), None);
            assert!(err.source().is_some());
        }
    }

    #[test]
    fn display_writes_message_only() {
        let err = Error::new(ErrorKind::Busy, "device busy")
            .with_api_code("already_active")
            .with_source(io::Error::other("inner"));
        assert_eq!(err.kind(), ErrorKind::Busy);
        assert_eq!(err.message(), "device busy");
        assert_eq!(err.api_code(), Some("already_active"));
        assert!(err.source().is_some());
        assert_eq!(err.to_string(), "device busy");
    }

    #[test]
    fn maps_each_rce_media_error_kind() {
        use super::map_media_error_kind;
        use rce_media::MediaErrorKind;

        let cases = [
            (MediaErrorKind::Unauthorized, ErrorKind::Auth, 3),
            (MediaErrorKind::Refused, ErrorKind::Failed, 1),
            (MediaErrorKind::TurnAuth, ErrorKind::Failed, 1),
            (MediaErrorKind::Protocol, ErrorKind::Failed, 1),
            (MediaErrorKind::Config, ErrorKind::Failed, 1),
            (MediaErrorKind::Unavailable, ErrorKind::Unavailable, 8),
            (MediaErrorKind::Timeout, ErrorKind::TimeLimit, 7),
            (MediaErrorKind::Io, ErrorKind::Store, 1),
        ];
        for (media_kind, expected, exit_code) in cases {
            let mapped = map_media_error_kind(media_kind);
            assert_eq!(mapped, expected, "media kind: {media_kind:?}");
            assert_eq!(mapped.exit_code(), exit_code, "media kind: {media_kind:?}");
        }

        let media_err = rce_media::parse_turn_servers(&[]).expect_err("empty servers");
        let expected_message = media_err.to_string();
        let err = Error::from(media_err);
        assert_eq!(err.kind(), ErrorKind::Failed);
        assert_eq!(err.message(), expected_message);
        assert!(err.message().starts_with("turn: "));
        assert!(err.source().is_some());
    }

    #[test]
    fn maps_each_rv_decode_error_kind() {
        use rv_decode::{DecodeError, DecodeErrorKind};

        let unavailable = Error::from(DecodeError::new(DecodeErrorKind::Unavailable, "absent"));
        assert_eq!(unavailable.kind(), ErrorKind::Failed);
        assert_eq!(unavailable.kind().exit_code(), 1);
        assert!(unavailable.source().is_some());
        if let Some(fix) = rv_decode::host_fix() {
            assert_eq!(
                unavailable.message(),
                format!("No video decoder: absent. {fix}")
            );
        } else {
            assert_eq!(unavailable.message(), "No video decoder: absent.");
        }

        for kind in [
            DecodeErrorKind::Unsupported,
            DecodeErrorKind::InvalidData,
            DecodeErrorKind::Backend,
            DecodeErrorKind::Closed,
        ] {
            let err = Error::from(DecodeError::new(kind, "boom"));
            assert_eq!(err.kind(), ErrorKind::Failed);
            assert_eq!(err.message(), "The video decoder failed: boom");
            assert!(err.source().is_some());
        }

        let encode = Error::from(DecodeError::new(DecodeErrorKind::Encode, "bad png"));
        assert_eq!(encode.kind(), ErrorKind::Failed);
        assert_eq!(encode.message(), "The still encoder failed: bad png");
        assert!(encode.source().is_some());
    }
}
