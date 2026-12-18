//! Remote key values and URL path segment encoding.

use std::fmt::{self, Write as _};

use crate::{Error, ErrorKind, Result};

const MAX_NAMED_LEN: usize = 32;

/// A remote key sent to the RCE Instance API.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    /// A named remote key, such as `Home`.
    Named(String),
    /// A literal Unicode character.
    Literal(char),
}

impl Key {
    /// Create a named key from ASCII letters, digits, and `_`.
    ///
    /// The name must contain 1 to 32 characters and must not start with `Lit_`.
    pub fn named(name: &str) -> Result<Self> {
        if name.is_empty() || name.len() > MAX_NAMED_LEN {
            return Err(Error::new(
                ErrorKind::Invalid,
                "The key name must contain 1 to 32 characters.",
            ));
        }
        if name.starts_with("Lit_") {
            return Err(Error::new(
                ErrorKind::Invalid,
                "A named key must not start with `Lit_`.",
            ));
        }
        if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(Error::new(
                ErrorKind::Invalid,
                "A named key accepts ASCII letters, digits, and `_` only.",
            ));
        }
        Ok(Self::Named(name.to_owned()))
    }

    /// Create a literal character key.
    pub fn literal(c: char) -> Self {
        Self::Literal(c)
    }

    /// Parse a key from `Lit_<char>`, `Lit_<percent-encoded UTF-8 char>`, or a key name.
    pub fn parse(text: &str) -> Result<Self> {
        if let Some(rest) = text.strip_prefix("Lit_") {
            let mut chars = rest.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                return Ok(Self::Literal(c));
            }
            let bytes = percent_decode(rest)
                .ok_or_else(|| Error::new(ErrorKind::Invalid, "The literal key is not valid."))?;
            let decoded = std::str::from_utf8(&bytes)
                .map_err(|_| Error::new(ErrorKind::Invalid, "The literal key is not UTF-8."))?;
            let mut decoded_chars = decoded.chars();
            if let (Some(c), None) = (decoded_chars.next(), decoded_chars.next()) {
                return Ok(Self::Literal(c));
            }
            return Err(Error::new(
                ErrorKind::Invalid,
                "A literal key must decode to one character.",
            ));
        }
        Self::named(text)
    }

    /// Convert each character of `text` into a [`Key::Literal`].
    pub fn text(text: &str) -> Vec<Self> {
        text.chars().map(Self::Literal).collect()
    }

    /// Return the URL path segment for this key.
    pub fn path_segment(&self) -> String {
        match self {
            Self::Named(name) => name.clone(),
            Self::Literal(c) => {
                let mut buf = [0u8; 4];
                let encoded = c.encode_utf8(&mut buf);
                let mut out = String::from("Lit_");
                for &byte in encoded.as_bytes() {
                    if is_unreserved(byte) {
                        out.push(char::from(byte));
                    } else {
                        let _ = write!(out, "%{byte:02X}");
                    }
                }
                out
            }
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Named(name) => f.write_str(name),
            Self::Literal(c) => write!(f, "Lit_{c}"),
        }
    }
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = hex_value(*bytes.get(i + 1)?)?;
            let lo = hex_value(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::Key;
    use crate::ErrorKind;

    #[test]
    fn path_segment_examples() {
        let cases = [
            ('r', "Lit_r"),
            (' ', "Lit_%20"),
            ('/', "Lit_%2F"),
            ('%', "Lit_%25"),
            ('?', "Lit_%3F"),
            ('#', "Lit_%23"),
            ('€', "Lit_%E2%82%AC"),
            ('@', "Lit_%40"),
            ('~', "Lit_~"),
        ];
        for (ch, expected) in cases {
            assert_eq!(Key::literal(ch).path_segment(), expected, "char: {ch}");
        }
        assert_eq!(Key::named("Home").unwrap().path_segment(), "Home");
    }

    #[test]
    fn named_validation() {
        assert_eq!(Key::named("Volume_Up").unwrap().to_string(), "Volume_Up");
        assert_eq!(Key::literal('a').to_string(), "Lit_a");
        assert!(Key::named(&"a".repeat(32)).is_ok());

        for bad in ["", "Lit_x", "has space", "bad-dash", &"a".repeat(33)] {
            let err = Key::named(bad).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Invalid, "name: {bad}");
        }
    }

    #[test]
    fn parse_forms() {
        assert_eq!(Key::parse("Home").unwrap(), Key::Named("Home".to_owned()));
        assert_eq!(Key::parse("Lit_r").unwrap(), Key::Literal('r'));
        assert_eq!(Key::parse("Lit_%").unwrap(), Key::Literal('%'));
        assert_eq!(Key::parse("Lit_%E2%82%AC").unwrap(), Key::Literal('€'));
        assert_eq!(Key::parse("Lit_%2f").unwrap(), Key::Literal('/'));

        for bad in ["Lit_", "Lit_ab", "Lit_%ZZ", "Lit_%FF", "Lit_%41%42"] {
            assert_eq!(Key::parse(bad).unwrap_err().kind(), ErrorKind::Invalid);
        }
    }

    #[test]
    fn text_splits_characters() {
        assert_eq!(
            Key::text("a b"),
            vec![Key::Literal('a'), Key::Literal(' '), Key::Literal('b')]
        );
    }
}
