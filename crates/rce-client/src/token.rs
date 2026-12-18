//! The read of the JWT `exp` claim with no signature check.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::alphabet::URL_SAFE;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use serde::Deserialize;
use serde_json::Value;

use crate::Secret;

/// The time window before expiry when [`check_expiry`] returns [`TokenExpiry::Soon`].
pub const EXPIRY_WARNING: Duration = Duration::from_secs(14 * 24 * 60 * 60);

const URL_SAFE_ANY_PAD: GeneralPurpose = GeneralPurpose::new(
    &URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

#[derive(Deserialize)]
struct Claims {
    #[serde(default)]
    exp: Option<Value>,
}

/// The expiry state of a token at a given time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenExpiry {
    /// The token is not a JWT, or it has no valid numeric `exp` claim.
    Unknown,
    /// The token expires after the warning window.
    Valid {
        /// The expiry time from the `exp` claim.
        expires_at: SystemTime,
    },
    /// The token expires within the warning window or at its edge.
    Soon {
        /// The expiry time from the `exp` claim.
        expires_at: SystemTime,
    },
    /// The token expired at or before the current time.
    Expired {
        /// The expiry time from the `exp` claim.
        expires_at: SystemTime,
    },
}

/// Read the `exp` claim of a JWT with no signature check.
///
/// This function returns `None` when the token is not a three-part JWT.
/// It also returns `None` when the payload is not valid base64url JSON.
/// An absent, non-numeric, or negative `exp` value also gives `None`.
pub fn token_expiry(token: &Secret) -> Option<SystemTime> {
    let mut parts = token.expose().split('.');
    let _header = parts.next()?;
    let payload = parts.next()?;
    let _signature = parts.next()?;
    if parts.next().is_some() {
        return None;
    }

    let bytes = URL_SAFE_ANY_PAD.decode(payload).ok()?;
    let claims: Claims = serde_json::from_slice(&bytes).ok()?;
    let number = claims.exp?.as_number()?.clone();

    let offset = if let Some(secs) = number.as_u64() {
        Duration::from_secs(secs)
    } else if number.as_i64().is_some() {
        return None;
    } else {
        let secs = number.as_f64()?;
        if !secs.is_finite() || secs < 0.0 {
            return None;
        }
        Duration::try_from_secs_f64(secs).ok()?
    };

    UNIX_EPOCH.checked_add(offset)
}

