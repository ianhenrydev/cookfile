//! The meal plan behind `get_plan` and `set_plan` (spec §7.6–7.7).

use std::collections::HashMap;

use jiff::civil::Date;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::dates::{self, MAX_RANGE_DAYS};
use super::household::{planned_meals, week_start};
use super::ingredients::IngredientIndex;
use super::recipes::{Context, MAX_SERVINGS, WarningView, names_of, web_url};
use super::rules::RuleSet;
use super::{Error, Result};
use crate::store::{Household, PlanRow, PlanWrite, RecipeRow};

/// Default and maximum days `get_plan` shows.
const DEFAULT_DAYS: u32 = 7;
const MAX_DAYS: u32 = 14;
/// Most entries one `set_plan` call may carry.
const MAX_ENTRIES: usize = 50;
/// `set_plan` warns about recipes cooked this recently.
const RECENT_DAYS: u32 = 14;
const MAX_NOTE: usize = 200;

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct GetPlanRequest {
    /// First day: `YYYY-MM-DD`, `today`, `this_week` (default), `next_week`, or `last_week`.
    #[serde(default)]
    pub start: Option<String>,
    /// How many days to show (1-14, default 7).
    #[serde(default)]
    pub days: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanRecipe {
    pub slug: String,
    pub title: String,
    pub total_minutes: Option<u32>,
    /// The recipe page, scaled to the planned servings.
    pub web_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanEntryView {
    /// `YYYY-MM-DD`.
    pub date: String,
    /// `Mon`, `Tue`, ...
    pub weekday: String,
    pub meal: String,
    pub recipe: Option<PlanRecipe>,
    /// Servings planned for the recipe.
    pub servings: Option<u32>,
    /// E.g. "leftovers" or "eat out", or a note alongside the recipe.
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanView {
    /// First day shown, `YYYY-MM-DD`.
    pub start: String,
    /// Last day shown, `YYYY-MM-DD`.
    pub end: String,
    pub entries: Vec<PlanEntryView>,
    /// Days missing at least one of the household's planned meals.
    pub unplanned_dates: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanMode {
    /// Set only the given slots; leave the rest of the plan alone.
    #[default]
    Merge,
    /// Clear `range` first, then set the given slots.
    ReplaceRange,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct PlanEntryInput {
    /// `YYYY-MM-DD`, `today`, or `tomorrow`.
    pub date: String,
    /// One of the household's planned meals. Defaults to dinner, or the only planned meal.
    #[serde(default)]
    pub meal: Option<String>,
    /// The recipe to make. With neither a recipe nor a note, the slot is cleared.
    #[serde(default)]
    pub recipe_slug: Option<String>,
    /// Servings to make (1-100). Defaults to the household's default_servings.
    #[serde(default)]
    pub servings: Option<u32>,
    /// E.g. "leftovers", "eat out", or a note about the recipe.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct RangeInput {
    /// First day: `YYYY-MM-DD`, `today`, `this_week`, or `next_week`.
    pub start: String,
    /// Last day, `YYYY-MM-DD`. Defaults to six days after start (a week).
    #[serde(default)]
    pub end: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct SetPlanRequest {
    #[serde(default)]
    pub entries: Vec<PlanEntryInput>,
    /// `merge` (default) or `replace_range`.
    #[serde(default)]
    pub mode: PlanMode,
    /// Required for `replace_range`; every entry must fall inside it.
    #[serde(default)]
    pub range: Option<RangeInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetPlanOutcome {
    /// The plan for the affected days, after the change.
    #[serde(flatten)]
    pub plan: PlanView,
    /// Things to check: rule conflicts, recent repeats, past dates.
    pub warnings: Vec<WarningView>,
}

/// The plan for a range of days.
pub async fn get(ctx: Context<'_>, request: GetPlanRequest) -> Result<PlanView> {
    let (start, end) = resolve_window(ctx.household, request.start.as_deref(), request.days)?;
    view(ctx, start, end).await
}

/// First and last day of a `start` + `days` window (default: this week, 7 days; at
/// most 14), as `get_plan` and `get_plan_ingredients` read them.
pub(crate) fn resolve_window(
    household: &Household,
    start: Option<&str>,
    days: Option<u32>,
) -> Result<(Date, Date)> {
    let today = dates::today_in(&household.time_zone);
    let start = dates::resolve_start(start.unwrap_or("this_week"), today, week_start(household))
        .map_err(Error::Fixable)?;
    let days = days.unwrap_or(DEFAULT_DAYS);
    if !(1..=MAX_DAYS).contains(&days) {
        return Err(Error::Fixable(format!(
            "days must be between 1 and {MAX_DAYS} (got {days})."
        )));
    }
    Ok((start, dates::add_days(start, i64::from(days) - 1)))
}

/// Set plan slots, all or nothing, and return the affected days with warnings.
pub async fn set(ctx: Context<'_>, request: SetPlanRequest) -> Result<SetPlanOutcome> {
    let household = ctx.household;
    let today = dates::today_in(&household.time_zone);
    let meals = planned_meals(household);
    let default_meal = if meals.iter().any(|m| m == "dinner") {
        "dinner".to_owned()
    } else {
        meals[0].clone()
    };

    if request.entries.len() > MAX_ENTRIES {
        return Err(Error::Fixable(format!(
            "Set at most {MAX_ENTRIES} entries per call."
        )));
    }
    let range = match &request.range {
        Some(range) => {
            let start = dates::resolve_start(&range.start, today, week_start(household))
                .map_err(Error::Fixable)?;
            let end = match &range.end {
                Some(end) => dates::resolve_day(end, today).map_err(Error::Fixable)?,
                None => dates::add_days(start, 6),
            };
            check_span(start, end, "range")?;
            Some((start, end))
        }
        None => None,
    };
    if request.mode == PlanMode::ReplaceRange && range.is_none() {
        return Err(Error::Fixable(
            "mode replace_range needs a range, e.g. {\"start\": \"next_week\"}.".into(),
        ));
    }
    if request.entries.is_empty() && request.mode == PlanMode::Merge {
        return Err(Error::Fixable(
            "No entries to set. Give entries, or use mode replace_range with a range to clear days."
                .into(),
        ));
    }

    let mut writes: Vec<PlanWrite> = Vec::with_capacity(request.entries.len());
    let mut recipes: HashMap<String, RecipeRow> = HashMap::new();
    let mut warnings = Vec::new();
    let mut seen = Vec::new();
    for (i, entry) in request.entries.iter().enumerate() {
        let n = i + 1;
        let date = dates::resolve_day(&entry.date, today)
            .map_err(|e| Error::Fixable(format!("Entry {n}: {e}")))?;
        if let Some((start, end)) = range
            && !(start..=end).contains(&date)
        {
            return Err(Error::Fixable(format!(
                "Entry {n}: {date} is outside the range {start} to {end}."
            )));
        }
        let meal = match entry.meal.as_deref().map(|m| m.trim().to_lowercase()) {
            Some(meal) if !meal.is_empty() => meal,
            _ => default_meal.clone(),
        };
        if !meals.contains(&meal) {
            return Err(Error::Fixable(format!(
                "Entry {n}: {meal:?} isn't one of the household's planned meals ({}). Use one of those, or add it with update_household's planned_meals.",
                meals.join(", ")
            )));
        }
        if seen.contains(&(date, meal.clone())) {
            return Err(Error::Fixable(format!(
                "Entry {n}: {date} {meal} appears twice; give each slot once."
            )));
        }
        seen.push((date, meal.clone()));

        let note = entry
            .note
            .as_deref()
            .map(|n| n.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|n| !n.is_empty());
        if note.as_ref().is_some_and(|n| n.len() > MAX_NOTE) {
            return Err(Error::Fixable(format!(
                "Entry {n}: notes are limited to {MAX_NOTE} characters."
            )));
        }
        let slug = entry
            .recipe_slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (recipe_id, servings) = match slug {
            Some(slug) => {
                let recipe = match recipes.get(slug) {
                    Some(recipe) => recipe.clone(),
                    None => {
                        let recipe = ctx
                            .store
                            .get_recipe(&household.id, slug)
                            .await?
                            .filter(|r| r.archived_at.is_none())
                            .ok_or_else(|| {
                                Error::Fixable(format!(
                                    "Entry {n}: no recipe with slug {slug:?}; nothing was changed. Use search_recipes to find slugs."
                                ))
                            })?;
                        recipes.insert(slug.to_owned(), recipe.clone());
                        recipe
                    }
                };
                let servings = match entry.servings {
                    Some(s) if (1..=MAX_SERVINGS).contains(&s) => s,
                    Some(s) => {
                        return Err(Error::Fixable(format!(
                            "Entry {n}: servings must be between 1 and {MAX_SERVINGS} (got {s})."
                        )));
                    }
                    None => u32::try_from(household.default_servings).unwrap_or(2),
                };
                (Some(recipe.id), Some(i64::from(servings)))
            }
            None => (None, None),
        };
        if date < today && (recipe_id.is_some() || note.is_some()) {
            warnings.push(WarningView {
                code: "past_date".into(),
                message: format!("{date} is in the past; it was planned anyway."),
            });
        }
        writes.push(PlanWrite {
            date: date.to_string(),
            meal,
            recipe_id,
            servings,
            note,
        });
    }

    // The days to show afterwards: the range, or the span of the entries.
    let (start, end) = match range {
        Some(range) => range,
        None => {
            let dates: Vec<Date> = seen.iter().map(|(d, _)| *d).collect();
            let start = *dates.iter().min().expect("entries is not empty");
            let end = *dates.iter().max().expect("entries is not empty");
            check_span(start, end, "entries")?;
            (start, end)
        }
    };

    let clear =
        (request.mode == PlanMode::ReplaceRange).then(|| (start.to_string(), end.to_string()));
    ctx.store
        .write_plan(
            &household.id,
            clear.as_ref().map(|(s, e)| (s.as_str(), e.as_str())),
            &writes,
        )
        .await?;

    warnings.extend(recipe_warnings(ctx, &recipes, today).await?);
    let plan = view(ctx, start, end).await?;
    warnings.extend(repeat_warnings(&plan));
    Ok(SetPlanOutcome { plan, warnings })
}

fn check_span(start: Date, end: Date, what: &str) -> Result<()> {
    let span = dates::days_between(start, end);
    if span < 0 {
        return Err(Error::Fixable(format!(
            "The {what} ends ({end}) before it starts ({start})."
        )));
    }
    if span >= MAX_RANGE_DAYS {
        return Err(Error::Fixable(format!(
            "The {what} covers {} days; set at most {MAX_RANGE_DAYS} days at a time.",
            span + 1
        )));
    }
    Ok(())
}

/// Rule conflicts and recent cooking for the recipes just planned.
async fn recipe_warnings(
    ctx: Context<'_>,
    recipes: &HashMap<String, RecipeRow>,
    today: Date,
) -> Result<Vec<WarningView>> {
    let mut warnings = Vec::new();
    if recipes.is_empty() {
        return Ok(warnings);
    }
    let index: IngredientIndex = ctx.store.ingredient_index().await?;
    let rules = RuleSet::new(ctx.store.household_rules(&ctx.household.id).await?, &index);
    let recent_cutoff = dates::days_before(today, RECENT_DAYS).to_string();
    let mut slugs: Vec<&String> = recipes.keys().collect();
    slugs.sort();
    for slug in slugs {
        let recipe = &recipes[slug];
        if !rules.is_empty() {
            let rows = ctx.store.recipe_ingredients(&recipe.id).await?;
            for conflict in rules.conflicts(&names_of(&rows)) {
                warnings.push(WarningView {
                    code: "rule_conflict".into(),
                    message: format!("{slug}: {}", conflict.message),
                });
            }
        }
        let stats = ctx.store.recipe_stats(&recipe.id).await?;
        if let Some(last) = stats.last_cooked.filter(|d| *d >= recent_cutoff) {
            warnings.push(WarningView {
                code: "recently_cooked".into(),
                message: format!("{slug} was last cooked on {last}."),
            });
        }
    }
    Ok(warnings)
}

/// Recipes planned more than once in the days shown.
fn repeat_warnings(plan: &PlanView) -> Vec<WarningView> {
    let mut dates_by_slug: Vec<(&str, Vec<&str>)> = Vec::new();
    for entry in &plan.entries {
        if let Some(recipe) = &entry.recipe {
            match dates_by_slug.iter_mut().find(|(s, _)| *s == recipe.slug) {
                Some((_, dates)) => dates.push(&entry.date),
                None => dates_by_slug.push((&recipe.slug, vec![&entry.date])),
            }
        }
    }
    dates_by_slug
        .into_iter()
        .filter(|(_, dates)| dates.len() > 1)
        .map(|(slug, dates)| WarningView {
            code: "repeat_in_plan".into(),
            message: format!(
                "{slug} is planned {} times ({}).",
                dates.len(),
                dates.join(", ")
            ),
        })
        .collect()
}

/// The plan from `start` to `end` inclusive.
async fn view(ctx: Context<'_>, start: Date, end: Date) -> Result<PlanView> {
    let meals = planned_meals(ctx.household);
    let rows = ctx
        .store
        .plan_entries(&ctx.household.id, &start.to_string(), &end.to_string())
        .await?;
    let mut entries: Vec<PlanEntryView> =
        rows.into_iter().map(|row| entry_view(ctx, row)).collect();
    let meal_order = |meal: &str| meals.iter().position(|m| m == meal).unwrap_or(meals.len());
    entries.sort_by(|a, b| {
        a.date
            .cmp(&b.date)
            .then_with(|| meal_order(&a.meal).cmp(&meal_order(&b.meal)))
            .then_with(|| a.meal.cmp(&b.meal))
    });

    let mut unplanned_dates = Vec::new();
    let days = dates::days_between(start, end);
    for offset in 0..=days {
        let date = dates::add_days(start, offset).to_string();
        let complete = meals
            .iter()
            .all(|meal| entries.iter().any(|e| e.date == date && &e.meal == meal));
        if !complete {
            unplanned_dates.push(date);
        }
    }
    Ok(PlanView {
        start: start.to_string(),
        end: end.to_string(),
        entries,
        unplanned_dates,
    })
}

fn entry_view(ctx: Context<'_>, row: PlanRow) -> PlanEntryView {
    let weekday = row
        .date
        .parse::<Date>()
        .map(dates::weekday_abbrev)
        .unwrap_or_default()
        .to_owned();
    let servings = row
        .recipe_id
        .as_ref()
        .and(row.servings.or(row.recipe_servings))
        .and_then(|s| u32::try_from(s).ok());
    let recipe = match (row.recipe_slug, row.recipe_title) {
        (Some(slug), Some(title)) => {
            let scaled = servings.filter(|s| Some(i64::from(*s)) != row.recipe_servings);
            Some(PlanRecipe {
                web_url: web_url(ctx.public_url, &slug, scaled),
                slug,
                title,
                total_minutes: row.total_minutes.and_then(|m| u32::try_from(m).ok()),
            })
        }
        _ => None,
    };
    PlanEntryView {
        weekday,
        date: row.date,
        meal: row.meal,
        recipe,
        servings,
        note: row.note,
    }
}
