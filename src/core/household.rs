//! The household profile behind `get_household` and `update_household` (spec §7.1–7.2).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::dates::WeekStart;
use super::ingredients::IngredientIndex;
use super::recipes::MAX_SERVINGS;
use super::rules::Rule;
use super::{Error, Result};
use crate::store::{ChangeOutcome, Household, HouseholdChanges, NewRule, Store};

/// Limits that keep a profile small enough to read every time.
const MAX_RULES: usize = 50;
const MAX_STAPLES: usize = 100;
const MAX_MEALS: usize = 6;
const MAX_TEXT: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
    /// Recipes using this ingredient are flagged. Matches canonical names and whole
    /// words, so "fish" flags "white fish" and "fish sauce".
    AvoidIngredient,
    /// Recipes using all of these ingredients together are flagged.
    AvoidCombination,
    /// A preference to keep in mind, e.g. "weeknight meals under 45 minutes".
    Prefer,
    /// Anything else worth remembering.
    Note,
}

impl RuleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RuleKind::AvoidIngredient => "avoid_ingredient",
            RuleKind::AvoidCombination => "avoid_combination",
            RuleKind::Prefer => "prefer",
            RuleKind::Note => "note",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "avoid_ingredient" => Some(RuleKind::AvoidIngredient),
            "avoid_combination" => Some(RuleKind::AvoidCombination),
            "prefer" => Some(RuleKind::Prefer),
            "note" => Some(RuleKind::Note),
            _ => None,
        }
    }
}

