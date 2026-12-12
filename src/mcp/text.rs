//! Compact text summaries for tool results' `content`. The structured result has
//! everything; these give the model a readable digest.

use std::fmt::Write;

use crate::core::recipes::{IngredientView, RecipeView, SaveOutcome, SearchOutcome};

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
    if !outcome.warnings.is_empty() {
        out.push_str("\nWarnings:");
        for warning in &outcome.warnings {
            let _ = write!(out, "\n- [{}] {}", warning.code, warning.message);
        }
    }
    out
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
