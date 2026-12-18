//! The HTTP server, the router state, the request log, and the route list.

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{DefaultBodyLimit, MatchedPath, Request, State};
use axum::handler::Handler;
use axum::http::header;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use rv_engine::{Account, CancellationToken, Secret, Session};
use tokio::task::JoinHandle;

use crate::error::{method_not_allowed_fallback, not_found_fallback};
use crate::guard::{GuardState, check_request};
use crate::listen::ApiListener;
use crate::routes::account as account_routes;
use crate::routes::events as event_routes;
use crate::routes::session as session_routes;
use crate::token::ApiToken;
use crate::types::HealthView;

/// The default maximum request body size (1 MiB).
pub(crate) const DEFAULT_BODY_LIMIT: usize = 1024 * 1024;
const SIDELOAD_BODY_LIMIT: usize = 96 * 1024 * 1024;

const OPENAPI_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/api/openapi.json"
));

/// The method and the path template of each route.
pub const ROUTES: &[(&str, &str)] = &[
    ("GET", "/v1/health"),
    ("GET", "/v1/openapi.json"),
    ("GET", "/v1/account"),
    ("GET", "/v1/usage"),
    ("GET", "/v1/firmware"),
    ("GET", "/v1/devices"),
    ("POST", "/v1/devices"),
    ("GET", "/v1/devices/{id}"),
    ("PATCH", "/v1/devices/{id}"),
    ("POST", "/v1/devices/{id}/start"),
    ("POST", "/v1/devices/{id}/stop"),
    ("GET", "/v1/devices/{id}/runs"),
    ("GET", "/v1/devices/{id}/snapshots"),
    ("POST", "/v1/devices/{id}/snapshots"),
    ("PATCH", "/v1/devices/{id}/snapshots/{snapshot}"),
    ("DELETE", "/v1/devices/{id}/snapshots/{snapshot}"),
    ("GET", "/v1/session"),
    ("POST", "/v1/session/close"),
    ("POST", "/v1/session/keys"),
    ("POST", "/v1/session/text"),
    ("GET", "/v1/session/screenshot"),
    ("POST", "/v1/session/wait"),
    ("GET", "/v1/session/apps"),
    ("GET", "/v1/session/active-app"),
    ("POST", "/v1/session/launch"),
    ("GET", "/v1/session/ecp/{*path}"),
    ("POST", "/v1/session/ecp/{*path}"),
    ("POST", "/v1/session/sideload"),
    ("DELETE", "/v1/session/sideload"),
    ("GET", "/v1/session/logs/{source}"),
    ("GET", "/v1/events"),
];

/// Configuration for [`ApiServer::start`].
pub struct ServerOptions {
    /// The bearer token that authenticates requests.
    pub token: ApiToken,
    /// The developer password of the host, for a sideload request with no password.
    pub dev_password: Option<Secret>,
    /// The callback for each request. The host prints one line.
    #[allow(clippy::type_complexity)]
    pub on_request: Option<Arc<dyn Fn(&RequestLog) + Send + Sync>>,
    /// The version text in the health answer.
    pub version: String,
}

impl fmt::Debug for ServerOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerOptions")
            .field("token", &self.token)
            .field(
                "dev_password",
                &self.dev_password.as_ref().map(|_| "<redacted>"),
            )
            .field("on_request", &self.on_request.as_ref().map(|_| "<fn>"))
            .field("version", &self.version)
            .finish()
    }
}

/// Summary data passed to the request callback of [`ServerOptions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestLog {
    /// The HTTP method.
    pub method: String,
    /// The matched route template, or `"-"` when no route matches.
    pub route: String,
    /// The HTTP status code.
    pub status: u16,
    /// The elapsed time in milliseconds.
    pub elapsed_ms: u64,
}

#[derive(Clone)]
pub(crate) struct ApiState {
    pub(crate) session: Session,
    pub(crate) account: Arc<Account>,
    pub(crate) dev_password: Option<Secret>,
    pub(crate) version: Arc<str>,
    pub(crate) shutdown: CancellationToken,
}

type RequestCallback = Arc<dyn Fn(&RequestLog) + Send + Sync>;

#[derive(Clone)]
struct LogState {
    on_request: Option<RequestCallback>,
}

/// A live local HTTP API server task.
#[derive(Debug)]
pub struct ApiServer {
    addr: SocketAddr,
    shutdown: CancellationToken,
    task: JoinHandle<()>,
}

