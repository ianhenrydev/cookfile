//! Compact text summaries for tool results' `content`. The structured result has
//! everything; these give the model a readable digest.

use std::fmt::Write;

use crate::core::aggregate::{Amount, ShoppingList};
use crate::core::history::{HistoryView, LogCookedOutcome};
use crate::core::household::{HouseholdView, RuleValue};
use crate::core::plan::{PlanView, SetPlanOutcome};
use crate::core::recipes::{IngredientView, RecipeView, SaveOutcome, SearchOutcome, WarningView};

pub fn search(outcome: &SearchOutcome) -> String {
    if outcome.results.is_empty() {
        return "No recipes matched. Try fewer filters or different words.".into();
    }
    let mut out = format!(
        "{} of {} matching recipes:\n",
        outcome.results.len(),
        outcome.total_matches
    );
    for hit in &outcome.results {
        let mut facts = Vec::new();
        if let Some(minutes) = hit.total_minutes {
            facts.push(format!("{minutes} min"));
        }
        facts.push(format!("serves {}", hit.servings));
        if hit.tested {
            facts.push("tested".into());
        }
        facts.push(match (&hit.last_cooked, hit.times_cooked) {
            (Some(last), n) => format!("cooked {n}× (last {last})"),
            (None, _) => "never cooked".into(),
        });
        if let Some(rating) = hit.avg_rating {
            facts.push(format!("rated {rating:.1}"));
        }
        if !hit.tags.is_empty() {
            facts.push(format!("tags: {}", hit.tags.join(", ")));
        }
        let _ = writeln!(
            out,
            "- {} — {} · {}",
            hit.slug,
            hit.title,
            facts.join(" · ")
        );
        for conflict in &hit.conflicts {
            let _ = writeln!(out, "  ⚠ {}", conflict.message);
        }
    }
    out.truncate(out.trim_end().len());
    out
}

pub fn recipe(recipe: &RecipeView) -> String {
    let mut out = format!("# {} ({})\n", recipe.title, recipe.slug);
    let mut facts = vec![if recipe.servings == recipe.base_servings {
        format!("serves {}", recipe.servings)
    } else {
        format!(
            "scaled to {} servings (written for {})",
            recipe.servings, recipe.base_servings
        )
    }];
    if let Some(minutes) = recipe.total_minutes {
        facts.push(format!("{minutes} min"));
    }
    if !recipe.tags.is_empty() {
        facts.push(format!("tags: {}", recipe.tags.join(", ")));
    }
    facts.push(recipe.origin.clone());
    if recipe.tested {
        facts.push("tested".into());
    }
    if recipe.stats.times_cooked > 0 {
        facts.push(format!(
            "cooked {}×{}",
            recipe.stats.times_cooked,
            recipe
                .stats
                .last_cooked
                .as_deref()
                .map(|d| format!(" (last {d})"))
                .unwrap_or_default()
        ));
    }
    let _ = writeln!(out, "{}", facts.join(" · "));
    if let Some(description) = &recipe.description {
        let _ = writeln!(out, "{description}");
    }
    for conflict in &recipe.conflicts {
        let _ = writeln!(out, "⚠ {}", conflict.message);
    }

    out.push_str("\n## Ingredients\n");
    for ingredient in &recipe.ingredients {
        let _ = writeln!(out, "- {}", ingredient_line(ingredient));
    }
    if !recipe.cookware.is_empty() {
        let _ = writeln!(out, "\nCookware: {}", recipe.cookware.join(", "));
    }

    out.push_str("\n## Steps\n");
    let mut section: Option<&str> = None;
    for step in &recipe.steps {
        if step.section.as_deref() != section {
            section = step.section.as_deref();
            if let Some(name) = section {
                let _ = writeln!(out, "### {name}");
            }
        }
        let _ = writeln!(out, "{}. {}", step.n, step.text);
    }
    if !recipe.notes.is_empty() {
        out.push_str("\n## Notes\n");
        for note in &recipe.notes {
            let _ = writeln!(out, "- {note}");
        }
    }
    if let Some(url) = &recipe.source_url {
        let _ = writeln!(out, "\nSource: {url}");
    }
    let _ = writeln!(out, "\nView: {}", recipe.web_url);
    if let Some(source) = &recipe.source_text {
        let _ = write!(
            out,
            "\n## Cooklang source\n```cooklang\n{}\n```",
            source.trim_end()
        );
    }
    out.truncate(out.trim_end().len());
    out
}

