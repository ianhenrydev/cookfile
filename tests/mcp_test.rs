//! End to end: a real server on a random port, driven by rmcp's MCP client.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, ServiceExt};
use std::collections::HashMap;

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

/// An MCP client that checks every successful tool result against the tool's
/// declared output schema (spec §17).
struct Mcp {
    client: RunningService<RoleClient, ()>,
    schemas: HashMap<String, Value>,
}

impl std::ops::Deref for Mcp {
    type Target = RunningService<RoleClient, ()>;
    fn deref(&self) -> &Self::Target {
        &self.client
    }
}

impl Mcp {
    async fn call(&self, tool: &'static str, args: Value) -> CallToolResult {
        let Value::Object(args) = args else {
            panic!("arguments must be an object")
        };
        let result = self
            .client
            .call_tool(CallToolRequestParams::new(tool).with_arguments(args))
            .await
            .unwrap_or_else(|e| panic!("{tool} failed: {e}"));
        if result.is_error != Some(true) {
            let structured = result
                .structured_content
                .as_ref()
                .unwrap_or_else(|| panic!("{tool} returned no structured content"));
            let validator = jsonschema::validator_for(&self.schemas[tool]).unwrap();
            let errors: Vec<String> = validator
                .iter_errors(structured)
                .map(|e| format!("{e} at {}", e.instance_path()))
                .collect();
            assert!(
                errors.is_empty(),
                "{tool} output doesn't match its schema: {errors:#?}"
            );
        }
        result
    }

    async fn close(self) {
        self.client.cancel().await.unwrap();
    }
}

async fn connect(uri: String, bearer: Option<&str>) -> Mcp {
    let mut config = StreamableHttpClientTransportConfig::with_uri(uri);
    if let Some(token) = bearer {
        config = config.auth_header(token);
    }
    let client =
        ().serve(StreamableHttpClientTransport::from_config(config))
            .await
            .expect("MCP client connects");
    let schemas = client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|tool| {
            let schema = tool
                .output_schema
                .expect("every tool declares an output schema");
            (tool.name.to_string(), Value::Object((*schema).clone()))
        })
        .collect();
    Mcp { client, schemas }
}

fn text(result: &CallToolResult) -> &str {
    &result.content[0].as_text().expect("text content").text
}

