//! The MCP server (spec §7): Streamable HTTP, stateless, behind member auth.
//!
//! Each tool returns a compact text summary in `content` for the model and the
//! full result in `structuredContent`, matching its declared `outputSchema`.
//! Problems the caller can fix come back as `isError: true` results that say how
//! to fix them; protocol errors are for server faults.

mod text;

use std::sync::Arc;

use axum::http::request::Parts;
use rmcp::handler::server::tool::{Extension, schema_for_output};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::auth::AuthedMember;
use crate::core::cooklang::Origin;
use crate::core::recipes::{self, Context, RecipeView, SaveOutcome, SearchOutcome, Sort};
use crate::core::{self, Error};
use crate::server::{AppState, REQUEST_ID_HEADER};
use crate::store::Household;

/// The tower service mounted at `/mcp` and `/mcp/t/{token}`.
pub type McpService = StreamableHttpService<Cookfile, NeverSessionManager>;

const INSTRUCTIONS: &str = "Cookfile is this household's recipe box. Call search_recipes \
before inventing a new recipe, get_recipe to read one (scaled to the servings you need), and \
save_recipe to store new or edited recipes as Cooklang. Results flag conflicts with household \
rules rather than hiding those recipes; you decide what to do about them.";

/// Build the MCP service. Stateless: every request stands alone, so any instance
/// can serve it and nothing is kept between requests.
pub fn service(state: AppState) -> McpService {
    let mut hosts: Vec<String> = ["localhost", "127.0.0.1", "::1"].map(String::from).into();
    if let Some(host) = url_host(&state.config.server.public_url)
        && !hosts.contains(&host)
    {
        hosts.push(host);
    }
    // JSON escaping can grow the Cooklang text several times over; leave room for it
    // so oversized recipes get save_recipe's fixable error rather than a bare 413.
    let max_body = state
        .config
        .limits
        .max_recipe_bytes
        .saturating_mul(6)
        .saturating_add(64 * 1024);
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_allowed_hosts(hosts)
        .with_max_request_body_bytes(max_body);
    StreamableHttpService::new(
        move || Ok(Cookfile::new(state.clone())),
        Arc::new(NeverSessionManager::default()),
        config,
    )
}