/// Check the expiry state of a token against `now` and `warn`.
pub fn check_expiry(token: &Secret, now: SystemTime, warn: Duration) -> TokenExpiry {
    let Some(expires_at) = token_expiry(token) else {
        return TokenExpiry::Unknown;
    };
    if expires_at <= now {
        return TokenExpiry::Expired { expires_at };
    }
    if expires_at
        .duration_since(now)
        .is_ok_and(|left| left <= warn)
    {
        TokenExpiry::Soon { expires_at }
    } else {
        TokenExpiry::Valid { expires_at }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use base64::Engine as _;
    use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};

    use super::{EXPIRY_WARNING, TokenExpiry, check_expiry, token_expiry};
    use crate::Secret;

    const DAY: u64 = 24 * 60 * 60;
    const BASE_SECS: u64 = 1_700_000_000;

    fn make_jwt(payload: &str, padded: bool) -> Secret {
        let header = r#"{"alg":"none","typ":"JWT"}"#;
        let (h, p) = if padded {
            (URL_SAFE.encode(header), URL_SAFE.encode(payload))
        } else {
            (
                URL_SAFE_NO_PAD.encode(header),
                URL_SAFE_NO_PAD.encode(payload),
            )
        };
        Secret::new(format!("{h}.{p}.sig"))
    }

    #[test]
    fn valid_in_thirty_days() {
        let now = UNIX_EPOCH + Duration::from_secs(BASE_SECS);
        let exp = BASE_SECS + 30 * DAY;
        let token = make_jwt(&format!(r#"{{"exp":{exp}}}"#), false);
        assert_eq!(
            check_expiry(&token, now, EXPIRY_WARNING),
            TokenExpiry::Valid {
                expires_at: UNIX_EPOCH + Duration::from_secs(exp),
            }
        );
    }

    #[test]
    fn soon_in_three_days() {
        let now = UNIX_EPOCH + Duration::from_secs(BASE_SECS);
        let exp = BASE_SECS + 3 * DAY;
        let token = make_jwt(&format!(r#"{{"exp":{exp}}}"#), false);
        assert_eq!(
            check_expiry(&token, now, EXPIRY_WARNING),
            TokenExpiry::Soon {
                expires_at: UNIX_EPOCH + Duration::from_secs(exp),
            }
        );
    }

    #[test]
    fn soon_at_warning_boundary() {
        let now = UNIX_EPOCH + Duration::from_secs(BASE_SECS);
        let exp = BASE_SECS + 14 * DAY;
        let token = make_jwt(&format!(r#"{{"exp":{exp}}}"#), false);
        assert_eq!(
            check_expiry(&token, now, EXPIRY_WARNING),
            TokenExpiry::Soon {
                expires_at: UNIX_EPOCH + Duration::from_secs(exp),
            }
        );
    }

    #[test]
    fn expired_past_and_equal() {
        let now = UNIX_EPOCH + Duration::from_secs(BASE_SECS);
        let past = BASE_SECS - 10;
        let past_token = make_jwt(&format!(r#"{{"exp":{past}}}"#), false);
        assert_eq!(
            check_expiry(&past_token, now, EXPIRY_WARNING),
            TokenExpiry::Expired {
                expires_at: UNIX_EPOCH + Duration::from_secs(past),
            }
        );

        let equal_token = make_jwt(&format!(r#"{{"exp":{BASE_SECS}}}"#), false);
        assert_eq!(
            check_expiry(&equal_token, now, EXPIRY_WARNING),
            TokenExpiry::Expired { expires_at: now }
        );
    }

    #[test]
    fn accepts_padded_base64() {
        let exp = BASE_SECS + 30 * DAY;
        for payload in [
            format!(r#"{{"exp": {exp}}}"#),
            format!(r#"{{"exp":  {exp}}}"#),
        ] {
            let token = make_jwt(&payload, true);
            let payload_part = token.expose().split('.').nth(1).expect("three parts");
            assert!(payload_part.ends_with('='), "payload: {payload}");
            assert_eq!(
                token_expiry(&token),
                Some(UNIX_EPOCH + Duration::from_secs(exp))
            );
        }
    }

    #[test]
    fn accepts_float_exp_and_ignores_negative() {
        let float_token = make_jwt(r#"{"exp":100.5}"#, false);
        assert_eq!(
            token_expiry(&float_token),
            Some(UNIX_EPOCH + Duration::from_millis(100_500))
        );

        let neg_int = make_jwt(r#"{"exp":-5}"#, false);
        assert_eq!(token_expiry(&neg_int), None);

        let neg_float = make_jwt(r#"{"exp":-0.5}"#, false);
        assert_eq!(token_expiry(&neg_float), None);
    }

    #[test]
    fn rejects_invalid_tokens() {
        let now = UNIX_EPOCH + Duration::from_secs(BASE_SECS);
        let cases = [
            make_jwt(r#"{"sub":"user"}"#, false),
            make_jwt(r#"{"exp":"soon"}"#, false),
            make_jwt("not-json", false),
            make_jwt("[1,2,3]", false),
            Secret::new("only-two.parts"),
            Secret::new("one.two.three.four"),
            Secret::new("hdr.!!!bad!!!.sig"),
            Secret::new(""),
        ];
        for token in cases {
            assert_eq!(token_expiry(&token), None);
            assert_eq!(
                check_expiry(&token, now, EXPIRY_WARNING),
                TokenExpiry::Unknown
            );
        }
    }
}
