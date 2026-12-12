//! Cooklang text -> [`ParsedRecipe`] (spec §5).
//!
//! We use the parser's canonical mode: the Cooklang spec with YAML front matter,
//! sections (`== Name ==`), notes (`> text`), and fixed quantities (`{=1%tsp}`),
//! but none of the parser's opt-in extensions.

use std::sync::LazyLock;

use cooklang::metadata::Servings;
use cooklang::{Content, CooklangParser, Item, Quantity, Value};

use super::Error;
use super::ingredients::normalize_unit;

static PARSER: LazyLock<CooklangParser> = LazyLock::new(CooklangParser::canonical);

/// Where a recipe came from (`recipe.origin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Original,
    Generated,
    Imported,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Original => "original",
            Origin::Generated => "generated",
            Origin::Imported => "imported",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "original" => Some(Origin::Original),
            "generated" => Some(Origin::Generated),
            "imported" => Some(Origin::Imported),
            _ => None,
        }
    }
}

/// A non-fatal problem worth telling the agent about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedIngredient {
    /// Name as written.
    pub raw_name: String,
    /// Numeric amount; `None` for text ("some") and ranges ("2-3").
    pub quantity: Option<f64>,
    /// The amount as written ("1 1/2", "some", "2-3").
    pub quantity_text: Option<String>,
    /// Normalized unit token ("tbsp", "lb"), see [`normalize_unit`].
    pub unit: Option<String>,
    /// Text in parentheses after the ingredient, e.g. `(chopped)`.
    pub note: Option<String>,
    /// `{=...}` quantities never scale.
    pub fixed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Timer {
    pub name: Option<String>,
    pub quantity: Option<f64>,
    pub unit: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// 1-based, counted across sections.
    pub n: u32,
    pub section: Option<String>,
    pub text: String,
    pub timers: Vec<Timer>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedRecipe {
    pub title: String,
    pub servings: u32,
    pub description: Option<String>,
    pub total_minutes: Option<u32>,
    /// Lowercase kebab-case, deduplicated, in source order.
    pub tags: Vec<String>,
    /// From `source:`; `None` when absent.
    pub origin: Option<Origin>,
    pub source_url: Option<String>,
    /// From `tested:`; `None` when absent.
    pub tested: Option<bool>,
    pub ingredients: Vec<ParsedIngredient>,
    pub cookware: Vec<String>,
    pub steps: Vec<Step>,
    /// Text blocks (`> ...`) that aren't steps.
    pub notes: Vec<String>,
    pub warnings: Vec<Warning>,
}

const FRONT_MATTER_EXAMPLE: &str = "Start the recipe with front matter like:\n---\ntitle: Sheet Pan Chicken Fajitas\nservings: 4\ntime: 40 minutes\ntags: [chicken, weeknight]\n---";

/// Parse and validate a recipe. Errors explain how to fix the text.
pub fn parse(source: &str) -> Result<ParsedRecipe, Error> {
    let (recipe, report) = PARSER.parse(source).into_result().map_err(|report| {
        let diag = report.errors().next().or_else(|| report.iter().next());
        Error::Fixable(match diag {
            Some(diag) => format!("Cooklang parse error {}", describe(source, diag)),
            None => "Cooklang parse error".to_owned(),
        })
    })?;

    let mut warnings: Vec<Warning> = report
        .warnings()
        .map(|diag| Warning {
            code: "cooklang_warning",
            message: describe(source, diag),
        })
        .collect();
    let parser_notes = || {
        warnings
            .iter()
            .map(|w| format!(" ({})", w.message))
            .collect::<String>()
    };

    let meta = &recipe.metadata;
    let title = meta
        .title()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| {
            Error::Fixable(format!(
                "Missing `title`.{} {FRONT_MATTER_EXAMPLE}",
                parser_notes()
            ))
        })?
        .to_owned();

    let servings = match meta.servings() {
        Some(Servings::Number(n)) if n > 0 => n,
        Some(Servings::Number(_)) => {
            return Err(Error::Fixable(
                "`servings` must be at least 1, e.g. `servings: 4`.".into(),
            ));
        }
        Some(Servings::Text(text)) => {
            return Err(Error::Fixable(format!(
                "`servings` must be a whole number, e.g. `servings: 4` (got {text:?})."
            )));
        }
        None => {
            return Err(Error::Fixable(format!(
                "Missing `servings`.{} {FRONT_MATTER_EXAMPLE}",
                parser_notes()
            )));
        }
    };

    let total_minutes = match meta.time(PARSER.converter()) {
        Some(time) => Some(time.total()),
        None => {
            let has_time = ["time", "prep time", "cook time", "prep_time", "cook_time"]
                .iter()
                .any(|k| meta.get(*k).is_some());
            warnings.push(if has_time {
                Warning {
                    code: "invalid_time",
                    message: "Couldn't read `time`; use minutes or a value like `40 minutes` or `1h 15m`.".into(),
                }
            } else {
                Warning {
                    code: "missing_time",
                    message: "No `time` in the front matter; add one (e.g. `time: 40 minutes`) so time filters work.".into(),
                }
            });
            None
        }
    };

    let tags = normalize_tags(meta.tags().unwrap_or_default().iter().map(AsRef::as_ref));
    if tags.is_empty() {
        warnings.push(Warning {
            code: "missing_tags",
            message:
                "No `tags`; add a few (e.g. `tags: [chicken, weeknight]`) so tag filters work."
                    .into(),
        });
    }

    let (origin, source_url) = match meta.source() {
        Some(source) => match source.url() {
            Some(url) => (Some(Origin::Imported), Some(url.to_owned())),
            None => (
                Some(
                    source
                        .name()
                        .and_then(Origin::parse)
                        .unwrap_or(Origin::Original),
                ),
                None,
            ),
        },
        None => (None, None),
    };

    // `tested: true`, `tested: yes`, or `tested: "true"`.
    let tested = meta.get("tested").and_then(|v| {
        v.as_bool()
            .or_else(|| match v.as_str()?.trim().to_ascii_lowercase().as_str() {
                "true" | "yes" => Some(true),
                "false" | "no" => Some(false),
                _ => None,
            })
    });
    let description = meta
        .description()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(str::to_owned);

    let mut ingredients = Vec::with_capacity(recipe.ingredients.len());
    for ingredient in &recipe.ingredients {
        let raw_name = ingredient.name.trim().to_owned();
        let (quantity, quantity_text, unit, fixed) = match &ingredient.quantity {
            Some(q) => quantity_parts(&raw_name, q)?,
            None => (None, None, None, false),
        };
        ingredients.push(ParsedIngredient {
            raw_name,
            quantity,
            quantity_text,
            unit,
            note: ingredient
                .note
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned),
            fixed,
        });
    }

    let cookware = recipe
        .cookware
        .iter()
        .map(|c| c.name.trim().to_owned())
        .collect();

    let mut steps = Vec::new();
    let mut notes = Vec::new();
    let mut n = 0;
    for section in &recipe.sections {
        for content in &section.content {
            match content {
                Content::Step(step) => {
                    n += 1;
                    let mut text = String::new();
                    let mut timers = Vec::new();
                    for item in &step.items {
                        match item {
                            Item::Text { value } => text.push_str(value),
                            Item::Ingredient { index } => {
                                text.push_str(recipe.ingredients[*index].name.trim());
                            }
                            Item::Cookware { index } => {
                                text.push_str(recipe.cookware[*index].name.trim());
                            }
                            Item::Timer { index } => {
                                let timer = &recipe.timers[*index];
                                let (quantity, unit, display) = timer_parts(timer);
                                text.push_str(&display);
                                timers.push(Timer {
                                    name: timer.name.clone(),
                                    quantity,
                                    unit,
                                });
                            }
                            Item::InlineQuantity { index } => {
                                text.push_str(&display_quantity(&recipe.inline_quantities[*index]));
                            }
                        }
                    }
                    steps.push(Step {
                        n,
                        section: section.name.clone(),
                        text: collapse_whitespace(&text),
                        timers,
                    });
                }
                Content::Text(text) => {
                    let text = collapse_whitespace(text);
                    if !text.is_empty() {
                        notes.push(text);
                    }
                }
            }
        }
    }

    if steps.is_empty() {
        return Err(Error::Fixable(
            "The recipe has no steps. After the front matter, write each step as a paragraph, marking ingredients like @olive oil{2%tbsp}.".into(),
        ));
    }

    Ok(ParsedRecipe {
        title,
        servings,
        description,
        total_minutes,
        tags,
        origin,
        source_url,
        tested,
        ingredients,
        cookware,
        steps,
        notes,
        warnings,
    })
}