/// The host of an `http(s)://host[:port]/...` URL, for Host-header validation.
fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next()?
    } else {
        authority.split(':').next()?
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// The MCP handler. One is built per request.
#[derive(Debug, Clone)]
pub struct Cookfile {
    state: AppState,
}

// ------------------------------------------------------------------ inputs

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct SearchInput {
    /// Words to match in titles, descriptions, ingredients, tags, and steps.
    #[serde(default)]
    pub query: Option<String>,
    /// Only recipes with all of these tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Only recipes using all of these ingredients.
    #[serde(default)]
    pub includes_ingredients: Vec<String>,
    /// Leave out recipes using any of these ingredients.
    #[serde(default)]
    pub excludes_ingredients: Vec<String>,
    /// Only recipes with a total time of at most this many minutes.
    #[serde(default)]
    pub max_minutes: Option<u32>,
    /// Only recipes not cooked in the last N days (never-cooked recipes match).
    #[serde(default)]
    pub not_cooked_in_days: Option<u32>,
    /// Only recipes the household has cooked and marked as tested.
    #[serde(default)]
    pub tested_only: bool,
    /// `relevance` (default with `query`), `least_recent`, `top_rated`, or `newest` (default without `query`).
    #[serde(default)]
    pub sort: Option<Sort>,
    /// Results to return: default 10, max 25.
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct GetInput {
    /// The recipe's slug, from search_recipes.
    pub slug: String,
    /// Scale ingredient amounts to this many servings (1-100).
    #[serde(default)]
    pub servings: Option<u32>,
    /// Include the raw Cooklang text, e.g. to edit and re-save it.
    #[serde(default)]
    pub include_source: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum OriginInput {
    Original,
    Generated,
    Imported,
}

impl From<OriginInput> for Origin {
    fn from(origin: OriginInput) -> Self {
        match origin {
            OriginInput::Original => Origin::Original,
            OriginInput::Generated => Origin::Generated,
            OriginInput::Imported => Origin::Imported,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct SaveInput {
    /// The whole recipe as Cooklang, starting with YAML front matter.
    pub cooklang: String,
    /// Omit to create a new recipe. Set to update that recipe in place.
    #[serde(default)]
    pub slug: Option<String>,
    /// `original` (the household's own), `generated` (written by an assistant), or
    /// `imported` (from the web or a book). Overrides the front matter's `source`.
    #[serde(default)]
    pub origin: Option<OriginInput>,
    /// Where an imported recipe came from. Overrides the front matter's `source`.
    #[serde(default)]
    pub source_url: Option<String>,
}

// ------------------------------------------------------------------ tools

#[tool_router]
impl Cookfile {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    #[tool(
        description = "Search the household's saved recipes by text, tags, ingredients, cook time, and recency. Use before inventing new recipes. Results show when each was last cooked, its rating, and any conflicts with household rules.",
        output_schema = schema_for_output::<SearchOutcome>(),
        annotations(title = "Search recipes", read_only_hint = true, open_world_hint = false)
    )]
    async fn search_recipes(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<SearchInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let caller = self.caller(&parts).await?;
        let request = recipes::SearchRequest {
            query: input.query,
            tags: input.tags,
            includes_ingredients: input.includes_ingredients,
            excludes_ingredients: input.excludes_ingredients,
            max_minutes: input.max_minutes,
            not_cooked_in_days: input.not_cooked_in_days,
            tested_only: input.tested_only,
            sort: input.sort,
            limit: input.limit,
        };
        respond(
            "search_recipes",
            &caller,
            recipes::search(self.context(&caller), request).await,
            text::search,
        )
    }

    #[tool(
        description = "Get one recipe with structured ingredients and steps, optionally scaled to a number of servings. Set include_source to get the raw Cooklang text for editing.",
        output_schema = schema_for_output::<RecipeView>(),
        annotations(title = "Get recipe", read_only_hint = true, open_world_hint = false)
    )]
    async fn get_recipe(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<GetInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let caller = self.caller(&parts).await?;
        let request = recipes::GetRequest {
            slug: input.slug,
            servings: input.servings,
            include_source: input.include_source,
        };
        respond(
            "get_recipe",
            &caller,
            recipes::get(self.context(&caller), request).await,
            text::recipe,
        )
    }

    #[tool(
        description = "Create or update a recipe from Cooklang text. Use Cooklang markup: @ingredient{qty%unit}, #cookware{}, ~{time%unit}, with YAML front matter for title, servings, time, tags, source. Write steps in your own words; for recipes from the web, keep the URL in `source`. Returns warnings to fix (unknown ingredients, rule conflicts).",
        output_schema = schema_for_output::<SaveOutcome>(),
        annotations(
            title = "Save recipe",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn save_recipe(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<SaveInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let caller = self.caller(&parts).await?;
        let request = recipes::SaveRequest {
            cooklang: input.cooklang,
            slug: input.slug,
            origin: input.origin.map(Origin::from),
            source_url: input.source_url,
        };
        let max_bytes = self.state.config.limits.max_recipe_bytes;
        respond(
            "save_recipe",
            &caller,
            recipes::save(self.context(&caller), request, max_bytes).await,
            text::saved,
        )
    }
}

#[tool_handler]
impl ServerHandler for Cookfile {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("cookfile", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}

/// Who is calling. rmcp runs tools outside the HTTP request's span, so tool logs
/// carry the request and member IDs themselves.
#[derive(Debug)]
struct Caller {
    household: Household,
    member_id: String,
    request_id: String,
}

impl Cookfile {
    /// The caller's member and household. The auth middleware guarantees a member is
    /// present; fail closed if it isn't.
    async fn caller(&self, parts: &Parts) -> Result<Caller, ErrorData> {
        let request_id = parts
            .headers
            .get(&REQUEST_ID_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let Some(member) = parts.extensions.get::<AuthedMember>() else {
            tracing::error!(
                request_id,
                "MCP request reached a tool without an authenticated member"
            );
            return Err(ErrorData::internal_error("not authenticated", None));
        };
        match self.state.store.get_household(&member.household_id).await {
            Ok(Some(household)) => Ok(Caller {
                household,
                member_id: member.member_id.clone(),
                request_id,
            }),
            Ok(None) => {
                tracing::error!(
                    request_id,
                    member_id = %member.member_id,
                    household_id = %member.household_id,
                    "member's household is missing"
                );
                Err(ErrorData::internal_error("household not found", None))
            }
            Err(error) => {
                tracing::error!(request_id, member_id = %member.member_id, %error, "loading household failed");
                Err(ErrorData::internal_error("internal error", None))
            }
        }
    }

    fn context<'a>(&'a self, caller: &'a Caller) -> Context<'a> {
        Context {
            store: &self.state.store,
            household: &caller.household,
            public_url: &self.state.config.server.public_url,
        }
    }
}

/// Turn a core result into a tool result: text summary plus structured content,
/// a fixable `isError` result, or a protocol error for server faults.
fn respond<T: Serialize>(
    tool: &'static str,
    caller: &Caller,
    result: core::Result<T>,
    summarize: fn(&T) -> String,
) -> Result<CallToolResult, ErrorData> {
    let (request_id, member_id) = (caller.request_id.as_str(), caller.member_id.as_str());
    match result {
        Ok(value) => {
            let structured = serde_json::to_value(&value).map_err(|error| {
                tracing::error!(tool, request_id, member_id, %error, "serializing tool result failed");
                ErrorData::internal_error("internal error", None)
            })?;
            tracing::info!(tool, request_id, member_id, "tool call");
            let mut result = CallToolResult::success(vec![ContentBlock::text(summarize(&value))]);
            result.structured_content = Some(structured);
            Ok(result)
        }
        Err(Error::Fixable(reason)) => {
            tracing::info!(tool, request_id, member_id, %reason, "tool call rejected");
            Ok(CallToolResult::error(vec![ContentBlock::text(reason)]))
        }
        Err(Error::Internal(error)) => {
            tracing::error!(
                tool,
                request_id,
                member_id,
                error = format!("{error:#}"),
                "tool call failed"
            );
            Err(ErrorData::internal_error("internal error", None))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::url_host;

    #[test]
    fn hosts_from_public_urls() {
        assert_eq!(
            url_host("https://cook.example.com").as_deref(),
            Some("cook.example.com")
        );
        assert_eq!(
            url_host("http://Cook.Example.com:8080/x").as_deref(),
            Some("cook.example.com")
        );
        assert_eq!(url_host("http://[::1]:8080").as_deref(), Some("::1"));
        assert_eq!(url_host("http://user@host:1").as_deref(), Some("host"));
        assert_eq!(url_host("nonsense"), None);
    }
}
