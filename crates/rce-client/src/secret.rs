//! A wrapper that hides secret text from `Debug` output.

use std::fmt;

use serde::{Deserialize, Deserializer};

/// A secret text value with no readable `Debug` output.
///
/// This type implements neither `Display`, nor `Serialize`, nor `PartialEq`.
#[derive(Clone)]
pub struct Secret(Box<str>);

impl Secret {
    /// Create a new `Secret` from the given text.
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into().into_boxed_str())
    }

    /// Return the inner secret text.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Return `true` when the inner text has zero length.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<hidden>)")
    }
}

impl From<String> for Secret {
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        String::deserialize(deserializer).map(Self::new)
    }
}

#[cfg(test)]
mod tests {
    use super::Secret;

    #[derive(Debug)]
    struct Holder {
        _token: Secret,
    }

    #[test]
    fn debug_hides_value() {
        let secret = Secret::new("made-up-token");
        let text = format!("{secret:?}");
        assert_eq!(text, "Secret(<hidden>)");
        assert!(!text.contains("made-up-token"));
    }

    #[test]
    fn debug_hides_value_in_struct() {
        let holder = Holder {
            _token: Secret::new("made-up-token"),
        };
        let text = format!("{holder:?}");
        assert!(!text.contains("made-up-token"));
        assert!(text.contains("Secret(<hidden>)"));
    }

    #[test]
    fn deserialize_from_json_string() {
        let secret: Secret = serde_json::from_str("\"abc\"").expect("valid JSON string");
        assert_eq!(secret.expose(), "abc");
        assert!(!secret.is_empty());
    }

    #[test]
    fn empty_and_from_string() {
        let empty = Secret::from(String::new());
        assert!(empty.is_empty());
        assert_eq!(empty.expose(), "");
    }
}
