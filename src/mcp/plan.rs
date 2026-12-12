//! Plan and history tools: `get_plan`, `set_plan`, `get_plan_ingredients`,
//! `log_cooked`, `get_history` (spec §7.6–7.10).

use axum::http::request::Parts;
use rmcp::handler::server::tool::{Extension, schema_for_output};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{ErrorData, tool, tool_router};

use super::{Cookfile, respond, text};
use crate::core::aggregate::{self, IngredientsRequest, ShoppingList};
use crate::core::history::{self, HistoryRequest, HistoryView, LogCookedOutcome, LogCookedRequest};
use crate::core::plan::{self, GetPlanRequest, PlanView, SetPlanOutcome, SetPlanRequest};

#[tool_router(router = plan_router, vis = "pub(super)")]
impl Cookfile {
    #[tool(
        description = "Get the meal plan for a date range (default: this week). Shows each day's recipe or note.",
        output_schema = schema_for_output::<PlanView>(),
        annotations(title = "Get plan", read_only_hint = true, open_world_hint = false)
    )]
    async fn get_plan(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<GetPlanRequest>,
    ) -> Result<CallToolResult, ErrorData> {
        let caller = self.caller(&parts).await?;
        respond(
            "get_plan",
            &caller,
            plan::get(self.context(&caller), request).await,
            text::plan,
        )
    }

    #[tool(
        description = "Set meals in the plan. Each entry is a date + meal with either a recipe slug or a note (e.g. 'leftovers', 'eat out'). Use mode 'replace_range' to clear the range first.",
        output_schema = schema_for_output::<SetPlanOutcome>(),
        annotations(
            title = "Set plan",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn set_plan(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<SetPlanRequest>,
    ) -> Result<CallToolResult, ErrorData> {
        let caller = self.caller(&parts).await?;
        respond(
            "set_plan",
            &caller,
            plan::set(self.context(&caller), request).await,
            text::plan_set,
        )
    }

    #[tool(
        description = "Get the combined ingredient list for planned recipes in a date range, scaled to planned servings, grouped by aisle. Staples are excluded unless include_staples is true. Use this to build the shopping list.",
        output_schema = schema_for_output::<ShoppingList>(),
        annotations(
            title = "Get plan ingredients",
            read_only_hint = true,
            open_world_hint = false
        )
    )]
    async fn get_plan_ingredients(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<IngredientsRequest>,
    ) -> Result<CallToolResult, ErrorData> {
        let caller = self.caller(&parts).await?;
        let result = aggregate::plan_ingredients(self.context(&caller), request).await;
        if let Ok(list) = &result {
            // The unmatched rate sizes Phase 1's ingredient work (spec §20).
            tracing::info!(
                request_id = caller.request_id.as_str(),
                items = list.item_count(),
                unmatched = list.unmatched.len(),
                "shopping list"
            );
        }
        respond("get_plan_ingredients", &caller, result, text::shopping_list)
    }

    #[tool(
        description = "Record that a recipe was cooked, with an optional 1–5 rating and notes. Set mark_tested when the household has actually cooked it and it worked.",
        output_schema = schema_for_output::<LogCookedOutcome>(),
        annotations(
            title = "Log cooked",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn log_cooked(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<LogCookedRequest>,
    ) -> Result<CallToolResult, ErrorData> {
        let caller = self.caller(&parts).await?;
        respond(
            "log_cooked",
            &caller,
            history::log(self.context(&caller), &caller.member_id, request).await,
            text::logged,
        )
    }

    #[tool(
        description = "Get what the household cooked recently, or the full history of one recipe. Use for variety ('avoid repeats') and favorites.",
        output_schema = schema_for_output::<HistoryView>(),
        annotations(title = "Get history", read_only_hint = true, open_world_hint = false)
    )]
    async fn get_history(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<HistoryRequest>,
    ) -> Result<CallToolResult, ErrorData> {
        let caller = self.caller(&parts).await?;
        respond(
            "get_history",
            &caller,
            history::history(self.context(&caller), request).await,
            text::history,
        )
    }
}
