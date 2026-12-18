//! Private HTTP transport with TLS, redirect checks, and read retries.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{self, HeaderValue};
use reqwest::{Client, RequestBuilder, Response, redirect};
use rustls::ClientConfig;
use rustls_platform_verifier::BuilderVerifierExt as _;
use serde::Serialize;
use serde::de::DeserializeOwned;
use url::Url;

use crate::error::{Api, error_from_status};
use crate::record::{Recorder, content_type_of};
use crate::{Endpoints, Error, ErrorKind, Result, Secret};

const MAX_REDIRECTS: usize = 5;
const USER_AGENT: &str = concat!("rce-client/", env!("CARGO_PKG_VERSION"));

/// Retry rule for one HTTP request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Retry {
    /// Retry once after `retry_delay` on a `5xx` answer or a timeout.
    OnceForRead,
    /// Do not retry the request.
    Never,
}

/// Shared HTTP client configuration and retry behavior.
pub(crate) struct Transport {
    client: Client,
    tls_config: Arc<ClientConfig>,
    endpoints: Endpoints,
    token: Secret,
    timeout: Duration,
    retry_delay: Duration,
    upload_timeout: Duration,
    recorder: Option<Arc<Recorder>>,
}

impl Transport {
    pub(crate) fn new(
        token: Secret,
        endpoints: Endpoints,
        timeout: Duration,
        upload_timeout: Duration,
        retry_delay: Duration,
        record_dir: Option<PathBuf>,
    ) -> Result<Self> {
        #[allow(deprecated)] // The design requires `ring` to avoid `aws-lc-sys` and OpenSSL.
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls_config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|err| {
                Error::new(ErrorKind::Failed, "Failed to configure TLS versions.").with_source(err)
            })?
            .with_platform_verifier()
            .map_err(|err| {
                Error::new(ErrorKind::Failed, "Failed to configure the TLS verifier.")
                    .with_source(err)
            })?
            .with_no_client_auth();

        let redirect_policy = redirect::Policy::custom(|attempt| {
            if attempt.previous().len() > MAX_REDIRECTS {
                return attempt.stop();
            }
            let Some(previous) = attempt.previous().last() else {
                return attempt.stop();
            };
            if previous.origin().is_tuple() && attempt.url().origin() == previous.origin() {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });

        let client = Client::builder()
            .user_agent(USER_AGENT)
            .timeout(timeout)
            .redirect(redirect_policy)
            .tls_backend_preconfigured(tls_config.clone())
            .build()
            .map_err(|err| {
                Error::new(ErrorKind::Failed, "Failed to build the HTTP client.").with_source(err)
            })?;

        Ok(Self {
            client,
            tls_config: Arc::new(tls_config),
            endpoints,
            token,
            timeout,
            retry_delay,
            upload_timeout,
            recorder: record_dir.map(|dir| Arc::new(Recorder::new(dir))),
        })
    }

    pub(crate) fn client(&self) -> &Client {
        &self.client
    }

    pub(crate) fn endpoints(&self) -> &Endpoints {
        &self.endpoints
    }

    pub(crate) fn tls_config(&self) -> Arc<ClientConfig> {
        Arc::clone(&self.tls_config)
    }

    pub(crate) fn timeout(&self) -> Duration {
        self.timeout
    }

    pub(crate) fn upload_timeout(&self) -> Duration {
        self.upload_timeout
    }

    pub(crate) fn token(&self) -> &Secret {
        &self.token
    }

    pub(crate) fn recorder(&self) -> Option<&Recorder> {
        self.recorder.as_deref()
    }

    pub(crate) fn recorder_arc(&self) -> Option<Arc<Recorder>> {
        self.recorder.as_ref().map(Arc::clone)
    }

    pub(crate) async fn record_response(
        &self,
        api: Api,
        method: &str,
        url: &Url,
        response: Response,
    ) {
        let Some(recorder) = &self.recorder else {
            return;
        };
        let status = response.status().as_u16();
        let content_type = content_type_of(response.headers());
        let body = response.bytes().await.unwrap_or_default();
        recorder.record(api, method, url, status, content_type.as_deref(), &body);
    }

    pub(crate) async fn get_json<T: DeserializeOwned>(&self, api: Api, url: Url) -> Result<T> {
        let response = self
            .send(api, || self.client.get(url.clone()), Retry::OnceForRead)
            .await?;
        decode_json(response, self.recorder(), api, "GET", &url).await
    }

