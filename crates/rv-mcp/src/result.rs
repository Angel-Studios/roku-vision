//! Tool result builders and error envelopes for `rv-mcp`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use rmcp::ErrorData;
use rmcp::model::{CallToolResult, ContentBlock};
use rv_api::{ErrorBody, ErrorEnvelope};
use rv_engine::{Error, ErrorKind, ScreenshotView, StillFormat};
use serde::Serialize;

const AUTH_LOGIN_HINT: &str = "; run 'roku-vision auth login' to store a token";

/// Convert a serializable tool output into a structured [`CallToolResult`].
///
/// A value that cannot serialize gives a `failed` error result.
pub(crate) fn json_result<T: Serialize>(value: &T) -> CallToolResult {
    match serde_json::to_value(value) {
        Ok(json) => CallToolResult::structured(json),
        Err(err) => error_result(&Error::new(
            ErrorKind::Failed,
            format!("cannot serialize the tool result: {err}"),
        )),
    }
}

/// Convert an engine [`Error`] into a structured error [`CallToolResult`].
///
/// An `auth` error whose message does not contain `auth login` gets the login hint.
pub(crate) fn error_result(err: &Error) -> CallToolResult {
    let mut message = err.message().to_owned();
    if err.kind() == ErrorKind::Auth && !message.contains("auth login") {
        message.push_str(AUTH_LOGIN_HINT);
    }
    let envelope = ErrorEnvelope {
        error: ErrorBody {
            kind: err.kind().as_str().to_owned(),
            exit_code: err.kind().exit_code(),
            message,
            api_code: err.api_code().map(str::to_owned),
        },
    };
    let value = serde_json::to_value(&envelope).expect("error envelope serializes");
    CallToolResult::structured_error(value)
}

/// Map an engine result into a structured [`CallToolResult`].
pub(crate) fn tool_outcome<T: Serialize>(
    outcome: rv_engine::Result<T>,
) -> Result<CallToolResult, ErrorData> {
    Ok(match outcome {
        Ok(value) => json_result(&value),
        Err(err) => error_result(&err),
    })
}

/// Return a structured `usage` tool error.
pub(crate) fn usage_error(message: impl Into<String>) -> Result<CallToolResult, ErrorData> {
    Ok(error_result(&Error::new(ErrorKind::Usage, message)))
}

/// Build a tool result with a JSON text block, a base64 image block, and structured content.
pub(crate) fn still_result(
    structured: serde_json::Value,
    view: &ScreenshotView,
    bytes: &[u8],
) -> CallToolResult {
    let mime = match view.format {
        StillFormat::Jpeg => "image/jpeg",
        StillFormat::Png => "image/png",
    };
    let mut result = CallToolResult::structured(structured);
    result
        .content
        .push(ContentBlock::image(BASE64_STANDARD.encode(bytes), mime));
    result
}

/// Serialize `value` and return a [`still_result`], or a `failed` error on serialization failure.
pub(crate) fn still_outcome<T: Serialize>(
    value: &T,
    view: &ScreenshotView,
    bytes: &[u8],
) -> Result<CallToolResult, ErrorData> {
    Ok(match serde_json::to_value(value) {
        Ok(structured) => still_result(structured, view, bytes),
        Err(err) => error_result(&Error::new(
            ErrorKind::Failed,
            format!("cannot serialize the tool result: {err}"),
        )),
    })
}

#[cfg(test)]
mod tests {
    use rv_api::ErrorEnvelope;
    use rv_engine::{Error, ErrorKind};
    use serde::{Serialize, Serializer};
    use serde_json::json;

    use super::{error_result, json_result};

    #[derive(Serialize)]
    struct SampleOutput {
        count: u32,
        name: &'static str,
    }

    struct FailingSerialize;

    impl Serialize for FailingSerialize {
        fn serialize<S: Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("cannot encode"))
        }
    }

    #[test]
    fn each_error_kind_gives_kind_and_exit_code() {
        let kinds = [
            ErrorKind::Auth,
            ErrorKind::NotFound,
            ErrorKind::Ambiguous,
            ErrorKind::Busy,
            ErrorKind::AccountLimit,
            ErrorKind::TimeLimit,
            ErrorKind::Unavailable,
            ErrorKind::DeviceRefused,
            ErrorKind::Usage,
            ErrorKind::Refused,
            ErrorKind::Invalid,
            ErrorKind::Config,
            ErrorKind::Store,
            ErrorKind::Failed,
        ];
        assert_eq!(kinds.len(), 14);
        for kind in kinds {
            let err = Error::new(kind, "detail").with_api_code("code_1");
            let result = error_result(&err);
            assert_eq!(result.is_error, Some(true), "kind: {kind:?}");
            let value = result.structured_content.expect("structured error");
            let envelope: ErrorEnvelope = serde_json::from_value(value).expect("parse envelope");
            assert_eq!(envelope.error.kind, kind.as_str(), "kind: {kind:?}");
            assert_eq!(envelope.error.exit_code, kind.exit_code(), "kind: {kind:?}");
            assert_eq!(envelope.error.api_code.as_deref(), Some("code_1"));
        }
    }

    #[test]
    fn auth_error_adds_hint_only_when_absent() {
        let plain = error_result(&Error::new(ErrorKind::Auth, "token expired"));
        let plain_val = plain.structured_content.expect("structured error");
        assert_eq!(
            plain_val["error"]["message"],
            "token expired; run 'roku-vision auth login' to store a token"
        );

        let existing = error_result(&Error::new(
            ErrorKind::Auth,
            "no token is set; run 'roku-vision auth login', set RCE_TOKEN, or pass --token-file",
        ));
        let existing_val = existing.structured_content.expect("structured error");
        assert_eq!(
            existing_val["error"]["message"],
            "no token is set; run 'roku-vision auth login', set RCE_TOKEN, or pass --token-file"
        );
    }

    #[test]
    fn json_result_returns_object_and_text_copy() {
        let result = json_result(&SampleOutput {
            count: 2,
            name: "box-1",
        });
        assert_eq!(result.is_error, Some(false));
        let structured = result.structured_content.expect("structured content");
        assert_eq!(structured, json!({ "count": 2, "name": "box-1" }));
        assert_eq!(result.content.len(), 1);
        let text = result.content[0].as_text().expect("text content block");
        let parsed: serde_json::Value = serde_json::from_str(&text.text).expect("parse text copy");
        assert_eq!(parsed, structured);
    }

    #[test]
    fn serialize_failure_returns_failed_error_result() {
        let result = json_result(&FailingSerialize);
        assert_eq!(result.is_error, Some(true));
        let structured = result.structured_content.expect("structured error");
        assert_eq!(structured["error"]["kind"], "failed");
        assert_eq!(structured["error"]["exit_code"], 1);
    }
}