/// `(quantity, quantity_text, normalized unit, fixed)` for an ingredient amount.
type QuantityParts = (Option<f64>, Option<String>, Option<String>, bool);

fn quantity_parts(name: &str, q: &Quantity) -> Result<QuantityParts, Error> {
    if let Some(unit) = q.unit()
        && unit.contains(['@', '#', '~', '{', '}', '\n'])
    {
        return Err(Error::Fixable(format!(
            "Ingredient {name:?} has the unit {unit:?}, which looks like a missing `}}`. Write amounts as @{name}{{2%tbsp}}."
        )));
    }
    let unit = q.unit().and_then(normalize_unit);
    Ok(match q.value() {
        Value::Number(n) => (Some(n.value()), Some(n.to_string()), unit, !q.scalable()),
        Value::Range { start, end } => (None, Some(format!("{start}-{end}")), unit, false),
        Value::Text(text) => (None, Some(text.trim().to_owned()), unit, false),
    })
}

/// `(minutes-ish quantity, unit, display text)` for a timer.
fn timer_parts(timer: &cooklang::Timer) -> (Option<f64>, Option<String>, String) {
    match &timer.quantity {
        Some(q) => {
            let quantity = match q.value() {
                Value::Number(n) => Some(n.value()),
                _ => None,
            };
            let unit = q.unit().map(|u| u.trim().to_owned());
            (quantity, unit, display_quantity(q))
        }
        None => (None, None, timer.name.clone().unwrap_or_default()),
    }
}