#[tokio::test]
async fn lists_tools_with_schemas_and_hints() {
    let server = TestServer::start().await;
    let token = server.member("Home").await;
    let client = connect(format!("{}/mcp", server.url), Some(&token)).await;

    let info = client.peer_info().expect("server info");
    assert_eq!(
        info.server_info.as_ref().map(|i| i.name.as_str()),
        Some("cookfile")
    );
    let instructions = info.instructions.as_deref().unwrap_or("");
    for tool in [
        "get_household",
        "search_recipes",
        "set_plan",
        "get_plan_ingredients",
        "log_cooked",
    ] {
        assert!(instructions.contains(tool), "instructions mention {tool}");
    }

    let mut tools = client.list_all_tools().await.unwrap();
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    let summary: Vec<(&str, Option<bool>)> = tools
        .iter()
        .map(|t| {
            (
                t.name.as_ref(),
                t.annotations.as_ref().and_then(|a| a.read_only_hint),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("get_history", Some(true)),
            ("get_household", Some(true)),
            ("get_plan", Some(true)),
            ("get_plan_ingredients", Some(true)),
            ("get_recipe", Some(true)),
            ("log_cooked", Some(false)),
            ("save_recipe", Some(false)),
            ("search_recipes", Some(true)),
            ("set_plan", Some(false)),
            ("update_household", Some(false)),
        ]
    );
    for tool in &tools {
        assert!(
            tool.description.as_deref().is_some_and(|d| d.len() > 40),
            "{}",
            tool.name
        );
        let output = tool.output_schema.as_ref().expect("output schema");
        assert_eq!(output.get("type"), Some(&json!("object")), "{}", tool.name);
        assert_eq!(
            tool.input_schema.get("type"),
            Some(&json!("object")),
            "{}",
            tool.name
        );
    }
    // The schemas are strict enough to catch a wrong shape.
    let plan_schema = jsonschema::validator_for(&client.schemas["get_plan"]).unwrap();
    assert!(plan_schema.is_valid(&json!({
        "start": "2026-12-14", "end": "2026-12-20", "entries": [], "unplanned_dates": []
    })));
    assert!(!plan_schema.is_valid(&json!({ "start": "2026-12-14", "entries": [] })));
    assert!(!plan_schema.is_valid(&json!({
        "start": "2026-12-14", "end": "2026-12-20", "entries": [{"date": 5}], "unplanned_dates": []
    })));

    let save = tools.iter().find(|t| t.name == "save_recipe").unwrap();
    assert!(save.input_schema["properties"].get("cooklang").is_some());
    assert_eq!(
        save.input_schema.get("required"),
        Some(&json!(["cooklang"]))
    );

    client.close().await;
}

/// The planning session the skill runs (spec §16), end to end.
#[tokio::test]
async fn a_planning_session() {
    let server = TestServer::start().await;
    let token = server.member("Home").await;
    let client = connect(format!("{}/mcp", server.url), Some(&token)).await;

    let household = client.call("get_household", json!({})).await;
    assert_eq!(
        household.structured_content.as_ref().unwrap()["default_servings"],
        2
    );
    assert!(text(&household).contains("Members: Alex"));

    let updated = client
        .call(
            "update_household",
            json!({
                "add_rules": [
                    {"kind": "avoid_ingredient", "value": "lime", "note": "allergy"},
                    {"kind": "avoid_combination", "value": ["fish", "cheese"]}
                ],
                "add_staples": ["kosher salt", "olive oil"]
            }),
        )
        .await;
    let profile = updated.structured_content.as_ref().unwrap();
    assert_eq!(profile["staples"], json!(["olive oil", "salt"]));
    assert_eq!(profile["rules"][1]["value"], json!(["fish", "cheese"]));
    assert!(
        text(&updated).contains("avoid_ingredient: lime (allergy)"),
        "{}",
        text(&updated)
    );

    let unknown = client
        .call(
            "update_household",
            json!({ "add_staples": ["unobtainium"] }),
        )
        .await;
    assert_eq!(unknown.is_error, Some(true));

    client
        .call("save_recipe", json!({ "cooklang": FAJITAS }))
        .await;
    let planned = client
        .call(
            "set_plan",
            json!({
                "entries": [
                    {"date": "tomorrow", "recipe_slug": "sheet-pan-chicken-fajitas"},
                    {"date": "today", "note": "leftovers"}
                ]
            }),
        )
        .await;
    assert_eq!(planned.is_error, Some(false), "{}", text(&planned));
    let plan = planned.structured_content.as_ref().unwrap();
    assert_eq!(
        plan["entries"][1]["recipe"]["slug"],
        "sheet-pan-chicken-fajitas"
    );
    assert_eq!(plan["entries"][1]["servings"], 2);
    assert_eq!(plan["warnings"][0]["code"], "rule_conflict");
    assert!(text(&planned).contains("[rule_conflict] sheet-pan-chicken-fajitas: Contains 'lime'"));

    let week = client
        .call("get_plan", json!({ "start": "today", "days": 2 }))
        .await;
    let week = week.structured_content.as_ref().unwrap();
    assert_eq!(week["entries"].as_array().unwrap().len(), 2);
    assert_eq!(week["unplanned_dates"], json!([]));

    let list = client
        .call(
            "get_plan_ingredients",
            json!({ "start": "today", "days": 2 }),
        )
        .await;
    let shopping = list.structured_content.as_ref().unwrap();
    assert_eq!(shopping["recipes"], json!(["sheet-pan-chicken-fajitas"]));
    assert_eq!(shopping["excluded_staples"], json!(["olive oil", "salt"]));
    assert_eq!(shopping["aisles"][0]["aisle"], "produce");
    assert!(text(&list).contains("Shopping list for"), "{}", text(&list));
    assert!(
        text(&list).contains("- chicken breast: 0.75 lb"),
        "{}",
        text(&list)
    );
    assert!(text(&list).contains("Staples left out: olive oil, salt"));

    let bad_plan = client
        .call(
            "set_plan",
            json!({ "entries": [{"date": "someday", "note": "x"}] }),
        )
        .await;
    assert_eq!(bad_plan.is_error, Some(true));
    assert!(text(&bad_plan).contains("YYYY-MM-DD"));

    let logged = client
        .call(
            "log_cooked",
            json!({
                "recipe_slug": "sheet-pan-chicken-fajitas",
                "date": "yesterday",
                "rating": 4,
                "notes": "more garlic",
                "mark_tested": true
            }),
        )
        .await;
    let logged = logged.structured_content.as_ref().unwrap();
    assert_eq!(logged["stats"]["times_cooked"], 1);
    assert_eq!(logged["tested"], true);

    let history = client.call("get_history", json!({})).await;
    let entries = &history.structured_content.as_ref().unwrap()["entries"];
    assert_eq!(entries[0]["notes"], "more garlic");
    assert_eq!(entries[0]["logged_by"], "Alex");
    assert!(
        text(&history).contains("Sheet Pan Chicken Fajitas (sheet-pan-chicken-fajitas) · rated 4")
    );

    client.close().await;
}

#[tokio::test]
async fn save_search_and_get_through_mcp() {
    let server = TestServer::start().await;
    let token = server.member("Home").await;
    let client = connect(format!("{}/mcp", server.url), Some(&token)).await;

    let saved = client
        .call("save_recipe", json!({ "cooklang": FAJITAS }))
        .await;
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

    let found = client
        .call(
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

    let recipe = client
        .call(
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

    client.close().await;
}

#[tokio::test]
async fn fixable_problems_are_tool_errors() {
    let server = TestServer::start().await;
    let token = server.member("Home").await;
    let client = connect(format!("{}/mcp", server.url), Some(&token)).await;

    let missing = client.call("get_recipe", json!({ "slug": "nope" })).await;
    assert_eq!(missing.is_error, Some(true));
    assert!(missing.structured_content.is_none());
    assert!(text(&missing).contains("No recipe with slug \"nope\""));

    let bad = client
        .call(
            "save_recipe",
            json!({ "cooklang": "---\ntitle: Toast\nservings: 1\n---\nAdd @{1%tbsp}." }),
        )
        .await;
    assert_eq!(bad.is_error, Some(true));
    assert!(text(&bad).contains("line 5, column 6"), "{}", text(&bad));

    // Arguments that don't match the input schema are tool errors too, naming the valid values.
    let bad_sort = client
        .call("search_recipes", json!({ "sort": "sideways" }))
        .await;
    assert_eq!(bad_sort.is_error, Some(true));
    assert!(
        text(&bad_sort).contains("least_recent"),
        "{}",
        text(&bad_sort)
    );

    client.close().await;
}

#[tokio::test]
async fn capability_url_works_and_households_are_isolated() {
    let server = TestServer::start().await;
    let home = server.member("Home").await;
    let neighbor = server.member("Neighbors").await;

    let mine = connect(format!("{}/mcp", server.url), Some(&home)).await;
    mine.call("save_recipe", json!({ "cooklang": FAJITAS }))
        .await;

    // Capability URL: the token is the path, no header.
    let theirs = connect(format!("{}/mcp/t/{neighbor}", server.url), None).await;
    let found = theirs.call("search_recipes", json!({})).await;
    assert_eq!(
        found.structured_content.as_ref().unwrap()["total_matches"],
        0
    );
    let missing = theirs
        .call("get_recipe", json!({ "slug": "sheet-pan-chicken-fajitas" }))
        .await;
    assert_eq!(missing.is_error, Some(true));

    mine.close().await;
    theirs.close().await;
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
