//! Error types for `rv-decode`.

use std::fmt;

use crate::backend::BackendKind;

/// The category of a [`DecodeError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DecodeErrorKind {
    /// The host has no decoder: no library, no H.264 decoder, or no Media Foundation.
    Unavailable,
    /// The host decoder gives a pixel format or a size that the crate cannot use.
    Unsupported,
    /// The decoder refused the input data (a damaged or incomplete unit).
    InvalidData,
    /// Another failure of the host interface, with its status code.
    Backend,
    /// The PNG or JPEG encoder failed.
    Encode,
    /// The decoder thread stopped.
    Closed,
}

/// An error from an `rv-decode` operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError {
    kind: DecodeErrorKind,
    backend: Option<BackendKind>,
    message: String,
    code: Option<i64>,
}

impl DecodeError {
    /// Make a new error with a kind and a message.
    #[must_use]
    pub fn new(kind: DecodeErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            backend: None,
            message: message.into(),
            code: None,
        }
    }

    /// Attach the backend that caused the error.
    #[must_use]
    pub fn with_backend(mut self, backend: BackendKind) -> Self {
        self.backend = Some(backend);
        self
    }

    /// Attach the host status code (`OSStatus`, `HRESULT`, or `AVERROR`).
    #[must_use]
    pub fn with_code(mut self, code: i64) -> Self {
        self.code = Some(code);
        self
    }

    /// Return the error kind.
    #[must_use]
    pub fn kind(&self) -> DecodeErrorKind {
        self.kind
    }

    /// Return the backend, if set.
    #[must_use]
    pub fn backend(&self) -> Option<BackendKind> {
        self.backend
    }

    /// Return the error message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Return the host status code, if set.
    #[must_use]
    pub fn code(&self) -> Option<i64> {
        self.code
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(backend) = self.backend {
            write!(f, "{}: ", backend.as_str())?;
        }
        f.write_str(&self.message)?;
        if let Some(code) = self.code {
            write!(f, " (code {code})")?;
        }
        Ok(())
    }
}

impl std::error::Error for DecodeError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_omits_absent_backend_and_code() {
        let err = DecodeError::new(DecodeErrorKind::InvalidData, "bad slice");
        assert_eq!(err.kind(), DecodeErrorKind::InvalidData);
        assert_eq!(err.backend(), None);
        assert_eq!(err.message(), "bad slice");
        assert_eq!(err.code(), None);
        assert_eq!(err.to_string(), "bad slice");
    }

    #[test]
    fn display_includes_backend_only() {
        let err = DecodeError::new(DecodeErrorKind::Unavailable, "no library")
            .with_backend(BackendKind::Libavcodec);
        assert_eq!(err.backend(), Some(BackendKind::Libavcodec));
        assert_eq!(err.to_string(), "libavcodec: no library");
    }

    #[test]
    fn display_includes_code_only() {
        let err = DecodeError::new(DecodeErrorKind::Backend, "decode failed").with_code(-12909);
        assert_eq!(err.code(), Some(-12909));
        assert_eq!(err.to_string(), "decode failed (code -12909)");
    }

    #[test]
    fn display_includes_backend_and_code() {
        let err = DecodeError::new(DecodeErrorKind::Backend, "decode failed")
            .with_backend(BackendKind::VideoToolbox)
            .with_code(-12909);
        assert_eq!(err.to_string(), "videotoolbox: decode failed (code -12909)");
    }
}
