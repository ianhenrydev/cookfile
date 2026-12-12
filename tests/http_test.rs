//! HTTP tests: the real router (health, request IDs) and the auth middleware.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::middleware::from_fn_with_state;
use axum::routing::get;
use http_body_util::BodyExt;
use tower::ServiceExt;

use cookfile::auth::{self, AuthedMember};
use cookfile::config::Config;
use cookfile::server::{self, AppState};
use cookfile::store::Store;

async fn state_with(config: Config) -> AppState {
    let store = Store::open_in_memory().await.unwrap();
    store.migrate().await.unwrap();
    AppState::new(store, config)
}

async fn state() -> AppState {
    state_with(Config::default()).await
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8(body.to_vec()).unwrap())
}

fn get_req(uri: &str) -> Request<Body> {
    Request::get(uri).body(Body::empty()).unwrap()
}

fn bearer(uri: &str, token: &str) -> Request<Body> {
    Request::get(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn healthz_is_ok_and_sets_request_id() {
    let app = server::router(state().await);
    let (status, headers, body) = send(&app, get_req("/healthz")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "ok\n");
    let id = headers["x-request-id"].to_str().unwrap();
    assert_eq!(id.len(), 26, "ULID request id, got {id}");
}

#[tokio::test]
async fn client_request_id_is_echoed() {
    let app = server::router(state().await);
    let request = Request::get("/healthz")
        .header("x-request-id", "abc-123")
        .body(Body::empty())
        .unwrap();
    let (_, headers, _) = send(&app, request).await;
    assert_eq!(headers["x-request-id"], "abc-123");
}

#[tokio::test]
async fn healthz_reports_database_down() {
    let state = state().await;
    state.store.close().await;
    let app = server::router(state);
    let (status, _, _) = send(&app, get_req("/healthz")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn unknown_routes_are_404() {
    let app = server::router(state().await);
    let (status, _, _) = send(&app, get_req("/nope")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A router with protected routes shaped like the real ones (MCP arrives in M2).
fn protected_app(state: AppState) -> Router {
    async fn whoami(member: AuthedMember) -> String {
        format!(
            "{}|{}|{}",
            member.name, member.household_id, member.member_id
        )
    }
    Router::new()
        .route("/mcp", get(whoami))
        .route("/mcp/t/{token}", get(whoami))
        .route_layer(from_fn_with_state(state.clone(), auth::require_member))
        .with_state(state)
}

async fn add_member(state: &AppState, name: &str) -> (String, String, String) {
    let household = state.store.create_household("H", "UTC").await.unwrap();
    let token = auth::generate_token();
    let member = state
        .store
        .add_member(&household.id, name, &auth::hash_token(&token))
        .await
        .unwrap();
    (token, member.id, household.id)
}

#[tokio::test]
async fn bearer_token_authenticates_member() {
    let state = state().await;
    let (token, member_id, household_id) = add_member(&state, "Alex").await;
    let app = protected_app(state);
    let (status, _, body) = send(&app, bearer("/mcp", &token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, format!("Alex|{household_id}|{member_id}"));
}

#[tokio::test]
async fn capability_url_authenticates_member() {
    let state = state().await;
    let (token, _, _) = add_member(&state, "Sam").await;
    let app = protected_app(state);
    let (status, _, body) = send(&app, get_req(&format!("/mcp/t/{token}"))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.starts_with("Sam|"), "{body}");
}

#[tokio::test]
async fn missing_or_unknown_token_is_401_with_challenge() {
    let state = state().await;
    add_member(&state, "Alex").await;
    let app = protected_app(state);

    let (status, headers, _) = send(&app, get_req("/mcp")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        headers[header::WWW_AUTHENTICATE],
        "Bearer realm=\"cookfile\""
    );

    let (status, _, _) = send(&app, bearer("/mcp", &auth::generate_token())).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, _) = send(&app, get_req(&format!("/mcp/t/{}", auth::generate_token()))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn revoked_token_is_401() {
    let state = state().await;
    let (token, member_id, _) = add_member(&state, "Alex").await;
    state.store.revoke_member(&member_id).await.unwrap();
    let app = protected_app(state);
    let (status, _, _) = send(&app, bearer("/mcp", &token)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn rate_limit_is_per_member_and_returns_retry_after() {
    let mut config = Config::default();
    config.limits.requests_per_minute = 2;
    let state = state_with(config).await;
    let (alex, _, _) = add_member(&state, "Alex").await;
    let (sam, _, _) = add_member(&state, "Sam").await;
    let app = protected_app(state);

    for _ in 0..2 {
        let (status, _, _) = send(&app, bearer("/mcp", &alex)).await;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, headers, _) = send(&app, bearer("/mcp", &alex)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = headers[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=30).contains(&retry), "Retry-After {retry}");

    let (status, _, _) = send(&app, bearer("/mcp", &sam)).await;
    assert_eq!(status, StatusCode::OK, "other members are unaffected");
}
