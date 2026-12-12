//! HTTP server: shared state, the top-level router, and `serve`.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::Router;
use axum::http::{HeaderName, Request, Response};
use axum::middleware;
use tokio::net::TcpListener;
use tower_http::request_id::{
    MakeRequestId, PropagateRequestIdLayer, RequestId, SetRequestIdLayer,
};
use tower_http::trace::TraceLayer;
use tracing::{Level, Span};

use crate::auth::{self, RateLimiter};
use crate::config::Config;
use crate::core::ingredients::Seed;
use crate::mcp;
use crate::store::Store;
use crate::web;

/// Header carrying the request ID, set if the client didn't send one and echoed back.
pub const REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

/// State shared by every handler. Cheap to clone.
#[derive(Debug, Clone)]
pub struct AppState {
    pub store: Store,
    pub config: Arc<Config>,
    pub limiter: Arc<RateLimiter>,
}

impl AppState {
    pub fn new(store: Store, config: Config) -> Self {
        let limiter = Arc::new(RateLimiter::new(config.limits.requests_per_minute));
        Self {
            store,
            config: Arc::new(config),
            limiter,
        }
    }
}

/// The full application router.
///
/// Routes that need a member go behind [`auth::require_member`]: MCP now, web pages in M5.
pub fn router(state: AppState) -> Router {
    let mcp = mcp::service(state.clone());
    let protected = Router::new()
        .route_service("/mcp", mcp.clone())
        .route_service("/mcp/t/{token}", mcp)
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_member,
        ));
    Router::new()
        .merge(web::public_routes())
        .merge(protected)
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(make_span)
                .on_request(())
                .on_response(on_response),
        )
        .layer(PropagateRequestIdLayer::new(REQUEST_ID_HEADER))
        .layer(SetRequestIdLayer::new(REQUEST_ID_HEADER, MakeRequestUlid))
        .with_state(state)
}

/// Bind, migrate, and serve until Ctrl-C or SIGTERM.
pub async fn serve(config: Config) -> anyhow::Result<()> {
    let store = Store::open(&config.database.path)
        .await
        .with_context(|| format!("opening database {}", config.database.path.display()))?;
    store.migrate().await.context("applying migrations")?;
    let seed = Seed::embedded().context("reading the built-in ingredient seed")?;
    let seeded = store
        .apply_seed(&seed)
        .await
        .context("applying ingredient seed")?;
    tracing::info!(
        ingredients_added = seeded.ingredients_added,
        aliases_added = seeded.aliases_added,
        "ingredient seed applied"
    );

    let listener = TcpListener::bind(config.server.bind)
        .await
        .with_context(|| format!("binding {}", config.server.bind))?;
    tracing::info!(
        addr = %listener.local_addr()?,
        public_url = %config.server.public_url,
        database = %config.database.path.display(),
        "cookfile listening"
    );

    let app = router(AppState::new(store.clone(), config));
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("server error")?;

    store.close().await;
    tracing::info!("shut down cleanly");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::warn!(%error, "can't listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutdown signal received");
}

/// Request span. Logs the path only (never the query string), with capability tokens
/// redacted. `member_id` is filled in by the auth middleware.
fn make_span<B>(request: &Request<B>) -> Span {
    let request_id = request
        .headers()
        .get(&REQUEST_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    tracing::span!(
        Level::INFO,
        "request",
        method = %request.method(),
        path = %auth::redact_path(request.uri().path()),
        request_id,
        member_id = tracing::field::Empty,
    )
}

fn on_response<B>(response: &Response<B>, latency: Duration, _span: &Span) {
    tracing::info!(
        status = response.status().as_u16(),
        latency_ms = u64::try_from(latency.as_millis()).unwrap_or(u64::MAX),
        "response"
    );
}

/// Request IDs are ULIDs, matching the row ID format.
#[derive(Debug, Clone, Copy)]
struct MakeRequestUlid;

impl MakeRequestId for MakeRequestUlid {
    fn make_request_id<B>(&mut self, _request: &Request<B>) -> Option<RequestId> {
        let id = ulid::Ulid::generate().to_string();
        Some(RequestId::new(id.parse().ok()?))
    }
}