fn ingredient_line(i: &IngredientView) -> String {
    let mut parts = Vec::new();
    match (i.quantity, &i.quantity_text) {
        (Some(q), _) => parts.push(format_quantity(q)),
        (None, Some(text)) => parts.push(text.clone()),
        (None, None) => {}
    }
    if let Some(unit) = &i.unit {
        parts.push(unit.clone());
    }
    parts.push(i.name.clone());
    let mut line = parts.join(" ");
    if let Some(note) = &i.note {
        let _ = write!(line, " ({note})");
    }
    let mut flags = Vec::new();
    if let Some(aisle) = &i.aisle {
        flags.push(aisle.clone());
    }
    if i.staple {
        flags.push("staple".into());
    }
    if i.fixed {
        flags.push("doesn't scale".into());
    }
    if !flags.is_empty() {
        let _ = write!(line, " [{}]", flags.join(", "));
    }
    line
}

/// "1 step", "5 steps".
fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// `2`, `0.75`, `1.333`: no trailing zeros.
pub fn format_quantity(q: f64) -> String {
    let s = format!("{q:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

pub fn saved(outcome: &SaveOutcome) -> String {
    let mut out = format!(
        "{} recipe '{}' ({}, {}). View: {}",
        if outcome.created {
            "Created"
        } else {
            "Updated"
        },
        outcome.slug,
        count(outcome.ingredient_count, "ingredient"),
        count(outcome.step_count, "step"),
        outcome.web_url
    );
    push_warnings(&mut out, &outcome.warnings);
    out
}

pub fn household(h: &HouseholdView) -> String {
    let mut out = format!(
        "{} · {} · week starts {} · plans {} for {} servings by default",
        h.name,
        h.time_zone,
        h.week_start,
        h.planned_meals.join(", "),
        h.default_servings
    );
    let members: Vec<&str> = h.members.iter().map(|m| m.name.as_str()).collect();
    if !members.is_empty() {
        let _ = write!(out, "\nMembers: {}", members.join(", "));
    }
    if h.rules.is_empty() {
        out.push_str("\nRules: none");
    } else {
        out.push_str("\nRules:");
        for rule in &h.rules {
            let value = match &rule.value {
                RuleValue::Text(text) => text.clone(),
                RuleValue::List(items) => items.join(" + "),
            };
            let _ = write!(out, "\n- [{}] {}: {value}", rule.id, rule.kind.as_str());
            if let Some(note) = &rule.note {
                let _ = write!(out, " ({note})");
            }
        }
    }
    let _ = write!(
        out,
        "\nStaples: {}",
        if h.staples.is_empty() {
            "none".to_owned()
        } else {
            h.staples.join(", ")
        }
    );
    out
}

pub fn plan(plan: &PlanView) -> String {
    let mut out = format!("Plan {} to {}:", plan.start, plan.end);
    if plan.entries.is_empty() {
        out.push_str(" nothing planned.");
    }
    for entry in &plan.entries {
        let _ = write!(out, "\n- {} {} {}: ", entry.weekday, entry.date, entry.meal);
        match &entry.recipe {
            Some(recipe) => {
                let _ = write!(out, "{} ({})", recipe.title, recipe.slug);
                if let Some(servings) = entry.servings {
                    let _ = write!(out, " · serves {servings}");
                }
                if let Some(minutes) = recipe.total_minutes {
                    let _ = write!(out, " · {minutes} min");
                }
                if let Some(note) = &entry.note {
                    let _ = write!(out, " · {note}");
                }
            }
            None => out.push_str(entry.note.as_deref().unwrap_or("")),
        }
    }
    if !plan.unplanned_dates.is_empty() {
        let _ = write!(out, "\nUnplanned: {}", plan.unplanned_dates.join(", "));
    }
    out
}

pub fn plan_set(outcome: &SetPlanOutcome) -> String {
    let mut out = format!("Plan updated.\n{}", plan(&outcome.plan));
    push_warnings(&mut out, &outcome.warnings);
    out
}

pub fn logged(outcome: &LogCookedOutcome) -> String {
    let stats = &outcome.stats;
    let mut out = format!(
        "{} {} as cooked on {}. Cooked {}× in all",
        if outcome.updated_existing {
            "Updated the log for"
        } else {
            "Logged"
        },
        outcome.recipe_slug,
        outcome.date,
        stats.times_cooked
    );
    if let Some(rating) = stats.avg_rating {
        let _ = write!(out, ", rated {rating:.1} on average");
    }
    out.push('.');
    if outcome.tested {
        out.push_str(" Tested.");
    }
    out
}

pub fn history(history: &HistoryView) -> String {
    let mut out = match &history.since {
        Some(since) => format!(
            "Cooked since {since}: {}",
            count(history.total_entries, "meal")
        ),
        None => format!("History: {}", count(history.total_entries, "time")),
    };
    if history.entries.len() < history.total_entries {
        let _ = write!(out, " (showing {})", history.entries.len());
    }
    for entry in &history.entries {
        let _ = write!(
            out,
            "\n- {} {} ({})",
            entry.date, entry.title, entry.recipe_slug
        );
        if let Some(rating) = entry.rating {
            let _ = write!(out, " · rated {rating}");
        }
        if let Some(notes) = &entry.notes {
            let _ = write!(out, " · \"{notes}\"");
        }
    }
    let most: Vec<String> = history
        .summary
        .most_cooked
        .iter()
        .filter(|c| c.count > 1)
        .map(|c| format!("{} ×{}", c.slug, c.count))
        .collect();
    if !most.is_empty() {
        let _ = write!(out, "\nMost cooked: {}", most.join(", "));
    }
    let rated: Vec<String> = history
        .summary
        .top_rated
        .iter()
        .map(|r| format!("{} {:.1}", r.slug, r.avg_rating))
        .collect();
    if !rated.is_empty() {
        let _ = write!(out, "\nTop rated: {}", rated.join(", "));
    }
    out
}

pub fn shopping_list(list: &ShoppingList) -> String {
    let (start, end) = (&list.range.start, &list.range.end);
    if list.recipes.is_empty() {
        return format!("No recipes planned from {start} to {end}.");
    }
    let mut out = format!(
        "Shopping list for {start} to {end}, from {}: {}",
        count(list.recipes.len(), "recipe"),
        list.recipes.join(", ")
    );
    let line = |out: &mut String, name: &str, amounts: &[Amount], staple: bool| {
        let _ = write!(out, "\n- {name}");
        if !amounts.is_empty() {
            let amounts: Vec<String> = amounts.iter().map(amount).collect();
            let _ = write!(out, ": {}", amounts.join(" + "));
        }
        if staple {
            out.push_str(" (staple)");
        }
    };
    for aisle in &list.aisles {
        let _ = write!(out, "\n{}:", capitalize(&aisle.aisle));
        for item in &aisle.items {
            line(&mut out, &item.name, &item.amounts, item.staple);
        }
    }
    if !list.unmatched.is_empty() {
        out.push_str("\nNot recognized (add as written):");
        for item in &list.unmatched {
            line(&mut out, &item.raw_name, &item.amounts, false);
        }
    }
    if !list.excluded_staples.is_empty() {
        let _ = write!(
            out,
            "\nStaples left out: {}",
            list.excluded_staples.join(", ")
        );
    }
    out
}

fn amount(a: &Amount) -> String {
    let value = match (a.quantity, &a.quantity_text) {
        (Some(q), _) => format_quantity(q),
        (None, Some(text)) => text.clone(),
        (None, None) => String::new(),
    };
    match &a.unit {
        Some(unit) => format!("{value} {unit}"),
        None => value,
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn push_warnings(out: &mut String, warnings: &[WarningView]) {
    if !warnings.is_empty() {
        out.push_str("\nWarnings:");
        for warning in warnings {
            let _ = write!(out, "\n- [{}] {}", warning.code, warning.message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::format_quantity;

    #[test]
    fn quantities_drop_trailing_zeros() {
        assert_eq!(format_quantity(2.0), "2");
        assert_eq!(format_quantity(0.75), "0.75");
        assert_eq!(format_quantity(1.0 / 3.0), "0.333");
        assert_eq!(format_quantity(10.5), "10.5");
    }
}
