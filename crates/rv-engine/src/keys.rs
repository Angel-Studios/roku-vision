//! Remote key names, key parse rules, and text-to-key conversion.

use std::fmt;

use rce_client::Key;

use crate::{Error, ErrorKind, Result};

/// The maximum number of characters in one text input operation.
pub const MAX_TEXT_CHARS: usize = 1000;

/// The canonical remote key names from the public ECP guide.
pub const KNOWN_KEYS: &[&str] = &[
    "Home",
    "Rev",
    "Fwd",
    "Play",
    "Select",
    "Left",
    "Right",
    "Down",
    "Up",
    "Back",
    "InstantReplay",
    "Info",
    "Backspace",
    "Search",
    "Enter",
    "FindRemote",
    "VolumeDown",
    "VolumeMute",
    "VolumeUp",
    "PowerOff",
    "ChannelUp",
    "ChannelDown",
    "InputTuner",
    "InputHDMI1",
    "InputHDMI2",
    "InputHDMI3",
    "InputHDMI4",
    "InputAV1",
];

/// A remote key value that wraps `rce_client::Key` for engine callers.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RemoteKey(Key);

impl RemoteKey {
    /// Create a literal remote key for one character.
    pub fn literal(c: char) -> Self {
        Self(Key::literal(c))
    }

    /// Return `true` when this key is a literal character key.
    pub fn is_literal(&self) -> bool {
        matches!(self.0, Key::Literal(_))
    }

    pub(crate) fn as_client(&self) -> &Key {
        &self.0
    }
}

impl fmt::Display for RemoteKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Parse a remote key from a `Lit_` form, a single character, or a known key name.
///
/// The rules apply in this order:
/// 1. A text that starts with `Lit_` parses as a literal key.
/// 2. A text of one character becomes a literal key.
/// 3. A name in [`KNOWN_KEYS`] in any ASCII letter case becomes its canonical name.
/// 4. Each other text returns a [`ErrorKind::Usage`] error that lists [`KNOWN_KEYS`].
pub fn parse_key(text: &str) -> Result<RemoteKey> {
    if text.starts_with("Lit_") {
        let key = Key::parse(text).map_err(|err| {
            Error::new(
                ErrorKind::Usage,
                format!("the literal key '{text}' is not valid: {err}"),
            )
            .with_source(err)
        })?;
        return Ok(RemoteKey(key));
    }

    let mut chars = text.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Ok(RemoteKey::literal(c));
    }

    if let Some(&canonical) = KNOWN_KEYS
        .iter()
        .find(|name| name.eq_ignore_ascii_case(text))
    {
        return Ok(RemoteKey(Key::Named(canonical.to_owned())));
    }

    Err(Error::new(
        ErrorKind::Usage,
        format!(
            "the key '{text}' is not known; use one of: {}",
            KNOWN_KEYS.join(", ")
        ),
    ))
}

/// Convert `text` into one literal [`RemoteKey`] for each character.
///
/// An empty text or a text with more than [`MAX_TEXT_CHARS`] characters returns a
/// [`ErrorKind::Usage`] error.
pub fn text_keys(text: &str) -> Result<Vec<RemoteKey>> {
    if text.is_empty() {
        return Err(Error::new(ErrorKind::Usage, "the text must not be empty"));
    }

    let count = text.chars().count();
    if count > MAX_TEXT_CHARS {
        return Err(Error::new(
            ErrorKind::Usage,
            format!("the text has {count} characters; the limit is {MAX_TEXT_CHARS}"),
        ));
    }

    Ok(Key::text(text).into_iter().map(RemoteKey).collect())
}

#[cfg(test)]
mod tests {
    use rce_client::Key;

    use super::{KNOWN_KEYS, MAX_TEXT_CHARS, RemoteKey, parse_key, text_keys};
    use crate::ErrorKind;

    #[test]
    fn known_keys_are_valid_and_parse_to_canonical_name() {
        assert_eq!(KNOWN_KEYS.len(), 28);
        for &name in KNOWN_KEYS {
            assert!(Key::named(name).is_ok(), "invalid known key: {name}");
            let parsed = parse_key(name).expect("known key parses");
            assert!(!parsed.is_literal(), "known key is literal: {name}");
            assert_eq!(parsed.to_string(), name);
        }
    }

    #[test]
    fn parse_key_handles_lit_prefix_and_rejects_invalid_lit() {
        let cases = [
            ("Lit_r", 'r'),
            ("Lit_ ", ' '),
            ("Lit_%", '%'),
            ("Lit_%2F", '/'),
            ("Lit_%E2%82%AC", '€'),
        ];
        for (input, expected) in cases {
            let parsed = parse_key(input).expect("literal parses");
            assert!(parsed.is_literal(), "input: {input}");
            assert_eq!(parsed, RemoteKey::literal(expected));
        }

        for bad in ["Lit_", "Lit_ab", "Lit_%ZZ", "Lit_%FF", "Lit_%41%42"] {
            let err = parse_key(bad).expect_err(bad);
            assert_eq!(err.kind(), ErrorKind::Usage, "input: {bad}");
        }
    }

    #[test]
    fn parse_key_handles_single_character_and_case_insensitive_names() {
        for ch in ['a', ' ', '/', '€', '9'] {
            let input = ch.to_string();
            let parsed = parse_key(&input).expect("single char parses");
            assert!(parsed.is_literal());
            assert_eq!(parsed.to_string(), format!("Lit_{ch}"));
        }

        assert_eq!(parse_key("home").expect("home").to_string(), "Home");
        assert_eq!(parse_key("HOME").expect("HOME").to_string(), "Home");
        assert_eq!(
            parse_key("inputhdmi1").expect("inputhdmi1").to_string(),
            "InputHDMI1"
        );
        assert_eq!(
            parse_key("instantreplay")
                .expect("instantreplay")
                .to_string(),
            "InstantReplay"
        );
    }

    #[test]
    fn parse_key_rejects_unknown_name_with_known_list() {
        for bad in ["", "Unknown", "SelectAll", "Home "] {
            let err = parse_key(bad).expect_err(bad);
            assert_eq!(err.kind(), ErrorKind::Usage, "input: {bad}");
            assert!(err.message().contains(bad), "message: {}", err.message());
            assert!(
                err.message().contains("Home") && err.message().contains("InputAV1"),
                "message: {}",
                err.message()
            );
        }
    }

    #[test]
    fn text_keys_splits_characters_and_checks_bounds() {
        let keys = text_keys("a /€").expect("text parses");
        let segments: Vec<String> = keys
            .iter()
            .map(|key| key.as_client().path_segment())
            .collect();
        assert_eq!(
            segments,
            vec!["Lit_a", "Lit_%20", "Lit_%2F", "Lit_%E2%82%AC"]
        );
        assert!(keys.iter().all(RemoteKey::is_literal));

        let empty = text_keys("").expect_err("empty text");
        assert_eq!(empty.kind(), ErrorKind::Usage);

        let at_limit = "€".repeat(MAX_TEXT_CHARS);
        assert_eq!(
            text_keys(&at_limit).expect("at limit").len(),
            MAX_TEXT_CHARS
        );

        let over_limit = "a".repeat(MAX_TEXT_CHARS + 1);
        let err = text_keys(&over_limit).expect_err("over limit");
        assert_eq!(err.kind(), ErrorKind::Usage);
    }
}