fn display_quantity(q: &Quantity) -> String {
    let value = match q.value() {
        Value::Number(n) => n.to_string(),
        Value::Range { start, end } => format!("{start}-{end}"),
        Value::Text(text) => text.clone(),
    };
    match q.unit() {
        Some(unit) => format!("{value} {}", unit.trim()),
        None => value,
    }
}

/// Lowercase kebab-case tags, deduplicated, in order.
pub fn normalize_tags<'a>(tags: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let mut t = String::new();
        for c in super::ingredients::fold_accents(tag).to_lowercase().chars() {
            if c.is_ascii_alphanumeric() {
                t.push(c);
            } else if !t.is_empty() && !t.ends_with('-') {
                t.push('-');
            }
        }
        while t.ends_with('-') {
            t.pop();
        }
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "at line 3, column 12: message. Hint: ..." for a parser diagnostic.
fn describe(source: &str, diag: &cooklang::error::SourceDiag) -> String {
    let mut out = match diag.labels.first() {
        Some((span, _)) => {
            let (line, column) = line_col(source, span.start());
            format!("at line {line}, column {column}: {}", diag.message)
        }
        None => diag.message.to_string(),
    };
    if let Some((_, Some(label))) = diag.labels.first() {
        out.push_str(&format!(" ({label})"));
    }
    for hint in &diag.hints {
        out.push_str(&format!(". Hint: {hint}"));
    }
    out
}

/// 1-based line and column (in characters) of a byte offset.
fn line_col(source: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(source.len());
    let before = source.get(..offset).unwrap_or(source);
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let column = before[line_start..].chars().count() + 1;
    (line, column)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_col_counts_from_one() {
        let src = "ab\ncdé\nf";
        assert_eq!(line_col(src, 0), (1, 1));
        assert_eq!(line_col(src, 3), (2, 1));
        assert_eq!(line_col(src, src.find('f').unwrap()), (3, 1));
        assert_eq!(line_col(src, src.len()), (3, 2));
    }

    #[test]
    fn tags_are_kebab_case() {
        assert_eq!(
            normalize_tags([
                "Sheet Pan",
                "weeknight",
                "WEEKNIGHT",
                " Mexican ",
                "one_pot",
                ""
            ]),
            vec!["sheet-pan", "weeknight", "mexican", "one-pot"]
        );
    }
}
