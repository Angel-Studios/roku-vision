//! The request guard middleware: `Host`, `Origin`, and bearer token checks.

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rv_engine::{Error, ErrorKind};

use crate::error::{ApiError, error_response};
use crate::token::ApiToken;

#[derive(Clone)]
pub(crate) struct GuardState {
    pub(crate) port: u16,
    pub(crate) token: ApiToken,
}

pub(crate) async fn check_request(
    State(state): State<GuardState>,
    request: Request,
    next: Next,
) -> Response {
    if !has_valid_host(&request, state.port) {
        return ApiError(Error::new(
            ErrorKind::Refused,
            "the Host header is not permitted",
        ))
        .into_response();
    }

    if request.headers().contains_key(header::ORIGIN) {
        return error_response(
            StatusCode::FORBIDDEN,
            ErrorKind::Refused,
            "a request with an Origin header is refused",
            None,
        );
    }

    let is_health = request.method() == Method::GET && request.uri().path() == "/v1/health";
    if !is_health && !has_valid_bearer(&request, &state.token) {
        return error_response(
            StatusCode::UNAUTHORIZED,
            ErrorKind::Auth,
            "the API token is missing or not valid",
            None,
        );
    }

    next.run(request).await
}

fn has_valid_host(request: &Request, port: u16) -> bool {
    let mut values = request.headers().get_all(header::HOST).iter();
    let Some(first) = values.next() else {
        return false;
    };
    if values.next().is_some() {
        return false;
    }
    let Ok(host) = first.to_str() else {
        return false;
    };
    let ipv4 = format!("127.0.0.1:{port}");
    let localhost = format!("localhost:{port}");
    let ipv6 = format!("[::1]:{port}");
    host.eq_ignore_ascii_case(&ipv4)
        || host.eq_ignore_ascii_case(&localhost)
        || host.eq_ignore_ascii_case(&ipv6)
}

fn has_valid_bearer(request: &Request, token: &ApiToken) -> bool {
    let mut values = request.headers().get_all(header::AUTHORIZATION).iter();
    let Some(first) = values.next() else {
        return false;
    };
    if values.next().is_some() {
        return false;
    }
    let Ok(value) = first.to_str() else {
        return false;
    };
    let Some(candidate) = value.strip_prefix("Bearer ") else {
        return false;
    };
    token.matches(candidate)
}
