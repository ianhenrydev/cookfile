//! The MCP server (spec §7): Streamable HTTP, stateless, behind member auth.
//!
//! Each tool returns a compact text summary in `content` for the model and the
//! full result in `structuredContent`, matching its declared `outputSchema`.
//! Problems the caller can fix come back as `isError: true` results that say how
//! to fix them; protocol errors are for server faults.

mod household;
mod plan;
mod recipes;
mod text;

use std::sync::Arc;

use axum::http::request::Parts;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, ServerHandler, tool_handler};
use serde::Serialize;

use crate::auth::AuthedMember;
use crate::core::recipes::Context;
use crate::core::{self, Error};
use crate::server::{AppState, REQUEST_ID_HEADER};
use crate::store::Household;

/// The tower service mounted at `/mcp` and `/mcp/t/{token}`.
pub type McpService = StreamableHttpService<Cookfile, NeverSessionManager>;

const INSTRUCTIONS: &str = "Cookfile is this household's recipe box, meal plan, and cooking \
history. Start with get_household for servings, rules, and staples. To plan: check get_history \
for recent meals, search_recipes before inventing a recipe, save_recipe for new ones (Cooklang), \
then set_plan, and get_plan_ingredients for the shopping list. get_recipe reads a recipe scaled to the servings you need; log_cooked records \
what was made. Results flag conflicts with household rules rather than hiding those recipes; \
you decide what to do about them.";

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

impl Cookfile {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    /// Every tool, from each area's router.
    fn tools() -> ToolRouter<Self> {
        Self::household_router() + Self::recipe_router() + Self::plan_router()
    }
}

#[tool_handler(router = Self::tools())]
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
