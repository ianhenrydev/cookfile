//! Recipe operations behind `save_recipe`, `get_recipe`, and `search_recipes` (spec §7.3–7.5).
//!
//! The output types here are the tools' `structuredContent` contract, and the web
//! recipe page renders [`RecipeView`] too.

use std::collections::{HashMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::cooklang::{self, Origin};
use super::ingredients::{IngredientIndex, IngredientNames, Term, normalize_name};
use super::rules::{Conflict, RuleSet};
use super::scaling::{scale, tidy};
use super::{Error, Result, dates, slug};
use crate::store::{
    Candidate, Household, IngredientRow, NewIngredient, RecipeWrite, SaveTarget, SearchFilters,
    Store,
};

/// Largest `servings` a caller may ask for.
pub const MAX_SERVINGS: u32 = 100;
/// Default and maximum number of search results (spec §7.0).
pub const DEFAULT_LIMIT: u32 = 10;
pub const MAX_LIMIT: u32 = 25;

/// What every operation needs: where to read, whose data, and how to build links.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    pub store: &'a Store,
    pub household: &'a Household,
    pub public_url: &'a str,
}

/// `{public_url}/r/{slug}`, with `?servings=N` when it differs from the recipe's own.
pub fn web_url(public_url: &str, slug: &str, servings: Option<u32>) -> String {
    match servings {
        Some(n) => format!("{public_url}/r/{slug}?servings={n}"),
        None => format!("{public_url}/r/{slug}"),
    }
}

// ------------------------------------------------------------------ save

