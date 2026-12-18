//! The JSON error body, the status map, and the extractor wrappers.

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, JsonRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts, Query, Request};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use rv_engine::{Error, ErrorKind};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The inner error object of a JSON error response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// The `snake_case` name of the error kind.
    pub kind: String,
    /// The shell exit code of the error kind.
    pub exit_code: u8,
    /// The error message.
    pub message: String,
    /// The API error code, when present.
    pub api_code: Option<String>,
}

/// The outer envelope of a JSON error response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    /// The error object.
    pub error: ErrorBody,
}

/// Return the HTTP status code for an [`ErrorKind`].
pub fn status_for(kind: ErrorKind) -> u16 {
    match kind {
        ErrorKind::Auth => 401,
        ErrorKind::NotFound => 404,
        ErrorKind::Ambiguous | ErrorKind::Usage | ErrorKind::Invalid => 400,
        ErrorKind::Refused => 403,
        ErrorKind::Busy => 409,
        ErrorKind::AccountLimit => 429,
        ErrorKind::TimeLimit => 504,
        ErrorKind::Unavailable => 503,
        ErrorKind::DeviceRefused => 502,
        ErrorKind::Config | ErrorKind::Store | ErrorKind::Failed => 500,
        _ => 500,
    }
}

pub(crate) struct ApiError(pub(crate) Error);

impl From<Error> for ApiError {
    fn from(err: Error) -> Self {
        Self(err)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let kind = self.0.kind();
        let status =
            StatusCode::from_u16(status_for(kind)).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        error_response(
            status,
            kind,
            self.0.message().to_owned(),
            self.0.api_code().map(str::to_owned),
        )
    }
}

pub(crate) fn error_response(
    status: StatusCode,
    kind: ErrorKind,
    message: impl Into<String>,
    api_code: Option<String>,
) -> Response {
    let envelope = ErrorEnvelope {
        error: ErrorBody {
            kind: kind.as_str().to_owned(),
            exit_code: kind.exit_code(),
            message: message.into(),
            api_code,
        },
    };
    (status, Json(envelope)).into_response()
}

pub(crate) async fn not_found_fallback() -> Response {
    error_response(
        StatusCode::NOT_FOUND,
        ErrorKind::NotFound,
        "no route for this path",
        None,
    )
}

pub(crate) async fn method_not_allowed_fallback() -> Response {
    error_response(
        StatusCode::METHOD_NOT_ALLOWED,
        ErrorKind::Usage,
        "the method is not permitted for this path",
        None,
    )
}

/// Extract a JSON body and map rejections to [`ErrorEnvelope`].
pub(crate) struct ApiJson<T>(pub(crate) T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    Json<T>: FromRequest<S, Rejection = JsonRejection>,
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(value)| Self(value))
            .map_err(json_rejection_response)
    }
}

/// Extract a query string and map rejections to [`ErrorEnvelope`].
pub(crate) struct ApiQuery<T>(pub(crate) T);

impl<S, T> FromRequestParts<S> for ApiQuery<T>
where
    T: DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Query::<T>::from_request_parts(parts, state)
            .await
            .map(|Query(value)| Self(value))
            .map_err(query_rejection_response)
    }
}

/// Extract raw body bytes and map rejections to [`ErrorEnvelope`].
pub(crate) struct ApiBytes(pub(crate) Bytes);

impl<S> FromRequest<S> for ApiBytes
where
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        Bytes::from_request(req, state)
            .await
            .map(Self)
            .map_err(bytes_rejection_response)
    }
}

fn json_rejection_response(rejection: JsonRejection) -> Response {
    let status = if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        StatusCode::PAYLOAD_TOO_LARGE
    } else {
        StatusCode::BAD_REQUEST
    };
    error_response(status, ErrorKind::Usage, rejection.body_text(), None)
}

fn query_rejection_response(rejection: QueryRejection) -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        ErrorKind::Usage,
        rejection.body_text(),
        None,
    )
}