impl ApiServer {
    /// Serve `session` and `account` on `listener` in a new task.
    pub fn start(
        listener: ApiListener,
        session: Session,
        account: Arc<Account>,
        options: ServerOptions,
    ) -> Self {
        let addr = listener.local_addr();
        let tcp = listener.into_listener();
        let shutdown = CancellationToken::new();
        let state = ApiState {
            session,
            account,
            dev_password: options.dev_password,
            version: Arc::from(options.version),
            shutdown: shutdown.clone(),
        };
        let guard_state = GuardState {
            port: addr.port(),
            token: options.token,
        };
        let log_state = LogState {
            on_request: options.on_request,
        };
        let sideload_post =
            session_routes::sideload_install.layer(DefaultBodyLimit::max(SIDELOAD_BODY_LIMIT));
        let router = Router::new()
            .route("/v1/health", get(health))
            .route("/v1/openapi.json", get(openapi))
            .route("/v1/account", get(account_routes::me))
            .route("/v1/usage", get(account_routes::usage))
            .route("/v1/firmware", get(account_routes::firmware))
            .route(
                "/v1/devices",
                get(account_routes::list_devices).post(account_routes::create_device),
            )
            .route(
                "/v1/devices/{id}",
                get(account_routes::get_device).patch(account_routes::patch_device),
            )
            .route("/v1/devices/{id}/start", post(account_routes::start_device))
            .route("/v1/devices/{id}/stop", post(account_routes::stop_device))
            .route("/v1/devices/{id}/runs", get(account_routes::list_runs))
            .route(
                "/v1/devices/{id}/snapshots",
                get(account_routes::list_snapshots).post(account_routes::create_snapshot),
            )
            .route(
                "/v1/devices/{id}/snapshots/{snapshot}",
                patch(account_routes::rename_snapshot).delete(account_routes::delete_snapshot),
            )
            .route("/v1/session", get(session_routes::status))
            .route("/v1/session/close", post(session_routes::close))
            .route("/v1/session/keys", post(session_routes::keys))
            .route("/v1/session/text", post(session_routes::text))
            .route("/v1/session/screenshot", get(session_routes::screenshot))
            .route("/v1/session/wait", post(session_routes::wait))
            .route("/v1/session/apps", get(session_routes::apps))
            .route("/v1/session/active-app", get(session_routes::active_app))
            .route("/v1/session/launch", post(session_routes::launch))
            .route(
                "/v1/session/ecp/{*path}",
                get(session_routes::ecp_get).post(session_routes::ecp_post),
            )
            .route(
                "/v1/session/sideload",
                post(sideload_post).delete(session_routes::sideload_delete),
            )
            .route("/v1/session/logs/{source}", get(session_routes::logs))
            .route("/v1/events", get(event_routes::events))
            .fallback(not_found_fallback)
            .method_not_allowed_fallback(method_not_allowed_fallback)
            .with_state(state)
            .layer(DefaultBodyLimit::max(DEFAULT_BODY_LIMIT))
            .layer(middleware::from_fn_with_state(guard_state, check_request))
            .layer(middleware::from_fn_with_state(log_state, log_request));

        let signal = shutdown.clone();
        let task = tokio::spawn(async move {
            let _ = axum::serve(tcp, router)
                .with_graceful_shutdown(async move {
                    signal.cancelled().await;
                })
                .await;
        });

        Self {
            addr,
            shutdown,
            task,
        }
    }

    /// Return the local socket address of the server.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Return the base URL of the server, for example `http://127.0.0.1:<port>`.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Stop new connections, let open requests end for `grace`, then stop the task.
    pub async fn shutdown(self, grace: Duration) {
        self.shutdown.cancel();
        let mut task = self.task;
        if tokio::time::timeout(grace, &mut task).await.is_err() {
            task.abort();
            let _ = task.await;
        }
    }
}

async fn log_request(State(state): State<LogState>, request: Request, next: Next) -> Response {
    let Some(callback) = state.on_request else {
        return next.run(request).await;
    };
    let started = Instant::now();
    let method = request.method().as_str().to_owned();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| String::from("-"), |matched| matched.as_str().to_owned());
    let response = next.run(request).await;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let entry = RequestLog {
        method,
        route,
        status: response.status().as_u16(),
        elapsed_ms,
    };
    callback(&entry);
    response
}

async fn health(State(state): State<ApiState>) -> Json<HealthView> {
    Json(HealthView {
        status: String::from("ok"),
        pid: std::process::id(),
        version: state.version.to_string(),
    })
}

async fn openapi() -> ([(header::HeaderName, &'static str); 1], &'static str) {
    ([(header::CONTENT_TYPE, "application/json")], OPENAPI_JSON)
}