/// A rule's value: text, or a list of ingredients for `avoid_combination`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum RuleValue {
    Text(String),
    List(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleView {
    /// Pass to `remove_rule_ids` to delete the rule.
    pub id: i64,
    pub kind: RuleKind,
    pub value: RuleValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemberView {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HouseholdView {
    pub name: String,
    /// IANA time zone; "today" and "this week" are resolved in it.
    pub time_zone: String,
    /// `monday` or `sunday`.
    pub week_start: String,
    /// Servings to plan for unless told otherwise.
    pub default_servings: u32,
    /// Meals the household plans, e.g. `["dinner"]`.
    pub planned_meals: Vec<String>,
    pub members: Vec<MemberView>,
    /// Lasting preferences. Recipes that break an avoid rule are flagged, not hidden.
    pub rules: Vec<RuleView>,
    /// Ingredients the household keeps on hand; left off shopping lists.
    pub staples: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct NewRuleInput {
    pub kind: RuleKind,
    /// An ingredient for `avoid_ingredient`, a list of two or more ingredients for
    /// `avoid_combination`, or free text for `prefer` and `note`.
    pub value: RuleValue,
    /// Why, e.g. "strong dislike" or "allergy".
    #[serde(default)]
    pub note: Option<String>,
}

/// Changes to apply. Every field is optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct HouseholdUpdate {
    /// Servings to plan for by default (1-100).
    #[serde(default)]
    pub default_servings: Option<u32>,
    /// Meals the household plans, e.g. `["dinner"]` or `["lunch", "dinner"]`.
    #[serde(default)]
    pub planned_meals: Option<Vec<String>>,
    /// `monday` or `sunday`.
    #[serde(default)]
    pub week_start: Option<String>,
    /// IANA time zone, e.g. `America/Chicago`.
    #[serde(default)]
    pub time_zone: Option<String>,
    #[serde(default)]
    pub add_rules: Vec<NewRuleInput>,
    /// Rule IDs from get_household.
    #[serde(default)]
    pub remove_rule_ids: Vec<i64>,
    /// Ingredient names to add to the staples.
    #[serde(default)]
    pub add_staples: Vec<String>,
    /// Ingredient names to remove from the staples.
    #[serde(default)]
    pub remove_staples: Vec<String>,
}

/// The household's planned meals; `["dinner"]` if the stored JSON is unreadable.
pub fn planned_meals(household: &Household) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(&household.planned_meals)
        .ok()
        .filter(|meals| !meals.is_empty())
        .unwrap_or_else(|| vec!["dinner".to_owned()])
}

pub fn week_start(household: &Household) -> WeekStart {
    WeekStart::parse(&household.week_start).unwrap_or(WeekStart::Monday)
}

/// The full profile.
pub async fn profile(store: &Store, household: &Household) -> Result<HouseholdView> {
    let rules = store
        .household_rules(&household.id)
        .await?
        .into_iter()
        .filter_map(rule_view)
        .collect();
    Ok(HouseholdView {
        name: household.name.clone(),
        time_zone: household.time_zone.clone(),
        week_start: week_start(household).as_str().to_owned(),
        default_servings: u32::try_from(household.default_servings).unwrap_or(2),
        planned_meals: planned_meals(household),
        members: store
            .active_member_names(&household.id)
            .await?
            .into_iter()
            .map(|name| MemberView { name })
            .collect(),
        rules,
        staples: store.staple_names(&household.id).await?,
    })
}

fn rule_view(rule: Rule) -> Option<RuleView> {
    let kind = RuleKind::parse(&rule.kind)?;
    let value = match kind {
        RuleKind::AvoidCombination => {
            RuleValue::List(serde_json::from_str(&rule.value).unwrap_or_default())
        }
        _ => RuleValue::Text(rule.value),
    };
    Some(RuleView {
        id: rule.id,
        kind,
        value,
        note: rule.note,
    })
}

/// Validate and apply changes, then return the updated profile.
pub async fn update(
    store: &Store,
    household: &Household,
    update: HouseholdUpdate,
) -> Result<HouseholdView> {
    let mut changes = HouseholdChanges {
        remove_rule_ids: update.remove_rule_ids,
        ..HouseholdChanges::default()
    };

    if let Some(n) = update.default_servings {
        if !(1..=MAX_SERVINGS).contains(&n) {
            return Err(Error::Fixable(format!(
                "default_servings must be between 1 and {MAX_SERVINGS} (got {n})."
            )));
        }
        changes.default_servings = Some(i64::from(n));
    }
    if let Some(meals) = update.planned_meals {
        let meals = normalize_meals(&meals)?;
        changes.planned_meals = Some(serde_json::to_string(&meals).map_err(anyhow::Error::from)?);
    }
    if let Some(week_start) = update.week_start {
        let parsed = WeekStart::parse(&week_start).ok_or_else(|| {
            Error::Fixable(format!(
                "week_start must be \"monday\" or \"sunday\" (got {week_start:?})."
            ))
        })?;
        changes.week_start = Some(parsed.as_str().to_owned());
    }
    if let Some(tz) = update.time_zone {
        changes.time_zone = Some(super::dates::canonical_time_zone(&tz).map_err(Error::Fixable)?);
    }

    let existing_rules = store.household_rules(&household.id).await?;
    let removing = changes.remove_rule_ids.len();
    if existing_rules.len() + update.add_rules.len() > MAX_RULES + removing {
        return Err(Error::Fixable(format!(
            "A household can have at most {MAX_RULES} rules. Remove some with remove_rule_ids first."
        )));
    }
    for rule in update.add_rules {
        changes.add_rules.push(new_rule(rule)?);
    }

    if !update.add_staples.is_empty() || !update.remove_staples.is_empty() {
        let index = store.ingredient_index().await?;
        changes.add_staple_ids = resolve_staples(&index, &update.add_staples)?;
        changes.remove_staple_ids = resolve_staples(&index, &update.remove_staples)?;
        let current = store.staple_ids(&household.id).await?;
        let after = current
            .iter()
            .chain(&changes.add_staple_ids)
            .filter(|id| !changes.remove_staple_ids.contains(id))
            .collect::<std::collections::HashSet<_>>()
            .len();
        if after > MAX_STAPLES {
            return Err(Error::Fixable(format!(
                "A household can have at most {MAX_STAPLES} staples."
            )));
        }
    }

    match store.update_household(&household.id, &changes).await? {
        ChangeOutcome::Applied => {}
        ChangeOutcome::UnknownRuleIds(ids) => {
            return Err(Error::Fixable(format!(
                "No rules with IDs {ids:?}; nothing was changed. Call get_household to see rule IDs."
            )));
        }
    }
    let household = store
        .get_household(&household.id)
        .await?
        .ok_or_else(|| Error::Internal(anyhow::anyhow!("household vanished during update")))?;
    profile(store, &household).await
}

fn normalize_meals(meals: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for meal in meals {
        let meal = meal
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let ok = !meal.is_empty()
            && meal.len() <= 20
            && meal
                .chars()
                .all(|c| c.is_alphanumeric() || c == ' ' || c == '-');
        if !ok {
            return Err(Error::Fixable(format!(
                "Invalid meal name {meal:?}: use short names like \"breakfast\", \"lunch\", or \"dinner\"."
            )));
        }
        if !out.contains(&meal) {
            out.push(meal);
        }
    }
    if out.is_empty() || out.len() > MAX_MEALS {
        return Err(Error::Fixable(format!(
            "planned_meals needs 1 to {MAX_MEALS} meal names, e.g. [\"dinner\"]."
        )));
    }
    Ok(out)
}

fn new_rule(input: NewRuleInput) -> Result<NewRule> {
    let clean = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let note = input.note.as_deref().map(clean).filter(|n| !n.is_empty());
    if note.as_ref().is_some_and(|n| n.len() > MAX_TEXT) {
        return Err(Error::Fixable(format!(
            "Rule notes are limited to {MAX_TEXT} characters."
        )));
    }
    let kind = input.kind.as_str().to_owned();
    let value = match (input.kind, input.value) {
        (RuleKind::AvoidCombination, RuleValue::List(items)) => {
            let mut items: Vec<String> = items
                .iter()
                .map(|i| clean(i).to_lowercase())
                .filter(|i| !i.is_empty())
                .collect();
            items.dedup();
            if items.len() < 2 || items.iter().any(|i| i.len() > MAX_TEXT) {
                return Err(Error::Fixable(
                    "avoid_combination needs a list of two or more ingredients, e.g. [\"fish\", \"cheese\"]."
                        .into(),
                ));
            }
            serde_json::to_string(&items).map_err(anyhow::Error::from)?
        }
        (RuleKind::AvoidCombination, RuleValue::Text(_)) => {
            return Err(Error::Fixable(
                "avoid_combination takes a list of ingredients, e.g. [\"fish\", \"cheese\"]."
                    .into(),
            ));
        }
        (kind, RuleValue::Text(text)) => {
            let text = clean(&text);
            let text = if kind == RuleKind::AvoidIngredient {
                text.to_lowercase()
            } else {
                text
            };
            if text.is_empty() || text.len() > MAX_TEXT {
                return Err(Error::Fixable(format!(
                    "Rule values must be 1 to {MAX_TEXT} characters."
                )));
            }
            text
        }
        (kind, RuleValue::List(_)) => {
            return Err(Error::Fixable(format!(
                "{} takes a single text value; use avoid_combination for a list of ingredients.",
                kind.as_str()
            )));
        }
    };
    Ok(NewRule { kind, value, note })
}

/// Canonical ingredient IDs for staple names. Unknown names are an error listing close matches.
fn resolve_staples(index: &IngredientIndex, names: &[String]) -> Result<Vec<i64>> {
    let mut ids = Vec::new();
    let mut unknown = Vec::new();
    for name in names.iter().filter(|n| !n.trim().is_empty()) {
        match index.lookup(name) {
            Some(canonical) => {
                if !ids.contains(&canonical.id) {
                    ids.push(canonical.id);
                }
            }
            None => {
                let matches = index.close_matches(name, 3);
                unknown.push(if matches.is_empty() {
                    format!("'{}' (no close matches)", name.trim())
                } else {
                    format!("'{}' (close: {})", name.trim(), matches.join(", "))
                });
            }
        }
    }
    if unknown.is_empty() {
        Ok(ids)
    } else {
        Err(Error::Fixable(format!(
            "Unknown ingredients: {}. Use a canonical ingredient name; nothing was changed.",
            unknown.join("; ")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meals_are_normalized() {
        let meals =
            normalize_meals(&["Dinner".into(), " late  lunch ".into(), "dinner".into()]).unwrap();
        assert_eq!(meals, ["dinner", "late lunch"]);
        assert!(normalize_meals(&[]).is_err());
        assert!(normalize_meals(&["din/ner".into()]).is_err());
    }

    #[test]
    fn rules_are_validated() {
        let rule = |kind, value| NewRuleInput {
            kind,
            value,
            note: Some("  strong   dislike ".into()),
        };
        let celery = new_rule(rule(
            RuleKind::AvoidIngredient,
            RuleValue::Text(" Celery ".into()),
        ))
        .unwrap();
        assert_eq!(
            (celery.value.as_str(), celery.note.as_deref()),
            ("celery", Some("strong dislike"))
        );
        let combo = new_rule(rule(
            RuleKind::AvoidCombination,
            RuleValue::List(vec!["Fish".into(), "cheese".into()]),
        ))
        .unwrap();
        assert_eq!(combo.value, r#"["fish","cheese"]"#);
        assert!(
            new_rule(rule(
                RuleKind::AvoidCombination,
                RuleValue::List(vec!["fish".into()])
            ))
            .is_err()
        );
        assert!(
            new_rule(rule(
                RuleKind::AvoidCombination,
                RuleValue::Text("fish".into())
            ))
            .is_err()
        );
        assert!(
            new_rule(rule(
                RuleKind::Prefer,
                RuleValue::List(vec!["a".into(), "b".into()])
            ))
            .is_err()
        );
        assert!(new_rule(rule(RuleKind::Note, RuleValue::Text("   ".into()))).is_err());
        let prefer = new_rule(rule(
            RuleKind::Prefer,
            RuleValue::Text("Quick Weeknights".into()),
        ))
        .unwrap();
        assert_eq!(prefer.value, "Quick Weeknights");
    }
}
