//! End to end: a real server on a random port, driven by rmcp's MCP client.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tower::ServiceExt as _;

use cookfile::auth;
use cookfile::config::Config;
use cookfile::core::ingredients::Seed;
use cookfile::server::{self, AppState};
use cookfile::store::Store;

const FAJITAS: &str = include_str!("fixtures/sheet-pan-chicken-fajitas.cook");

struct TestServer {
    url: String,
    store: Store,
    state: AppState,
}

impl TestServer {
    async fn start() -> Self {
        let store = Store::open_in_memory().await.unwrap();
        store.migrate().await.unwrap();
        store.apply_seed(&Seed::embedded().unwrap()).await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut config = Config::default();
        config.server.public_url = format!("http://{addr}");
        let state = AppState::new(store.clone(), config);
        let app = server::router(state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            url: format!("http://{addr}"),
            store,
            state,
        }
    }

    /// A new household with one member; returns the member's token.
    async fn member(&self, household: &str) -> String {
        let household = self
            .store
            .create_household(household, "America/Chicago")
            .await
            .unwrap();
        let token = auth::generate_token();
        self.store
            .add_member(&household.id, "Alex", &auth::hash_token(&token))
            .await
            .unwrap();
        token
    }
}

async fn connect(uri: String, bearer: Option<&str>) -> RunningService<RoleClient, ()> {
    let mut config = StreamableHttpClientTransportConfig::with_uri(uri);
    if let Some(token) = bearer {
        config = config.auth_header(token);
    }
    ().serve(StreamableHttpClientTransport::from_config(config))
        .await
        .expect("MCP client connects")
}

async fn call(
    client: &RunningService<RoleClient, ()>,
    tool: &'static str,
    args: Value,
) -> CallToolResult {
    let Value::Object(args) = args else {
        panic!("arguments must be an object")
    };
    client
        .call_tool(CallToolRequestParams::new(tool).with_arguments(args))
        .await
        .unwrap_or_else(|e| panic!("{tool} failed: {e}"))
}

fn text(result: &CallToolResult) -> &str {
    &result.content[0].as_text().expect("text content").text
}

#[tokio::test]
async fn lists_three_tools_with_schemas_and_hints() {
    let server = TestServer::start().await;
    let token = server.member("Home").await;
    let client = connect(format!("{}/mcp", server.url), Some(&token)).await;

    let info = client.peer_info().expect("server info");
    assert_eq!(
        info.server_info.as_ref().map(|i| i.name.as_str()),
        Some("cookfile")
    );
    assert!(
        info.instructions
            .as_deref()
            .unwrap_or("")
            .contains("search_recipes")
    );

    let mut tools = client.list_all_tools().await.unwrap();
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    assert_eq!(names, ["get_recipe", "save_recipe", "search_recipes"]);
    for tool in &tools {
        assert!(
            tool.description.as_deref().is_some_and(|d| d.len() > 40),
            "{}",
            tool.name
        );
        let output = tool.output_schema.as_ref().expect("output schema");
        assert_eq!(output.get("type"), Some(&json!("object")), "{}", tool.name);
        assert!(
            tool.input_schema.get("properties").is_some(),
            "{}",
            tool.name
        );
    }
    let read_only: Vec<Option<bool>> = tools
        .iter()
        .map(|t| t.annotations.as_ref().and_then(|a| a.read_only_hint))
        .collect();
    assert_eq!(read_only, [Some(true), Some(false), Some(true)]);
    let save_props = tools[1].input_schema.get("properties").unwrap();
    assert!(save_props.get("cooklang").is_some());
    assert_eq!(
        tools[1].input_schema.get("required"),
        Some(&json!(["cooklang"]))
    );

    client.cancel().await.unwrap();
}

