//! Household tools: `get_household`, `update_household` (spec §7.1–7.2).

use axum::http::request::Parts;
use rmcp::handler::server::tool::{Extension, schema_for_output};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{ErrorData, tool, tool_router};

use super::{Cookfile, respond, text};
use crate::core::household::{self, HouseholdUpdate, HouseholdView};

#[tool_router(router = household_router, vis = "pub(super)")]
impl Cookfile {
    #[tool(
        description = "Get the household profile: members, default servings, planned meals, week start, rules (foods to avoid, preferences), and pantry staples. Call this first when planning meals.",
        output_schema = schema_for_output::<HouseholdView>(),
        annotations(title = "Get household", read_only_hint = true, open_world_hint = false)
    )]
    async fn get_household(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        let caller = self.caller(&parts).await?;
        respond(
            "get_household",
            &caller,
            household::profile(&self.state.store, &caller.household).await,
            text::household,
        )
    }

    #[tool(
        description = "Change household settings, rules, or staples. Use when the user states a lasting preference (e.g. 'we don't eat celery', 'we always have rice').",
        output_schema = schema_for_output::<HouseholdView>(),
        annotations(
            title = "Update household",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn update_household(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(update): Parameters<HouseholdUpdate>,
    ) -> Result<CallToolResult, ErrorData> {
        let caller = self.caller(&parts).await?;
        respond(
            "update_household",
            &caller,
            household::update(&self.state.store, &caller.household, update).await,
            text::household,
        )
    }
}