fn bytes_rejection_response(rejection: BytesRejection) -> Response {
    let status = if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        StatusCode::PAYLOAD_TOO_LARGE
    } else {
        StatusCode::BAD_REQUEST
    };
    error_response(status, ErrorKind::Usage, rejection.body_text(), None)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::Router;
    use axum::body::Body;
    use axum::extract::{DefaultBodyLimit, FromRequest, FromRequestParts, Request};
    use axum::http::{StatusCode, header};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use rv_engine::{Error, ErrorKind};
    use serde::Deserialize;
    use tokio::net::TcpListener;
    use tokio::time::timeout;

    use super::{
        ApiBytes, ApiError, ApiJson, ApiQuery, ErrorEnvelope, method_not_allowed_fallback,
        not_found_fallback, status_for,
    };

    const TEST_LIMIT: Duration = Duration::from_secs(60);

    async fn read_envelope(response: Response) -> (StatusCode, ErrorEnvelope) {
        let status = response.status();
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 64)
            .await
            .expect("read body");
        let envelope: ErrorEnvelope = serde_json::from_slice(&bytes).expect("parse envelope");
        (status, envelope)
    }

    #[tokio::test]
    async fn each_error_kind_maps_to_expected_status_and_body() {
        let cases = [
            (ErrorKind::Auth, 401),
            (ErrorKind::NotFound, 404),
            (ErrorKind::Ambiguous, 400),
            (ErrorKind::Usage, 400),
            (ErrorKind::Invalid, 400),
            (ErrorKind::Refused, 403),
            (ErrorKind::Busy, 409),
            (ErrorKind::AccountLimit, 429),
            (ErrorKind::TimeLimit, 504),
            (ErrorKind::Unavailable, 503),
            (ErrorKind::DeviceRefused, 502),
            (ErrorKind::Config, 500),
            (ErrorKind::Store, 500),
            (ErrorKind::Failed, 500),
        ];
        assert_eq!(cases.len(), 14);
        for (kind, expected_status) in cases {
            assert_eq!(status_for(kind), expected_status, "kind: {kind:?}");
            let err = Error::new(kind, format!("detail for {}", kind.as_str()));
            let (status, envelope) = read_envelope(ApiError::from(err).into_response()).await;
            assert_eq!(status.as_u16(), expected_status, "kind: {kind:?}");
            assert_eq!(envelope.error.kind, kind.as_str());
            assert_eq!(envelope.error.exit_code, kind.exit_code());
            assert_eq!(
                envelope.error.message,
                format!("detail for {}", kind.as_str())
            );
            assert_eq!(envelope.error.api_code, None);
        }

        let with_code = Error::new(ErrorKind::Busy, "already active").with_api_code("run_exists");
        let (status, envelope) = read_envelope(ApiError(with_code).into_response()).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(envelope.error.api_code.as_deref(), Some("run_exists"));
    }

    #[tokio::test]
    async fn fallbacks_return_expected_envelopes() {
        let (status, envelope) = read_envelope(not_found_fallback().await).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(envelope.error.kind, "not_found");
        assert_eq!(envelope.error.message, "no route for this path");

        let (status, envelope) = read_envelope(method_not_allowed_fallback().await).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(envelope.error.kind, "usage");
        assert_eq!(
            envelope.error.message,
            "the method is not permitted for this path"
        );
    }

    #[derive(Deserialize)]
    struct Sample {
        #[allow(dead_code)]
        count: u32,
    }

    #[tokio::test]
    async fn json_and_query_rejections_return_400_usage() {
        let req = Request::builder()
            .method("POST")
            .uri("/sample")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{bad"))
            .expect("request");
        let err = match ApiJson::<Sample>::from_request(req, &()).await {
            Ok(_) => panic!("invalid json must fail"),
            Err(response) => response,
        };
        let (status, envelope) = read_envelope(err).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(envelope.error.kind, "usage");

        let (mut parts, _) = Request::builder()
            .uri("/sample?count=abc")
            .body(Body::empty())
            .expect("request")
            .into_parts();
        let err = match ApiQuery::<Sample>::from_request_parts(&mut parts, &()).await {
            Ok(_) => panic!("invalid query must fail"),
            Err(response) => response,
        };
        let (status, envelope) = read_envelope(err).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(envelope.error.kind, "usage");
    }

    #[tokio::test]
    async fn body_above_limit_returns_413_usage() {
        rv_engine::install_crypto_provider();
        timeout(TEST_LIMIT, async {
            let app = Router::new()
                .route("/json", post(|ApiJson(_): ApiJson<Sample>| async { "ok" }))
                .route("/bytes", post(|ApiBytes(_): ApiBytes| async { "ok" }))
                .route("/ok", get(|| async { "ok" }))
                .layer(DefaultBodyLimit::max(8));
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            let task = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });

            let client = reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("client");

            let resp = client
                .post(format!("http://{addr}/json"))
                .header("content-type", "application/json")
                .body(r#"{"count":123456789}"#)
                .send()
                .await
                .expect("send json");
            assert_eq!(resp.status(), 413);
            let env: ErrorEnvelope = resp.json().await.expect("parse envelope");
            assert_eq!(env.error.kind, "usage");

            let resp = client
                .post(format!("http://{addr}/bytes"))
                .body("0123456789abcdef")
                .send()
                .await
                .expect("send bytes");
            assert_eq!(resp.status(), 413);
            let env: ErrorEnvelope = resp.json().await.expect("parse envelope");
            assert_eq!(env.error.kind, "usage");

            task.abort();
            let _ = task.await;
        })
        .await
        .expect("test finished in time");
    }
}
