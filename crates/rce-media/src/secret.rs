//! A wrapper that hides secret text from `Debug` output.

use std::fmt;

/// A secret text value with no readable `Debug` output.
///
/// This type does not implement `Display`, `Serialize`, or `PartialEq`.
#[derive(Clone)]
pub struct MediaSecret(String);

impl MediaSecret {
    /// Create a new `MediaSecret` from the given text.
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// Return the inner secret text.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for MediaSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MediaSecret(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::MediaSecret;

    #[test]
    fn debug_hides_value() {
        let secret = MediaSecret::new("made-up-secret");
        let text = format!("{secret:?}");
        assert_eq!(text, "MediaSecret(..)");
        assert!(!text.contains("made-up-secret"));
    }

    #[test]
    fn expose_returns_value() {
        let secret = MediaSecret::new("made-up-secret");
        assert_eq!(secret.expose(), "made-up-secret");
    }
}