#[derive(Debug, Clone, Default)]
pub struct SaveRequest {
    pub cooklang: String,
    /// Update this recipe; `None` creates a new one.
    pub slug: Option<String>,
    /// Overrides the front matter's `source`.
    pub origin: Option<Origin>,
    pub source_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WarningView {
    /// Machine-readable kind, e.g. `unmatched_ingredient`, `rule_conflict`, `missing_time`.
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SaveOutcome {
    pub slug: String,
    /// True for a new recipe, false for an update.
    pub created: bool,
    pub ingredient_count: usize,
    pub step_count: usize,
    pub warnings: Vec<WarningView>,
    pub web_url: String,
}

/// Parse, validate, match ingredients, and store a recipe (spec §6 save transaction).
pub async fn save(ctx: Context<'_>, request: SaveRequest, max_bytes: usize) -> Result<SaveOutcome> {
    if request.cooklang.len() > max_bytes {
        return Err(Error::Fixable(format!(
            "The recipe is {} bytes; the limit is {max_bytes}. Shorten it (steps in your own words, no life story).",
            request.cooklang.len()
        )));
    }
    let target_slug = request
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let existing = match target_slug {
        Some(s) => Some(
            ctx.store
                .get_recipe(&ctx.household.id, s)
                .await?
                .ok_or_else(|| not_found(s))?,
        ),
        None => None,
    };

    let parsed = cooklang::parse(&request.cooklang)?;
    let index = ctx.store.ingredient_index().await?;

    let origin = request
        .origin
        .or(parsed.origin)
        .or_else(|| existing.as_ref().and_then(|e| Origin::parse(&e.origin)))
        .unwrap_or(Origin::Original);
    let source_url = request
        .source_url
        .map(|u| u.trim().to_owned())
        .filter(|u| !u.is_empty())
        .or(parsed.source_url.clone())
        .or_else(|| existing.as_ref().and_then(|e| e.source_url.clone()));
    if let Some(url) = &source_url
        && !(url.starts_with("https://") || url.starts_with("http://"))
    {
        return Err(Error::Fixable(format!(
            "source_url must be an http(s) URL (got {url:?})."
        )));
    }
    let tested = parsed
        .tested
        .or(existing.as_ref().map(|e| e.tested))
        .unwrap_or(false);

    let mut warnings: Vec<WarningView> = parsed
        .warnings
        .iter()
        .map(|w| WarningView {
            code: w.code.to_owned(),
            message: w.message.clone(),
        })
        .collect();

    let mut ingredients = Vec::with_capacity(parsed.ingredients.len());
    let mut names = Vec::with_capacity(parsed.ingredients.len());
    let mut fts_ingredients = Vec::new();
    let mut warned_unmatched = HashSet::new();
    for ingredient in &parsed.ingredients {
        let normalized = normalize_name(&ingredient.raw_name);
        let canonical = index.lookup_normalized(&normalized).cloned();
        fts_ingredients.push(ingredient.raw_name.clone());
        match &canonical {
            Some(c) => fts_ingredients.push(c.name.clone()),
            None => {
                if warned_unmatched.insert(normalized.clone()) {
                    warnings.push(unmatched_warning(&index, &ingredient.raw_name));
                }
            }
        }
        names.push(IngredientNames {
            normalized: normalized.clone(),
            canonical: canonical.as_ref().map(|c| normalize_name(&c.name)),
        });
        ingredients.push(NewIngredient {
            raw_name: ingredient.raw_name.clone(),
            normalized_name: normalized,
            ingredient_id: canonical.map(|c| c.id),
            quantity: ingredient.quantity,
            quantity_text: ingredient.quantity_text.clone(),
            unit: ingredient.unit.clone(),
            note: ingredient.note.clone(),
            fixed: ingredient.fixed,
        });
    }

    let rules = RuleSet::new(ctx.store.household_rules(&ctx.household.id).await?, &index);
    for conflict in rules.conflicts(&names) {
        warnings.push(WarningView {
            code: "rule_conflict".into(),
            message: conflict.message,
        });
    }

    let mut body: Vec<&str> = parsed.steps.iter().map(|s| s.text.as_str()).collect();
    body.extend(parsed.notes.iter().map(String::as_str));
    let write = RecipeWrite {
        title: parsed.title.clone(),
        description: parsed.description.clone(),
        source_text: request.cooklang.clone(),
        servings: i64::from(parsed.servings),
        total_minutes: parsed.total_minutes.map(i64::from),
        origin: origin.as_str().to_owned(),
        source_url,
        tested,
        ingredients,
        tags: parsed.tags.clone(),
        fts_ingredients: fts_ingredients.join("; "),
        fts_body: body.join("\n"),
    };
    let target = match target_slug {
        Some(s) => SaveTarget::Update { slug: s.to_owned() },
        None => SaveTarget::Create {
            base_slug: slug::slugify(&parsed.title),
        },
    };
    let saved = ctx
        .store
        .save_recipe(&ctx.household.id, &target, &write)
        .await?
        .ok_or_else(|| not_found(target_slug.unwrap_or_default()))?;

    let rows = ctx.store.recipe_ingredients(&saved.id).await?;
    Ok(SaveOutcome {
        web_url: web_url(ctx.public_url, &saved.slug, None),
        slug: saved.slug,
        created: saved.created,
        ingredient_count: merge_ingredients(&rows).len(),
        step_count: parsed.steps.len(),
        warnings,
    })
}

fn not_found(slug: &str) -> Error {
    Error::Fixable(format!(
        "No recipe with slug {slug:?}. Use search_recipes to find slugs, or omit slug to create a new recipe."
    ))
}

fn unmatched_warning(index: &IngredientIndex, raw_name: &str) -> WarningView {
    let message = match index.closest(raw_name) {
        Some(closest) => format!(
            "'{raw_name}' has no canonical match; closest: '{closest}'. If they're the same thing, write '{closest}'. Otherwise it will appear in lists by its raw name."
        ),
        None => {
            format!("'{raw_name}' has no canonical match. It will appear in lists by its raw name.")
        }
    };
    WarningView {
        code: "unmatched_ingredient".into(),
        message,
    }
}

// ------------------------------------------------------------------ get

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct IngredientView {
    /// Name as written in the recipe.
    pub name: String,
    /// Scaled numeric amount; absent for text amounts ("some") and ranges.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quantity: Option<f64>,
    /// The amount as written, when it isn't a plain number ("some", "2-3").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quantity_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Canonical ingredient, when matched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canonical: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aisle: Option<String>,
    /// The household keeps this on hand.
    #[serde(default, skip_serializing_if = "is_false")]
    pub staple: bool,
    /// The amount doesn't scale with servings.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fixed: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TimerView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quantity: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StepView {
    pub n: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    pub text: String,
    pub timers: Vec<TimerView>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StatsView {
    pub times_cooked: i64,
    /// `YYYY-MM-DD`.
    pub last_cooked: Option<String>,
    pub avg_rating: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecipeView {
    pub slug: String,
    pub title: String,
    pub description: Option<String>,
    /// Servings the amounts below are scaled to.
    pub servings: u32,
    /// Servings the recipe is written for.
    pub base_servings: u32,
    pub total_minutes: Option<u32>,
    pub tags: Vec<String>,
    /// `original`, `generated`, or `imported`.
    pub origin: String,
    pub source_url: Option<String>,
    /// The household has cooked it and it worked.
    pub tested: bool,
    pub ingredients: Vec<IngredientView>,
    pub cookware: Vec<String>,
    pub steps: Vec<StepView>,
    /// Text blocks that aren't steps.
    pub notes: Vec<String>,
    pub stats: StatsView,
    /// Household rules this recipe breaks.
    pub conflicts: Vec<Conflict>,
    pub web_url: String,
    /// Raw Cooklang, only when `include_source` was set.
    pub source_text: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct GetRequest {
    pub slug: String,
    pub servings: Option<u32>,
    pub include_source: bool,
}

/// One recipe, scaled to `servings` if given.
pub async fn get(ctx: Context<'_>, request: GetRequest) -> Result<RecipeView> {
    let slug = request.slug.trim();
    let row = ctx
        .store
        .get_recipe(&ctx.household.id, slug)
        .await?
        .ok_or_else(|| not_found(slug))?;
    let parsed = cooklang::parse(&row.source_text).map_err(|e| {
        Error::Internal(anyhow::anyhow!(
            "stored recipe {} no longer parses: {e}",
            row.slug
        ))
    })?;

    let base = u32::try_from(row.servings).unwrap_or(1).max(1);
    let servings = match request.servings {
        Some(n) if (1..=MAX_SERVINGS).contains(&n) => n,
        Some(n) => {
            return Err(Error::Fixable(format!(
                "servings must be between 1 and {MAX_SERVINGS} (got {n})."
            )));
        }
        None => base,
    };
    let factor = f64::from(servings) / f64::from(base);

    let rows = ctx.store.recipe_ingredients(&row.id).await?;
    let staples = ctx.store.staple_ids(&ctx.household.id).await?;
    let index = ctx.store.ingredient_index().await?;
    let rules = RuleSet::new(ctx.store.household_rules(&ctx.household.id).await?, &index);
    let conflicts = rules.conflicts(&names_of(&rows));

    let ingredients = merge_ingredients(&rows)
        .into_iter()
        .map(|m| IngredientView {
            quantity: m.quantity.map(|q| {
                if m.fixed {
                    tidy(q)
                } else {
                    scale(q, m.unit.as_deref(), factor)
                }
            }),
            quantity_text: if m.quantity.is_none() {
                m.quantity_text
            } else {
                None
            },
            staple: m.ingredient_id.is_some_and(|id| staples.contains(&id)),
            name: m.name,
            unit: m.unit,
            note: m.note,
            canonical: m.canonical,
            aisle: m.aisle,
            fixed: m.fixed,
        })
        .collect();

    let stats = ctx.store.recipe_stats(&row.id).await?;
    Ok(RecipeView {
        web_url: web_url(
            ctx.public_url,
            &row.slug,
            (servings != base).then_some(servings),
        ),
        slug: row.slug,
        title: row.title,
        description: row.description,
        servings,
        base_servings: base,
        total_minutes: row.total_minutes.and_then(|m| u32::try_from(m).ok()),
        tags: ctx.store.recipe_tags(&row.id).await?,
        origin: row.origin,
        source_url: row.source_url,
        tested: row.tested,
        ingredients,
        cookware: parsed.cookware,
        steps: parsed
            .steps
            .into_iter()
            .map(|s| StepView {
                n: s.n,
                section: s.section,
                text: s.text,
                timers: s
                    .timers
                    .into_iter()
                    .map(|t| TimerView {
                        name: t.name,
                        quantity: t.quantity,
                        unit: t.unit,
                    })
                    .collect(),
            })
            .collect(),
        notes: parsed.notes,
        stats: StatsView {
            times_cooked: stats.times_cooked,
            last_cooked: stats.last_cooked,
            avg_rating: stats.avg_rating,
        },
        conflicts,
        source_text: request.include_source.then_some(row.source_text),
    })
}

pub(crate) fn names_of(rows: &[IngredientRow]) -> Vec<IngredientNames> {
    rows.iter()
        .map(|r| IngredientNames {
            normalized: r.normalized_name.clone(),
            canonical: r.canonical_name.as_deref().map(normalize_name),
        })
        .collect()
}

/// An ingredient line after combining repeat mentions.
#[derive(Debug, Clone, PartialEq)]
struct Merged {
    name: String,
    normalized: String,
    unit: Option<String>,
    quantity: Option<f64>,
    quantity_text: Option<String>,
    note: Option<String>,
    canonical: Option<String>,
    aisle: Option<String>,
    ingredient_id: Option<i64>,
    fixed: bool,
}

/// Combine repeat mentions of an ingredient, as Cooklang's ingredient list does:
/// numeric amounts with the same name and unit add up; a bare mention (`@salt{}`)
/// folds into any other mention of that name; text amounts stay separate.
fn merge_ingredients(rows: &[IngredientRow]) -> Vec<Merged> {
    let mut out: Vec<Merged> = Vec::new();
    for row in rows {
        let same_name = |m: &Merged| m.normalized == row.normalized_name;
        if let Some(q) = row.quantity {
            if let Some(m) = out.iter_mut().find(|m| {
                same_name(m) && m.unit == row.unit && m.fixed == row.fixed && m.quantity.is_some()
            }) {
                m.quantity = m.quantity.map(|existing| existing + q);
                if m.note.is_none() {
                    m.note.clone_from(&row.note);
                }
                continue;
            }
            if let Some(m) = out
                .iter_mut()
                .find(|m| same_name(m) && m.quantity.is_none() && m.quantity_text.is_none())
            {
                m.quantity = Some(q);
                m.unit.clone_from(&row.unit);
                m.fixed = row.fixed;
                continue;
            }
        } else if row.quantity_text.is_none()
            && let Some(m) = out.iter_mut().find(|m| same_name(m))
        {
            if m.note.is_none() {
                m.note.clone_from(&row.note);
            }
            continue;
        }
        out.push(Merged {
            name: row.raw_name.clone(),
            normalized: row.normalized_name.clone(),
            unit: row.unit.clone(),
            quantity: row.quantity,
            quantity_text: row.quantity_text.clone(),
            note: row.note.clone(),
            canonical: row.canonical_name.clone(),
            aisle: row.aisle.clone(),
            ingredient_id: row.ingredient_id,
            fixed: row.fixed,
        });
    }
    out
}

// ------------------------------------------------------------------ search

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    /// Best text match first. The default when `query` is set.
    Relevance,
    /// Never cooked first, then longest since last cooked.
    LeastRecent,
    /// Highest average rating first.
    TopRated,
    /// Most recently added first. The default without `query`.
    #[default]
    Newest,
}

#[derive(Debug, Clone, Default)]
pub struct SearchRequest {
    pub query: Option<String>,
    pub tags: Vec<String>,
    pub includes_ingredients: Vec<String>,
    pub excludes_ingredients: Vec<String>,
    pub max_minutes: Option<u32>,
    pub not_cooked_in_days: Option<u32>,
    pub tested_only: bool,
    pub sort: Option<Sort>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SearchHit {
    pub slug: String,
    pub title: String,
    pub total_minutes: Option<u32>,
    pub servings: u32,
    pub tags: Vec<String>,
    pub tested: bool,
    pub times_cooked: i64,
    /// `YYYY-MM-DD`.
    pub last_cooked: Option<String>,
    pub avg_rating: Option<f64>,
    /// Household rules this recipe breaks. Shown, not hidden: you decide.
    pub conflicts: Vec<Conflict>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SearchOutcome {
    pub results: Vec<SearchHit>,
    /// Matches before `limit` was applied.
    pub total_matches: usize,
}

/// Search the household's non-archived recipes.
pub async fn search(ctx: Context<'_>, request: SearchRequest) -> Result<SearchOutcome> {
    let household_id = &ctx.household.id;
    let tokens = request.query.as_deref().map(fts_tokens).unwrap_or_default();
    let limit = request.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
    let sort = match request.sort {
        Some(Sort::Relevance) | None if !tokens.is_empty() => Sort::Relevance,
        Some(Sort::Relevance) | None => Sort::Newest,
        Some(other) => other,
    };

    let mut filters = SearchFilters {
        fts: (!tokens.is_empty()).then(|| fts_query(&tokens, "AND")),
        tags: super::cooklang::normalize_tags(request.tags.iter().map(String::as_str)),
        max_minutes: request.max_minutes.map(i64::from),
        tested_only: request.tested_only,
        last_cooked_on_or_before: request.not_cooked_in_days.map(|days| {
            dates::days_before(dates::today_in(&ctx.household.time_zone), days).to_string()
        }),
    };
    let mut candidates = ctx.store.search_candidates(household_id, &filters).await?;
    if candidates.is_empty() && tokens.len() > 1 {
        // Agents over-specify ("chicken sheet pan dinner"); fall back to any word.
        filters.fts = Some(fts_query(&tokens, "OR"));
        candidates = ctx.store.search_candidates(household_id, &filters).await?;
    }

    let index = ctx.store.ingredient_index().await?;
    let includes: Vec<Term> = request
        .includes_ingredients
        .iter()
        .filter(|t| !t.trim().is_empty())
        .map(|t| Term::new(t, &index))
        .collect();
    let excludes: Vec<Term> = request
        .excludes_ingredients
        .iter()
        .filter(|t| !t.trim().is_empty())
        .map(|t| Term::new(t, &index))
        .collect();
    let rules = RuleSet::new(ctx.store.household_rules(household_id).await?, &index);
    let all_names: HashMap<String, Vec<IngredientNames>> = ctx
        .store
        .household_ingredient_names(household_id)
        .await?
        .into_iter()
        .map(|(id, names)| {
            let names = names
                .into_iter()
                .map(|(normalized, canonical)| IngredientNames {
                    normalized,
                    canonical: canonical.as_deref().map(normalize_name),
                })
                .collect();
            (id, names)
        })
        .collect();
    let no_names = Vec::new();

    let mut matched: Vec<(Candidate, Vec<Conflict>)> = candidates
        .into_iter()
        .filter_map(|c| {
            let names = all_names.get(&c.id).unwrap_or(&no_names);
            let has = |term: &Term| names.iter().any(|n| term.matches(n));
            if !includes.iter().all(has) || excludes.iter().any(has) {
                return None;
            }
            let conflicts = rules.conflicts(names);
            Some((c, conflicts))
        })
        .collect();

    sort_candidates(&mut matched, sort);
    let total_matches = matched.len();
    matched.truncate(limit);

    let tags = ctx.store.household_recipe_tags(household_id).await?;
    let results = matched
        .into_iter()
        .map(|(c, conflicts)| SearchHit {
            tags: tags.get(&c.id).cloned().unwrap_or_default(),
            slug: c.slug,
            title: c.title,
            total_minutes: c.total_minutes.and_then(|m| u32::try_from(m).ok()),
            servings: u32::try_from(c.servings).unwrap_or(1),
            tested: c.tested,
            times_cooked: c.times_cooked,
            last_cooked: c.last_cooked,
            avg_rating: c.avg_rating,
            conflicts,
        })
        .collect();
    Ok(SearchOutcome {
        results,
        total_matches,
    })
}

fn sort_candidates(items: &mut [(Candidate, Vec<Conflict>)], sort: Sort) {
    use std::cmp::Ordering;
    let by_title = |a: &Candidate, b: &Candidate| a.title.cmp(&b.title);
    items.sort_by(|(a, _), (b, _)| match sort {
        Sort::Relevance => a
            .rank
            .partial_cmp(&b.rank)
            .unwrap_or(Ordering::Equal)
            .then_with(|| by_title(a, b)),
        // None (never cooked) sorts before any date.
        Sort::LeastRecent => a
            .last_cooked
            .cmp(&b.last_cooked)
            .then_with(|| by_title(a, b)),
        Sort::TopRated => b
            .avg_rating
            .partial_cmp(&a.avg_rating)
            .unwrap_or(Ordering::Equal)
            .then_with(|| b.times_cooked.cmp(&a.times_cooked))
            .then_with(|| by_title(a, b)),
        Sort::Newest => b
            .created_at
            .cmp(&a.created_at)
            .then_with(|| b.id.cmp(&a.id)),
    });
}

/// Lowercase word tokens of a free-text query, deduplicated, at most 12.
fn fts_tokens(query: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    for token in query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
    {
        if !tokens.contains(&token) {
            tokens.push(token);
        }
        if tokens.len() == 12 {
            break;
        }
    }
    tokens
}

/// An FTS5 query of quoted tokens joined by `op`. Tokens are alphanumeric, so
/// quoting makes every token a plain phrase with no FTS5 operators.
fn fts_query(tokens: &[String], op: &str) -> String {
    tokens
        .iter()
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(&format!(" {op} "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        name: &str,
        quantity: Option<f64>,
        text: Option<&str>,
        unit: Option<&str>,
    ) -> IngredientRow {
        IngredientRow {
            position: 0,
            raw_name: name.into(),
            normalized_name: normalize_name(name),
            ingredient_id: None,
            canonical_name: None,
            aisle: None,
            quantity,
            quantity_text: text.map(Into::into),
            unit: unit.map(Into::into),
            note: None,
            fixed: false,
        }
    }

    #[test]
    fn merge_sums_same_unit_and_folds_bare_mentions() {
        let rows = [
            row("flour", Some(2.0), Some("2"), Some("cup")),
            row("flour", Some(1.0), Some("1"), Some("cup")),
            row("flour", Some(1.0), Some("1"), Some("tbsp")),
            row("salt", None, None, None),
            row("salt", Some(1.0), Some("1"), Some("tsp")),
            row("Salt", None, None, None),
            row("cilantro", None, Some("some"), None),
        ];
        let merged = merge_ingredients(&rows);
        let summary: Vec<(String, Option<f64>, Option<String>)> = merged
            .iter()
            .map(|m| (m.name.clone(), m.quantity, m.unit.clone()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("flour".into(), Some(3.0), Some("cup".into())),
                ("flour".into(), Some(1.0), Some("tbsp".into())),
                ("salt".into(), Some(1.0), Some("tsp".into())),
                ("cilantro".into(), None, None),
            ]
        );
    }

    #[test]
    fn fts_queries_are_quoted_tokens() {
        let tokens = fts_tokens(r#"Chicken "sheet-pan" OR NEAR(x) chicken"#);
        assert_eq!(tokens, vec!["chicken", "sheet", "pan", "or", "near", "x"]);
        assert_eq!(fts_query(&tokens[..2], "AND"), r#""chicken" AND "sheet""#);
        assert!(fts_tokens("  --  ").is_empty());
    }

    #[test]
    fn web_urls() {
        assert_eq!(
            web_url("https://c.example", "tacos", None),
            "https://c.example/r/tacos"
        );
        assert_eq!(
            web_url("https://c.example", "tacos", Some(2)),
            "https://c.example/r/tacos?servings=2"
        );
    }
}
