//! Bearer token generation and constant-time comparison.

use std::fmt;

use rv_engine::{Error, ErrorKind, Result, Secret};

const TOKEN_BYTES: usize = 32;
const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

/// The bearer token of one host.
///
/// The token holds 32 random bytes as 64 lowercase hexadecimal characters.
#[derive(Clone)]
pub struct ApiToken(Secret);

impl ApiToken {
    /// Make a new random token from the system random source.
    pub fn generate() -> Result<Self> {
        let mut bytes = [0_u8; TOKEN_BYTES];
        getrandom::fill(&mut bytes).map_err(|err| {
            Error::new(
                ErrorKind::Failed,
                format!("cannot generate the API token: {err}"),
            )
        })?;
        let mut hex = String::with_capacity(TOKEN_BYTES * 2);
        for byte in bytes {
            hex.push(HEX_DIGITS[usize::from(byte >> 4)] as char);
            hex.push(HEX_DIGITS[usize::from(byte & 0x0f)] as char);
        }
        Ok(Self(Secret::new(hex)))
    }

    /// Wrap an existing [`Secret`] as an API token.
    pub fn from_secret(secret: Secret) -> Self {
        Self(secret)
    }

    /// Return the inner token text.
    pub fn expose(&self) -> &str {
        self.0.expose()
    }

    /// Compare the token bytes with `candidate` in constant time.
    ///
    /// A different length gives `false`.
    pub fn matches(&self, candidate: &str) -> bool {
        let expected = self.0.expose().as_bytes();
        let actual = candidate.as_bytes();
        if expected.len() != actual.len() {
            return false;
        }
        let mut diff = 0_u8;
        for (left, right) in expected.iter().zip(actual.iter()) {
            diff |= left ^ right;
        }
        diff == 0
    }
}

impl fmt::Debug for ApiToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiToken(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use rv_engine::Secret;

    use super::ApiToken;

    #[test]
    fn generate_produces_64_lowercase_hex_chars() {
        let token = ApiToken::generate().expect("generate token");
        let text = token.expose();
        assert_eq!(text.len(), 64);
        assert!(text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    }

    #[test]
    fn two_generated_tokens_differ() {
        let first = ApiToken::generate().expect("first token");
        let second = ApiToken::generate().expect("second token");
        assert_ne!(first.expose(), second.expose());
    }

    #[test]
    fn matches_checks_exact_bytes() {
        let token = ApiToken::from_secret(Secret::new("0123456789abcdef"));
        assert!(token.matches("0123456789abcdef"));
        assert!(!token.matches("0123456789abcdee"));
        assert!(!token.matches("01234567"));
        assert!(!token.matches(""));
        assert!(!token.matches("0123456789abcdef0"));
    }

    #[test]
    fn debug_redacts_token() {
        let token = ApiToken::generate().expect("generate token");
        let formatted = format!("{token:?}");
        assert_eq!(formatted, "ApiToken(<redacted>)");
        assert!(!formatted.contains(token.expose()));
    }
}
