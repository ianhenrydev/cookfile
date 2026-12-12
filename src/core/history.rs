//! Cooking history behind `log_cooked` and `get_history` (spec §7.9–7.10).

use std::collections::HashMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::recipes::{Context, StatsView};
use super::{Error, Result, dates};
use crate::store::{CookRow, NewCook, RecipeRow};

const DEFAULT_DAYS: u32 = 28;
const MAX_DAYS: u32 = 365;
const DEFAULT_LIMIT: u32 = 25;
const MAX_LIMIT: u32 = 25;
const SUMMARY_SIZE: usize = 5;
const MAX_NOTES: usize = 500;

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct LogCookedRequest {
    pub recipe_slug: String,
    /// `YYYY-MM-DD`, `today` (default), or `yesterday`.
    #[serde(default)]
    pub date: Option<String>,
    /// 1 (didn't like it) to 5 (loved it).
    #[serde(default)]
    pub rating: Option<u8>,
    /// What to remember next time, e.g. "more garlic".
    #[serde(default)]
    pub notes: Option<String>,
    /// The household cooked it and it worked: mark the recipe tested.
    #[serde(default)]
    pub mark_tested: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LogCookedOutcome {
    pub logged: bool,
    /// True when this recipe was already logged on this date; that entry's rating and
    /// notes were updated instead of counting it twice.
    pub updated_existing: bool,
    pub recipe_slug: String,
    /// `YYYY-MM-DD`.
    pub date: String,
    pub stats: StatsView,
    pub tested: bool,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct HistoryRequest {
    /// How many days back to look (1-365, default 28). Ignored with recipe_slug.
    #[serde(default)]
    pub days: Option<u32>,
    /// Show this recipe's whole history instead.
    #[serde(default)]
    pub recipe_slug: Option<String>,
    /// Entries to return (1-25, default 25). The summary covers all of them.
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryEntry {
    /// `YYYY-MM-DD`.
    pub date: String,
    pub recipe_slug: String,
    pub title: String,
    pub rating: Option<u8>,
    pub notes: Option<String>,
    /// The member who logged it.
    pub logged_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CookCount {
    pub slug: String,
    pub title: String,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RatedRecipe {
    pub slug: String,
    pub title: String,
    pub avg_rating: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HistorySummary {
    /// Most cooked first, up to 5.
    pub most_cooked: Vec<CookCount>,
    /// Highest average rating first, up to 5; rated recipes only.
    pub top_rated: Vec<RatedRecipe>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryView {
    /// First day covered, `YYYY-MM-DD`; null for one recipe's whole history.
    pub since: Option<String>,
    /// Newest first.
    pub entries: Vec<HistoryEntry>,
    /// Entries before `limit` was applied.
    pub total_entries: usize,
    pub summary: HistorySummary,
}

/// Record that a recipe was cooked.
pub async fn log(
    ctx: Context<'_>,
    member_id: &str,
    request: LogCookedRequest,
) -> Result<LogCookedOutcome> {
    let today = dates::today_in(&ctx.household.time_zone);
    let date = dates::resolve_day(request.date.as_deref().unwrap_or("today"), today)
        .map_err(Error::Fixable)?;
    if date > today {
        return Err(Error::Fixable(format!(
            "{date} is in the future; log meals after cooking them (today is {today})."
        )));
    }
    if let Some(rating) = request.rating
        && !(1..=5).contains(&rating)
    {
        return Err(Error::Fixable(format!(
            "rating must be 1 to 5 (got {rating})."
        )));
    }
    let notes = request
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty());
    if notes.is_some_and(|n| n.len() > MAX_NOTES) {
        return Err(Error::Fixable(format!(
            "notes are limited to {MAX_NOTES} characters."
        )));
    }
    let recipe = recipe(ctx, &request.recipe_slug).await?;
    let date_text = date.to_string();
    let updated_existing = ctx
        .store
        .log_cook(
            &ctx.household.id,
            &NewCook {
                recipe_id: &recipe.id,
                member_id: Some(member_id),
                cooked_on: &date_text,
                rating: request.rating.map(i64::from),
                notes,
                mark_tested: request.mark_tested,
            },
        )
        .await?;
    let stats = ctx.store.recipe_stats(&recipe.id).await?;
    Ok(LogCookedOutcome {
        logged: true,
        updated_existing,
        recipe_slug: recipe.slug,
        date: date_text,
        stats: StatsView {
            times_cooked: stats.times_cooked,
            last_cooked: stats.last_cooked,
            avg_rating: stats.avg_rating,
        },
        tested: recipe.tested || request.mark_tested,
    })
}

/// Recent cooking, or one recipe's whole history.
pub async fn history(ctx: Context<'_>, request: HistoryRequest) -> Result<HistoryView> {
    let limit = request.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
    let slug = request
        .recipe_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (since, rows) = match slug {
        Some(slug) => {
            let recipe = recipe(ctx, slug).await?;
            let rows = ctx
                .store
                .cook_history(&ctx.household.id, None, Some(&recipe.id))
                .await?;
            (None, rows)
        }
        None => {
            let days = request.days.unwrap_or(DEFAULT_DAYS);
            if !(1..=MAX_DAYS).contains(&days) {
                return Err(Error::Fixable(format!(
                    "days must be between 1 and {MAX_DAYS} (got {days})."
                )));
            }
            let today = dates::today_in(&ctx.household.time_zone);
            let since = dates::days_before(today, days - 1).to_string();
            let rows = ctx
                .store
                .cook_history(&ctx.household.id, Some(&since), None)
                .await?;
            (Some(since), rows)
        }
    };
    let summary = summarize(&rows);
    let total_entries = rows.len();
    let entries = rows
        .into_iter()
        .take(limit)
        .map(|row| HistoryEntry {
            date: row.cooked_on,
            recipe_slug: row.recipe_slug,
            title: row.recipe_title,
            rating: row.rating.and_then(|r| u8::try_from(r).ok()),
            notes: row.notes,
            logged_by: row.logged_by,
        })
        .collect();
    Ok(HistoryView {
        since,
        entries,
        total_entries,
        summary,
    })
}

async fn recipe(ctx: Context<'_>, slug: &str) -> Result<RecipeRow> {
    let slug = slug.trim();
    ctx.store
        .get_recipe(&ctx.household.id, slug)
        .await?
        .ok_or_else(|| {
            Error::Fixable(format!(
                "No recipe with slug {slug:?}. Use search_recipes to find slugs."
            ))
        })
}

fn summarize(rows: &[CookRow]) -> HistorySummary {
    // slug -> (title, times, rating sum, rating count), in first-seen order.
    let mut order: Vec<&str> = Vec::new();
    let mut tally: HashMap<&str, (&str, usize, i64, i64)> = HashMap::new();
    for row in rows {
        let entry = tally.entry(&row.recipe_slug).or_insert_with(|| {
            order.push(&row.recipe_slug);
            (&row.recipe_title, 0, 0, 0)
        });
        entry.1 += 1;
        if let Some(rating) = row.rating {
            entry.2 += rating;
            entry.3 += 1;
        }
    }
    let mut most_cooked: Vec<CookCount> = order
        .iter()
        .map(|slug| {
            let (title, count, ..) = tally[slug];
            CookCount {
                slug: (*slug).to_owned(),
                title: title.to_owned(),
                count,
            }
        })
        .collect();
    // Stable sort: ties keep most-recent-first order.
    most_cooked.sort_by_key(|c| std::cmp::Reverse(c.count));
    most_cooked.truncate(SUMMARY_SIZE);

    let mut top_rated: Vec<RatedRecipe> = order
        .iter()
        .filter_map(|slug| {
            let (title, _, sum, n) = tally[slug];
            #[allow(clippy::cast_precision_loss)]
            let avg = (sum as f64 / n as f64 * 10.0).round() / 10.0;
            (n > 0).then(|| RatedRecipe {
                slug: (*slug).to_owned(),
                title: title.to_owned(),
                avg_rating: avg,
            })
        })
        .collect();
    top_rated.sort_by(|a, b| {
        b.avg_rating
            .partial_cmp(&a.avg_rating)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    top_rated.truncate(SUMMARY_SIZE);
    HistorySummary {
        most_cooked,
        top_rated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(date: &str, slug: &str, rating: Option<i64>) -> CookRow {
        CookRow {
            cooked_on: date.into(),
            recipe_slug: slug.into(),
            recipe_title: slug.to_uppercase(),
            rating,
            notes: None,
            logged_by: None,
        }
    }

    #[test]
    fn summary_counts_and_averages() {
        let rows = [
            row("2026-12-10", "tacos", Some(4)),
            row("2026-12-08", "soup", None),
            row("2026-12-05", "tacos", Some(5)),
            row("2026-12-01", "pasta", Some(3)),
            row("2026-11-28", "soup", Some(5)),
        ];
        let summary = summarize(&rows);
        let counts: Vec<(&str, usize)> = summary
            .most_cooked
            .iter()
            .map(|c| (c.slug.as_str(), c.count))
            .collect();
        assert_eq!(counts, [("tacos", 2), ("soup", 2), ("pasta", 1)]);
        let rated: Vec<(&str, f64)> = summary
            .top_rated
            .iter()
            .map(|r| (r.slug.as_str(), r.avg_rating))
            .collect();
        assert_eq!(rated, [("soup", 5.0), ("tacos", 4.5), ("pasta", 3.0)]);
        assert_eq!(summarize(&[]).most_cooked, []);
    }
}
