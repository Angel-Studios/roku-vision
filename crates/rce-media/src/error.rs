//! Error types and session stages for `rce-media`.

use std::fmt;

use crate::sink::MediaStats;

/// The category of a [`MediaError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MediaErrorKind {
    /// The gateway refused the RCE token with HTTP 401 or 403 at the WebSocket.
    Unauthorized,
    /// Janus refused a request because of a wrong API secret, a wrong pin, or a plugin error.
    Refused,
    /// The TURN server refused the credentials after the challenge.
    TurnAuth,
    /// A socket, DNS, TLS, or WebSocket failure occurred, or Janus sent a hangup.
    Unavailable,
    /// A stage reached its time limit.
    Timeout,
    /// The crate cannot use a message or an SDP value.
    Protocol,
    /// The media parameters are not usable.
    Config,
    /// The crate cannot write the clip file.
    Io,
}

impl MediaErrorKind {
    /// Return the `snake_case` name of this error kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::Refused => "refused",
            Self::TurnAuth => "turn_auth",
            Self::Unavailable => "unavailable",
            Self::Timeout => "timeout",
            Self::Protocol => "protocol",
            Self::Config => "config",
            Self::Io => "io",
        }
    }
}

/// The stage of a media session where an operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// TURN server selection, connection, or allocation.
    Turn,
    /// Janus WebSocket connection, session creation, or plugin attachment.
    Signaling,
    /// The `watch` offer and `start` answer exchange.
    Offer,
    /// ICE and DTLS connection setup.
    Ice,
    /// The wait for the first keyframe access unit.
    FirstMedia,
    /// Active media flow after the first keyframe.
    Media,
    /// Session shutdown and cleanup.
    Close,
}

impl Stage {
    /// Return the `snake_case` name of this stage.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Turn => "turn",
            Self::Signaling => "signaling",
            Self::Offer => "offer",
            Self::Ice => "ice",
            Self::FirstMedia => "first_media",
            Self::Media => "media",
            Self::Close => "close",
        }
    }
}

/// An error returned by an `rce-media` operation.
///
/// The message never holds a secret, an ICE address, or a session ID.
#[derive(Debug)]
pub struct MediaError {
    kind: MediaErrorKind,
    stage: Stage,
    message: String,
    source: Option<Box<dyn std::error::Error + Send + Sync + 'static>>,
    stats: Option<Box<MediaStats>>,
}

impl MediaError {
    /// Create a new error with the given kind, stage, and message.
    pub(crate) fn new(kind: MediaErrorKind, stage: Stage, message: impl Into<String>) -> Self {
        Self {
            kind,
            stage,
            message: message.into(),
            source: None,
            stats: None,
        }
    }

    /// Attach an inner error source to this error.
    pub(crate) fn with_source(
        mut self,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        self.source = Some(Box::new(source));
        self
    }

    /// Attach session statistics captured before a failure after the first packet.
    pub(crate) fn with_stats(mut self, stats: MediaStats) -> Self {
        self.stats = Some(Box::new(stats));
        self
    }

    /// Return the error kind.
    pub fn kind(&self) -> MediaErrorKind {
        self.kind
    }

    /// Return the stage where the error occurred.
    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// Return the error message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Return the session statistics when the failure occurred after the first media packet.
    pub fn stats(&self) -> Option<&MediaStats> {
        self.stats.as_deref()
    }

    /// Return `true` when a new session attempt can succeed.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self.kind,
            MediaErrorKind::Unavailable | MediaErrorKind::Timeout
        )
    }
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.stage.as_str(), self.message)
    }
}

impl std::error::Error for MediaError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|err| err as &(dyn std::error::Error + 'static))
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;
    use std::io;

    use super::{MediaError, MediaErrorKind, Stage};

    #[test]
    fn display_formats_stage_and_message() {
        let err = MediaError::new(
            MediaErrorKind::Timeout,
            Stage::FirstMedia,
            "no keyframe arrived",
        );
        assert_eq!(err.to_string(), "first_media: no keyframe arrived");
        assert_eq!(err.message(), "no keyframe arrived");
    }

    #[test]
    fn is_retryable_matches_design_for_each_kind() {
        let cases = [
            (MediaErrorKind::Unauthorized, false),
            (MediaErrorKind::Refused, false),
            (MediaErrorKind::TurnAuth, false),
            (MediaErrorKind::Unavailable, true),
            (MediaErrorKind::Timeout, true),
            (MediaErrorKind::Protocol, false),
            (MediaErrorKind::Config, false),
            (MediaErrorKind::Io, false),
        ];

        for (kind, expected) in cases {
            let err = MediaError::new(kind, Stage::Media, "failure");
            assert_eq!(err.is_retryable(), expected, "kind {kind:?}");
        }
    }

    #[test]
    fn kind_stage_and_source_getters() {
        let cause = io::Error::new(io::ErrorKind::BrokenPipe, "closed");
        let err = MediaError::new(MediaErrorKind::Unavailable, Stage::Ice, "socket end")
            .with_source(cause);

        assert_eq!(err.kind(), MediaErrorKind::Unavailable);
        assert_eq!(err.stage(), Stage::Ice);
        assert_eq!(err.kind().as_str(), "unavailable");
        assert_eq!(err.stage().as_str(), "ice");
        assert!(err.source().is_some());
    }

    #[test]
    fn as_str_values_use_snake_case() {
        let kinds = [
            (MediaErrorKind::Unauthorized, "unauthorized"),
            (MediaErrorKind::Refused, "refused"),
            (MediaErrorKind::TurnAuth, "turn_auth"),
            (MediaErrorKind::Unavailable, "unavailable"),
            (MediaErrorKind::Timeout, "timeout"),
            (MediaErrorKind::Protocol, "protocol"),
            (MediaErrorKind::Config, "config"),
            (MediaErrorKind::Io, "io"),
        ];
        for (kind, expected) in kinds {
            assert_eq!(kind.as_str(), expected);
        }

        let stages = [
            (Stage::Turn, "turn"),
            (Stage::Signaling, "signaling"),
            (Stage::Offer, "offer"),
            (Stage::Ice, "ice"),
            (Stage::FirstMedia, "first_media"),
            (Stage::Media, "media"),
            (Stage::Close, "close"),
        ];
        for (stage, expected) in stages {
            assert_eq!(stage.as_str(), expected);
        }
    }
}