#[tokio::test]
async fn save_search_and_get_through_mcp() {
    let server = TestServer::start().await;
    let token = server.member("Home").await;
    let client = connect(format!("{}/mcp", server.url), Some(&token)).await;

    let saved = call(&client, "save_recipe", json!({ "cooklang": FAJITAS })).await;
    assert_eq!(saved.is_error, Some(false));
    let structured = saved.structured_content.as_ref().unwrap();
    assert_eq!(structured["slug"], "sheet-pan-chicken-fajitas");
    assert_eq!(structured["created"], true);
    assert_eq!(structured["warnings"], json!([]));
    assert_eq!(
        structured["web_url"],
        format!("{}/r/sheet-pan-chicken-fajitas", server.url)
    );
    assert!(text(&saved).starts_with("Created recipe 'sheet-pan-chicken-fajitas'"));

    let found = call(
        &client,
        "search_recipes",
        json!({ "query": "fajitas", "max_minutes": 45 }),
    )
    .await;
    let structured = found.structured_content.as_ref().unwrap();
    assert_eq!(structured["total_matches"], 1);
    assert_eq!(
        structured["results"][0]["slug"],
        "sheet-pan-chicken-fajitas"
    );
    assert_eq!(structured["results"][0]["conflicts"], json!([]));
    assert!(
        text(&found).contains("- sheet-pan-chicken-fajitas — Sheet Pan Chicken Fajitas · 40 min")
    );

    let recipe = call(
        &client,
        "get_recipe",
        json!({ "slug": "sheet-pan-chicken-fajitas", "servings": 2 }),
    )
    .await;
    let structured = recipe.structured_content.as_ref().unwrap();
    assert_eq!(structured["servings"], 2);
    assert_eq!(structured["base_servings"], 4);
    assert_eq!(structured["ingredients"][0]["quantity"], 0.75);
    assert_eq!(structured["source_text"], Value::Null);
    let summary = text(&recipe);
    assert!(
        summary.starts_with("# Sheet Pan Chicken Fajitas (sheet-pan-chicken-fajitas)"),
        "{summary}"
    );
    assert!(
        summary.contains("- 0.75 lb chicken breast [meat]"),
        "{summary}"
    );
    assert!(summary.contains("4. Roast for 20 minutes"), "{summary}");

    client.cancel().await.unwrap();
}

#[tokio::test]
async fn fixable_problems_are_tool_errors() {
    let server = TestServer::start().await;
    let token = server.member("Home").await;
    let client = connect(format!("{}/mcp", server.url), Some(&token)).await;

    let missing = call(&client, "get_recipe", json!({ "slug": "nope" })).await;
    assert_eq!(missing.is_error, Some(true));
    assert!(missing.structured_content.is_none());
    assert!(text(&missing).contains("No recipe with slug \"nope\""));

    let bad = call(
        &client,
        "save_recipe",
        json!({ "cooklang": "---\ntitle: Toast\nservings: 1\n---\nAdd @{1%tbsp}." }),
    )
    .await;
    assert_eq!(bad.is_error, Some(true));
    assert!(text(&bad).contains("line 5, column 6"), "{}", text(&bad));

    // Arguments that don't match the input schema are tool errors too, naming the valid values.
    let bad_sort = call(&client, "search_recipes", json!({ "sort": "sideways" })).await;
    assert_eq!(bad_sort.is_error, Some(true));
    assert!(
        text(&bad_sort).contains("least_recent"),
        "{}",
        text(&bad_sort)
    );

    client.cancel().await.unwrap();
}

#[tokio::test]
async fn capability_url_works_and_households_are_isolated() {
    let server = TestServer::start().await;
    let home = server.member("Home").await;
    let neighbor = server.member("Neighbors").await;

    let mine = connect(format!("{}/mcp", server.url), Some(&home)).await;
    call(&mine, "save_recipe", json!({ "cooklang": FAJITAS })).await;

    // Capability URL: the token is the path, no header.
    let theirs = connect(format!("{}/mcp/t/{neighbor}", server.url), None).await;
    let found = call(&theirs, "search_recipes", json!({})).await;
    assert_eq!(
        found.structured_content.as_ref().unwrap()["total_matches"],
        0
    );
    let missing = call(
        &theirs,
        "get_recipe",
        json!({ "slug": "sheet-pan-chicken-fajitas" }),
    )
    .await;
    assert_eq!(missing.is_error, Some(true));

    mine.cancel().await.unwrap();
    theirs.cancel().await.unwrap();
}

#[tokio::test]
async fn mcp_requires_a_member_and_an_allowed_host() {
    let server = TestServer::start().await;
    let token = server.member("Home").await;
    let app = server::router(server.state.clone());
    let initialize = |uri: &str, host: &str, token: Option<&str>| {
        let mut request = Request::post(uri)
            .header(header::HOST, host)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream");
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        request
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0", "id": 1, "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": {},
                        "clientInfo": { "name": "test", "version": "0" }
                    }
                })
                .to_string(),
            ))
            .unwrap()
    };

    let status = |request: Request<Body>| {
        let app = app.clone();
        async move { app.oneshot(request).await.unwrap().status() }
    };
    assert_eq!(
        status(initialize("/mcp", "localhost", None)).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status(initialize("/mcp/t/ckf_wrong", "localhost", None)).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status(initialize("/mcp", "evil.example", Some(&token))).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(initialize("/mcp", "localhost", Some(&token))).await,
        StatusCode::OK
    );
}