    pub(crate) async fn post_json<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        api: Api,
        url: Url,
        body: &B,
    ) -> Result<T> {
        let payload = serialize_json(body)?;
        let response = self
            .send(
                api,
                || {
                    self.client
                        .post(url.clone())
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(payload.clone())
                },
                Retry::Never,
            )
            .await?;
        decode_json(response, self.recorder(), api, "POST", &url).await
    }

    pub(crate) async fn patch_json<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        api: Api,
        url: Url,
        body: &B,
    ) -> Result<T> {
        let payload = serialize_json(body)?;
        let response = self
            .send(
                api,
                || {
                    self.client
                        .patch(url.clone())
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(payload.clone())
                },
                Retry::Never,
            )
            .await?;
        decode_json(response, self.recorder(), api, "PATCH", &url).await
    }

    pub(crate) async fn post_empty_json<T: DeserializeOwned>(
        &self,
        api: Api,
        url: Url,
    ) -> Result<T> {
        let response = self
            .send(api, || self.client.post(url.clone()), Retry::Never)
            .await?;
        decode_json(response, self.recorder(), api, "POST", &url).await
    }

    pub(crate) async fn delete(&self, api: Api, url: Url) -> Result<()> {
        let response = self
            .send(api, || self.client.delete(url.clone()), Retry::Never)
            .await?;
        self.record_response(api, "DELETE", &url, response).await;
        Ok(())
    }

    pub(crate) async fn send(
        &self,
        api: Api,
        build: impl Fn() -> RequestBuilder,
        retry: Retry,
    ) -> Result<Response> {
        let auth = bearer_header(&self.token)?;
        let max_attempts = match retry {
            Retry::OnceForRead => 2,
            Retry::Never => 1,
        };

        for attempt in 0..max_attempts {
            let can_retry = attempt + 1 < max_attempts;
            let request = build()
                .header(header::AUTHORIZATION, auth.clone())
                .build()
                .map_err(|err| {
                    Error::new(ErrorKind::Protocol, "Failed to build the HTTP request.")
                        .with_source(err)
                })?;

            let request_method = request.method().clone();
            let request_url = request.url().clone();
            if !self.endpoints.is_permitted(&request_url) {
                return Err(Error::new(
                    ErrorKind::UntrustedHost,
                    "The request URL does not match a permitted endpoint origin.",
                ));
            }

            let response = match self.client.execute(request).await {
                Ok(resp) => resp,
                Err(err) => {
                    if err.is_timeout() {
                        if can_retry {
                            tokio::time::sleep(self.retry_delay).await;
                            continue;
                        }
                        return Err(Error::new(
                            ErrorKind::Unavailable,
                            "The HTTP request timed out.",
                        )
                        .with_timeout()
                        .with_source(err));
                    }
                    // A read gets one more try after a connection error before an
                    // answer, for example a pooled connection that the server closed.
                    if can_retry && !err.is_builder() && !err.is_redirect() {
                        tokio::time::sleep(self.retry_delay).await;
                        continue;
                    }
                    return Err(
                        Error::new(ErrorKind::Unavailable, "The HTTP request failed.")
                            .with_source(err),
                    );
                }
            };

            let status = response.status();
            if status.is_redirection() {
                return Err(redirect_error(&request_url, &response));
            }
            if status.is_success() {
                return Ok(response);
            }

            let code = status.as_u16();
            let content_type = content_type_of(response.headers());
            let has_upstream = response
                .headers()
                .contains_key("x-envoy-upstream-service-time");
            let body = response.bytes().await.unwrap_or_default();
            if let Some(recorder) = &self.recorder {
                recorder.record(
                    api,
                    request_method.as_str(),
                    &request_url,
                    code,
                    content_type.as_deref(),
                    &body,
                );
            }

            if (500..=599).contains(&code) && can_retry {
                tokio::time::sleep(self.retry_delay).await;
                continue;
            }

            let gateway_404 = api == Api::Instance && code == 404 && !has_upstream;
            return Err(error_from_status(api, code, gateway_404, &body));
        }

        unreachable!("the retry loop always returns on the last attempt")
    }
}

pub(crate) fn bearer_header(token: &Secret) -> Result<HeaderValue> {
    let mut value = HeaderValue::from_str(&format!("Bearer {}", token.expose())).map_err(|_| {
        Error::new(
            ErrorKind::Auth,
            "The token contains a character that is not permitted in an HTTP header.",
        )
    })?;
    value.set_sensitive(true);
    Ok(value)
}

fn serialize_json<B: Serialize + ?Sized>(body: &B) -> Result<Vec<u8>> {
    serde_json::to_vec(body).map_err(|err| {
        Error::new(
            ErrorKind::Protocol,
            format!("Failed to encode the JSON request: {err}"),
        )
        .with_source(err)
    })
}

pub(crate) async fn decode_json<T: DeserializeOwned>(
    response: Response,
    recorder: Option<&Recorder>,
    api: Api,
    method: &str,
    url: &Url,
) -> Result<T> {
    let status = response.status().as_u16();
    let content_type = content_type_of(response.headers());
    let bytes = response.bytes().await.map_err(|err| {
        let base = Error::new(ErrorKind::Unavailable, "Failed to read the HTTP answer.");
        if err.is_timeout() {
            base.with_timeout().with_source(err)
        } else {
            base.with_source(err)
        }
    })?;
    if let Some(recorder) = recorder {
        recorder.record(api, method, url, status, content_type.as_deref(), &bytes);
    }
    serde_json::from_slice(&bytes).map_err(|err| {
        Error::new(
            ErrorKind::Protocol,
            format!("Failed to decode the JSON answer: {err}"),
        )
        .with_source(err)
    })
}

pub(crate) fn redirect_error(request_url: &Url, response: &Response) -> Error {
    let status = response.status().as_u16();
    let base = if response.url().origin().is_tuple() {
        response.url()
    } else {
        request_url
    };
    if let Some(location) = response
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        && let Ok(target) = base.join(location)
        && (!target.origin().is_tuple() || target.origin() != base.origin())
    {
        return Error::new(
            ErrorKind::UntrustedHost,
            "The server sent a redirect to a host that is not permitted.",
        )
        .with_status(status);
    }
    Error::new(
        ErrorKind::Protocol,
        "The server sent a redirect that the client stopped.",
    )
    .with_status(status)
}
