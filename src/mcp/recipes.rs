//! Recipe tools: `search_recipes`, `get_recipe`, `save_recipe` (spec §7.3–7.5).

use axum::http::request::Parts;
use rmcp::handler::server::tool::{Extension, schema_for_output};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{ErrorData, tool, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Cookfile, respond, text};
use crate::core::cooklang::Origin;
use crate::core::recipes::{self, RecipeView, SaveOutcome, SearchOutcome, Sort};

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

#[tool_router(router = recipe_router, vis = "pub(super)")]
impl Cookfile {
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
