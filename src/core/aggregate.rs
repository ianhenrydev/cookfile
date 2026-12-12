//! The shopping list behind `get_plan_ingredients` (spec §7.8, §8): the planned
//! recipes' ingredients for a date range, scaled to the planned servings and
//! combined per ingredient and unit.
//!
//! Phase 0 converts no units: an ingredient needed in two units lists two amounts.

use std::collections::{BTreeSet, HashMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::Result;
use super::ingredients::AISLES;
use super::plan::resolve_window;
use super::recipes::Context;
use super::scaling::{scale, tidy};
use crate::store::IngredientRow;

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct IngredientsRequest {
    /// First day: `YYYY-MM-DD`, `today`, `tomorrow`, `this_week` (default), `next_week`, or `last_week`.
    #[serde(default)]
    pub start: Option<String>,
    /// How many days to cover (1-14, default 7).
    #[serde(default)]
    pub days: Option<u32>,
    /// Also list the household's staples, flagged with `staple: true` (default false).
    #[serde(default)]
    pub include_staples: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DateRange {
    /// `YYYY-MM-DD`.
    pub start: String,
    /// `YYYY-MM-DD`, inclusive.
    pub end: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Amount {
    /// Total across the planned recipes, scaled to planned servings. Null for amounts
    /// that aren't a number (see `quantity_text`).
    pub quantity: Option<f64>,
    /// Normalized unit (`tbsp`, `cup`, `lb`, `clove`...); null for a plain count.
    pub unit: Option<String>,
    /// An amount that isn't a number, as written and unscaled: "some", "2-3".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ShoppingItem {
    /// The canonical ingredient name.
    pub name: String,
    /// One amount per unit; empty when the recipes give no amount ("salt and pepper").
    pub amounts: Vec<Amount>,
    /// Slugs of the planned recipes that use it.
    pub from: Vec<String>,
    /// A household staple, listed because `include_staples` was set.
    pub staple: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AisleGroup {
    /// `produce`, `meat`, `seafood`, `dairy`, `bakery`, `pantry`, `spices`, `frozen`, or `other`.
    pub aisle: String,
    pub items: Vec<ShoppingItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UnmatchedItem {
    /// The name as the recipe wrote it, lowercased.
    pub raw_name: String,
    pub amounts: Vec<Amount>,
    pub from: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ShoppingList {
    pub range: DateRange,
    /// Slugs of the recipes planned in the range, in plan order.
    pub recipes: Vec<String>,
    /// Ingredients by aisle, in store order.
    pub aisles: Vec<AisleGroup>,
    /// Ingredients Cookfile doesn't recognize; add them to the list as written.
    pub unmatched: Vec<UnmatchedItem>,
    /// Staples the recipes use that were left off the list.
    pub excluded_staples: Vec<String>,
}

impl ShoppingList {
    /// Items on the list, matched and unmatched.
    pub fn item_count(&self) -> usize {
        self.aisles.iter().map(|a| a.items.len()).sum::<usize>() + self.unmatched.len()
    }
}

/// The shopping list for the planned recipes in a `start` + `days` window.
pub async fn plan_ingredients(
    ctx: Context<'_>,
    request: IngredientsRequest,
) -> Result<ShoppingList> {
    let (start, end) = resolve_window(ctx.household, request.start.as_deref(), request.days)?;
    let (start, end) = (start.to_string(), end.to_string());
    let entries = ctx
        .store
        .plan_entries(&ctx.household.id, &start, &end)
        .await?;

    let mut rows: HashMap<&str, Vec<IngredientRow>> = HashMap::new();
    for entry in &entries {
        if let Some(id) = entry.recipe_id.as_deref()
            && !rows.contains_key(id)
        {
            rows.insert(id, ctx.store.recipe_ingredients(id).await?);
        }
    }
    let portions: Vec<Portion<'_>> = entries
        .iter()
        .filter_map(|entry| {
            let id = entry.recipe_id.as_deref()?;
            let servings = entry.servings.unwrap_or(ctx.household.default_servings);
            let base = entry.recipe_servings.unwrap_or(servings).max(1);
            #[allow(clippy::cast_precision_loss)]
            let factor = servings.max(1) as f64 / base as f64;
            Some(Portion {
                slug: entry.recipe_slug.as_deref()?,
                factor,
                rows: &rows[id],
            })
        })
        .collect();

    let mut recipes: Vec<String> = Vec::new();
    for portion in &portions {
        if !recipes.iter().any(|s| s == portion.slug) {
            recipes.push(portion.slug.to_owned());
        }
    }
    let staples = ctx.store.staple_ids(&ctx.household.id).await?;
    let combined = combine(&portions, &staples, request.include_staples);
    Ok(ShoppingList {
        range: DateRange { start, end },
        recipes,
        aisles: combined.aisles,
        unmatched: combined.unmatched,
        excluded_staples: combined.excluded_staples,
    })
}

/// One planned recipe: its ingredients and the factor that scales them to the
/// planned servings.
#[derive(Debug, Clone, Copy)]
pub struct Portion<'a> {
    pub slug: &'a str,
    pub factor: f64,
    pub rows: &'a [IngredientRow],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Combined {
    pub aisles: Vec<AisleGroup>,
    pub unmatched: Vec<UnmatchedItem>,
    pub excluded_staples: Vec<String>,
}

/// What groups ingredients: the canonical ingredient, or the normalized raw name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Matched(i64),
    Unmatched(String),
}

struct Group {
    name: String,
    aisle: Option<String>,
    staple: bool,
    /// Numeric totals per unit, in first-seen order.
    totals: Vec<(Option<String>, f64)>,
    /// Text amounts as (unit, text), each listed once.
    texts: Vec<(Option<String>, String)>,
    from: Vec<String>,
}

/// Combine planned recipes' ingredients (spec §8):
///
/// 1. Within one recipe, numeric amounts of an ingredient in one unit add up first,
///    then scale by the portion's factor, so each recipe contributes what its own
///    scaled page shows. Fixed amounts (`@salt{=1%tsp}`) never scale.
/// 2. Across recipes, amounts add up per ingredient and unit. Different units stay
///    separate amounts. Text amounts ("some", "2-3") are listed once each, unscaled.
/// 3. Staples are left out (and named in `excluded_staples`) unless `include_staples`.
/// 4. Matched ingredients group by aisle in store order; the rest go to `unmatched`.
pub fn combine(
    portions: &[Portion<'_>],
    staples: &HashSet<i64>,
    include_staples: bool,
) -> Combined {
    let mut order: Vec<Key> = Vec::new();
    let mut groups: HashMap<Key, Group> = HashMap::new();
    let mut excluded: BTreeSet<String> = BTreeSet::new();

    for portion in portions {
        // (key, unit, fixed) -> this recipe's unscaled total.
        let mut sums: Vec<(Key, Option<String>, bool, f64)> = Vec::new();
        for row in portion.rows {
            let staple = row.ingredient_id.is_some_and(|id| staples.contains(&id));
            let name = match &row.canonical_name {
                Some(canonical) => canonical.clone(),
                None => row.raw_name.trim().to_lowercase(),
            };
            if staple && !include_staples {
                excluded.insert(name);
                continue;
            }
            let key = match row.ingredient_id {
                Some(id) => Key::Matched(id),
                None => Key::Unmatched(row.normalized_name.clone()),
            };
            let group = groups.entry(key.clone()).or_insert_with(|| {
                order.push(key.clone());
                Group {
                    name,
                    aisle: row.aisle.clone(),
                    staple,
                    totals: Vec::new(),
                    texts: Vec::new(),
                    from: Vec::new(),
                }
            });
            if !group.from.iter().any(|slug| slug == portion.slug) {
                group.from.push(portion.slug.to_owned());
            }
            match (row.quantity, &row.quantity_text) {
                (Some(quantity), _) => {
                    match sums.iter_mut().find(|(k, unit, fixed, _)| {
                        *k == key && *unit == row.unit && *fixed == row.fixed
                    }) {
                        Some((.., sum)) => *sum += quantity,
                        None => sums.push((key, row.unit.clone(), row.fixed, quantity)),
                    }
                }
                (None, Some(text)) => {
                    let text = (row.unit.clone(), text.clone());
                    if !group.texts.contains(&text) {
                        group.texts.push(text);
                    }
                }
                // A bare mention (`@black pepper{}`): listed, with no amount.
                (None, None) => {}
            }
        }
        for (key, unit, fixed, sum) in sums {
            let amount = if fixed {
                sum
            } else {
                scale(sum, unit.as_deref(), portion.factor)
            };
            let group = groups.get_mut(&key).expect("every summed key has a group");
            match group.totals.iter_mut().find(|(u, _)| *u == unit) {
                Some((_, total)) => *total += amount,
                None => group.totals.push((unit, amount)),
            }
        }
    }

    let mut aisles: Vec<AisleGroup> = Vec::new();
    let mut unmatched: Vec<UnmatchedItem> = Vec::new();
    for key in order {
        let group = groups.remove(&key).expect("every ordered key has a group");
        let amounts: Vec<Amount> = group
            .totals
            .into_iter()
            .map(|(unit, total)| Amount {
                quantity: Some(tidy(total)),
                unit,
                quantity_text: None,
            })
            .chain(group.texts.into_iter().map(|(unit, text)| Amount {
                quantity: None,
                unit,
                quantity_text: Some(text),
            }))
            .collect();
        match key {
            Key::Matched(_) => {
                let aisle = group.aisle.unwrap_or_else(|| "other".to_owned());
                let item = ShoppingItem {
                    name: group.name,
                    amounts,
                    from: group.from,
                    staple: group.staple,
                };
                match aisles.iter_mut().find(|a| a.aisle == aisle) {
                    Some(existing) => existing.items.push(item),
                    None => aisles.push(AisleGroup {
                        aisle,
                        items: vec![item],
                    }),
                }
            }
            Key::Unmatched(_) => unmatched.push(UnmatchedItem {
                raw_name: group.name,
                amounts,
                from: group.from,
            }),
        }
    }

    let rank = |aisle: &str| {
        AISLES
            .iter()
            .position(|a| *a == aisle)
            .unwrap_or(AISLES.len())
    };
    aisles.sort_by(|a, b| (rank(&a.aisle), &a.aisle).cmp(&(rank(&b.aisle), &b.aisle)));
    for aisle in &mut aisles {
        aisle.items.sort_by(|a, b| a.name.cmp(&b.name));
    }
    unmatched.sort_by(|a, b| a.raw_name.cmp(&b.raw_name));
    Combined {
        aisles,
        unmatched,
        excluded_staples: excluded.into_iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An ingredient row: `canonical` as `(id, name, aisle)`, or `None` if unmatched.
    fn row(
        raw: &str,
        canonical: Option<(i64, &str, Option<&str>)>,
        quantity: Option<f64>,
        text: Option<&str>,
        unit: Option<&str>,
    ) -> IngredientRow {
        IngredientRow {
            position: 0,
            raw_name: raw.into(),
            normalized_name: crate::core::ingredients::normalize_name(raw),
            ingredient_id: canonical.map(|c| c.0),
            canonical_name: canonical.map(|c| c.1.into()),
            aisle: canonical.and_then(|c| c.2.map(Into::into)),
            quantity,
            quantity_text: text.map(Into::into).or(quantity.map(|q| q.to_string())),
            unit: unit.map(Into::into),
            note: None,
            fixed: false,
        }
    }

    const BUTTER: Option<(i64, &str, Option<&str>)> = Some((1, "butter", Some("dairy")));
    const GARLIC: Option<(i64, &str, Option<&str>)> = Some((2, "garlic", Some("produce")));
    const SALT: Option<(i64, &str, Option<&str>)> = Some((3, "salt", Some("spices")));
    const LEMON: Option<(i64, &str, Option<&str>)> = Some((4, "lemon", Some("produce")));
    const MYSTERY: Option<(i64, &str, Option<&str>)> = Some((5, "mystery", None));

    fn amounts(item: &ShoppingItem) -> Vec<(Option<f64>, Option<&str>, Option<&str>)> {
        item.amounts
            .iter()
            .map(|a| (a.quantity, a.unit.as_deref(), a.quantity_text.as_deref()))
            .collect()
    }

    fn item<'a>(combined: &'a Combined, name: &str) -> &'a ShoppingItem {
        combined
            .aisles
            .iter()
            .flat_map(|a| &a.items)
            .find(|i| i.name == name)
            .unwrap_or_else(|| panic!("no item {name}"))
    }

    #[test]
    fn sums_per_unit_and_keeps_units_apart() {
        let a = [
            row("butter", BUTTER, Some(1.0), None, Some("tbsp")),
            row("Butter", BUTTER, Some(1.0), None, Some("tbsp")),
            row("garlic cloves", GARLIC, Some(2.0), None, Some("clove")),
        ];
        let b = [
            row("unsalted butter", BUTTER, Some(0.25), None, Some("cup")),
            row("garlic", GARLIC, Some(4.0), None, Some("clove")),
        ];
        let combined = combine(
            &[
                Portion {
                    slug: "a",
                    factor: 1.0,
                    rows: &a,
                },
                Portion {
                    slug: "b",
                    factor: 1.0,
                    rows: &b,
                },
            ],
            &HashSet::new(),
            false,
        );
        let butter = item(&combined, "butter");
        assert_eq!(
            amounts(butter),
            [
                (Some(2.0), Some("tbsp"), None),
                (Some(0.25), Some("cup"), None)
            ]
        );
        assert_eq!(butter.from, ["a", "b"]);
        assert_eq!(
            amounts(item(&combined, "garlic")),
            [(Some(6.0), Some("clove"), None)]
        );
    }

    #[test]
    fn scales_each_recipe_before_adding_but_not_fixed_amounts() {
        let mut fixed_salt = row("salt", SALT, Some(0.5), None, Some("tsp"));
        fixed_salt.fixed = true;
        let a = [
            row("lemon", LEMON, Some(1.0), None, None),
            row("lemon", LEMON, Some(1.0), None, None),
            fixed_salt,
        ];
        let b = [
            row("lemons", LEMON, Some(3.0), None, None),
            row("salt", SALT, Some(1.0), None, Some("tsp")),
        ];
        let combined = combine(
            &[
                // 2 lemons x 0.75 = 1.5; fixed salt stays 0.5.
                Portion {
                    slug: "a",
                    factor: 0.75,
                    rows: &a,
                },
                // 3 lemons x 1/3 = 1; 1 tsp salt x 1/3 rounds to the nearest 1/4 tsp.
                Portion {
                    slug: "b",
                    factor: 1.0 / 3.0,
                    rows: &b,
                },
            ],
            &HashSet::new(),
            false,
        );
        assert_eq!(amounts(item(&combined, "lemon")), [(Some(2.5), None, None)]);
        assert_eq!(
            amounts(item(&combined, "salt")),
            [(Some(0.75), Some("tsp"), None)]
        );
    }

    #[test]
    fn text_amounts_and_bare_mentions() {
        let a = [
            row("garlic", GARLIC, None, Some("to taste"), None),
            row("lemon", LEMON, None, None, None),
            row("parmesan", None, None, Some("2-3"), Some("tbsp")),
        ];
        let b = [
            row("garlic", GARLIC, Some(2.0), None, Some("clove")),
            row("garlic", GARLIC, None, Some("to taste"), None),
            row("Parmesan", None, Some(0.5), None, Some("cup")),
        ];
        let combined = combine(
            &[
                Portion {
                    slug: "a",
                    factor: 2.0,
                    rows: &a,
                },
                Portion {
                    slug: "b",
                    factor: 1.0,
                    rows: &b,
                },
            ],
            &HashSet::new(),
            false,
        );
        assert_eq!(
            amounts(item(&combined, "garlic")),
            [
                (Some(2.0), Some("clove"), None),
                (None, None, Some("to taste"))
            ]
        );
        assert!(item(&combined, "lemon").amounts.is_empty());
        assert_eq!(
            combined.unmatched.len(),
            1,
            "unmatched names group across case"
        );
        let parmesan = &combined.unmatched[0];
        assert_eq!(parmesan.raw_name, "parmesan");
        assert_eq!(parmesan.from, ["a", "b"]);
        let parmesan: Vec<_> = parmesan
            .amounts
            .iter()
            .map(|a| (a.quantity, a.unit.as_deref(), a.quantity_text.as_deref()))
            .collect();
        assert_eq!(
            parmesan,
            [
                (Some(0.5), Some("cup"), None),
                (None, Some("tbsp"), Some("2-3"))
            ]
        );
    }

    #[test]
    fn staples_are_left_out_unless_asked() {
        let a = [
            row("kosher salt", SALT, Some(1.0), None, Some("tsp")),
            row("garlic", GARLIC, Some(2.0), None, Some("clove")),
        ];
        let portions = [Portion {
            slug: "a",
            factor: 1.0,
            rows: &a,
        }];
        let staples = HashSet::from([3]);

        let without = combine(&portions, &staples, false);
        assert_eq!(without.excluded_staples, ["salt"]);
        assert_eq!(without.aisles.len(), 1);
        assert!(!item(&without, "garlic").staple);

        let with = combine(&portions, &staples, true);
        assert!(with.excluded_staples.is_empty());
        assert!(item(&with, "salt").staple);
    }

    #[test]
    fn aisles_follow_store_order() {
        let a = [
            row("mystery", MYSTERY, Some(1.0), None, None),
            row("salt", SALT, Some(1.0), None, Some("tsp")),
            row("lemon", LEMON, Some(1.0), None, None),
            row("butter", BUTTER, Some(1.0), None, Some("tbsp")),
            row("garlic", GARLIC, Some(1.0), None, Some("clove")),
        ];
        let combined = combine(
            &[Portion {
                slug: "a",
                factor: 1.0,
                rows: &a,
            }],
            &HashSet::new(),
            false,
        );
        let layout: Vec<(&str, Vec<&str>)> = combined
            .aisles
            .iter()
            .map(|a| {
                (
                    a.aisle.as_str(),
                    a.items.iter().map(|i| i.name.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            layout,
            [
                ("produce", vec!["garlic", "lemon"]),
                ("dairy", vec!["butter"]),
                ("spices", vec!["salt"]),
                ("other", vec!["mystery"]),
            ]
        );
    }
}
