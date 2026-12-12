//! The shopping list across several planned recipes (spec §8), against a real
//! (in-memory) database.

use cookfile::core::Error;
use cookfile::core::aggregate::{self, Amount, IngredientsRequest, ShoppingList};
use cookfile::core::dates::{self, WeekStart};
use cookfile::core::household::{self, HouseholdUpdate};
use cookfile::core::ingredients::Seed;
use cookfile::core::plan::{self, PlanEntryInput, SetPlanRequest};
use cookfile::core::recipes::{self, Context, SaveRequest};
use cookfile::store::{Household, Store};
use jiff::civil::Date;

const FAJITAS: &str = include_str!("fixtures/sheet-pan-chicken-fajitas.cook");
const ORZO: &str = include_str!("fixtures/lemon-orzo-salmon.cook");
const THIGHS: &str = include_str!("fixtures/honey-garlic-chicken-thighs.cook");
const TZ: &str = "America/Chicago";

struct Kitchen {
    store: Store,
    household: Household,
}

impl Kitchen {
    async fn new() -> Self {
        let store = Store::open_in_memory().await.unwrap();
        store.migrate().await.unwrap();
        store.apply_seed(&Seed::embedded().unwrap()).await.unwrap();
        let household = store.create_household("Test kitchen", TZ).await.unwrap();
        let kitchen = Self { store, household };
        for recipe in [FAJITAS, ORZO, THIGHS] {
            recipes::save(
                kitchen.ctx(),
                SaveRequest {
                    cooklang: recipe.into(),
                    ..Default::default()
                },
                65_536,
            )
            .await
            .unwrap();
        }
        kitchen
    }

    fn ctx(&self) -> Context<'_> {
        Context {
            store: &self.store,
            household: &self.household,
            public_url: "https://cook.example.com",
        }
    }

    /// Plan `(day offset from next Monday, slug or note, servings)` slots.
    async fn plan(&self, slots: &[(i64, &str, Option<u32>)]) {
        let entries = slots
            .iter()
            .map(|&(offset, what, servings)| {
                let recipe = !what.contains(' ') && what.contains('-');
                PlanEntryInput {
                    date: day(offset),
                    recipe_slug: recipe.then(|| what.into()),
                    note: (!recipe).then(|| what.into()),
                    servings,
                    ..Default::default()
                }
            })
            .collect();
        plan::set(
            self.ctx(),
            SetPlanRequest {
                entries,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }

    async fn list(&self, days: Option<u32>, include_staples: bool) -> ShoppingList {
        aggregate::plan_ingredients(
            self.ctx(),
            IngredientsRequest {
                start: Some("next_week".into()),
                days,
                include_staples,
            },
        )
        .await
        .unwrap()
    }
}

fn next_monday() -> Date {
    dates::resolve_start("next_week", dates::today_in(TZ), WeekStart::Monday).unwrap()
}

fn day(offset: i64) -> String {
    dates::add_days(next_monday(), offset).to_string()
}

fn amounts(amounts: &[Amount]) -> String {
    amounts
        .iter()
        .map(|a| {
            let value = match (a.quantity, &a.quantity_text) {
                (Some(q), _) => q.to_string(),
                (None, text) => text.clone().unwrap_or_default(),
            };
            match &a.unit {
                Some(unit) => format!("{value} {unit}"),
                None => value,
            }
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

/// `aisle: name = amounts [from]` lines, in list order.
fn layout(list: &ShoppingList) -> Vec<String> {
    let mut lines = Vec::new();
    for aisle in &list.aisles {
        for item in &aisle.items {
            lines.push(format!(
                "{}: {} = {} [{}]{}",
                aisle.aisle,
                item.name,
                amounts(&item.amounts),
                item.from.len(),
                if item.staple { " staple" } else { "" }
            ));
        }
    }
    for item in &list.unmatched {
        lines.push(format!(
            "unmatched: {} = {} [{}]",
            item.raw_name,
            amounts(&item.amounts),
            item.from.len()
        ));
    }
    lines
}

#[tokio::test]
async fn three_recipes_make_one_list() {
    let kitchen = Kitchen::new().await;
    // Fajitas serve 4 and are planned at the household default (2): half of everything.
    kitchen
        .plan(&[
            (0, "sheet-pan-chicken-fajitas", None),
            (1, "lemon-orzo-with-salmon", None),
            (2, "honey-garlic-chicken-thighs", Some(4)),
            (3, "leftovers", None),
        ])
        .await;
    let list = kitchen.list(None, false).await;
    assert_eq!(
        (list.range.start.as_str(), list.range.end.as_str()),
        (day(0).as_str(), day(6).as_str())
    );
    assert_eq!(
        list.recipes,
        [
            "sheet-pan-chicken-fajitas",
            "lemon-orzo-with-salmon",
            "honey-garlic-chicken-thighs"
        ]
    );
    assert_eq!(
        layout(&list),
        [
            "produce: bell pepper = 1.5 [1]",
            "produce: cilantro = a handful [1]",
            "produce: dill = some [1]",
            "produce: garlic = 6 clove [2]",
            "produce: lemon = 1 [1]",
            "produce: lime = 2.5 [2]",
            "produce: yellow onion = 0.5 [1]",
            "meat: chicken breast = 0.75 lb [1]",
            "meat: chicken thigh = 2 lb [1]",
            "seafood: salmon = 2 [1]",
            // No unit conversion in Phase 0: two units, two amounts.
            "dairy: butter = 2 tbsp + 0.25 cup [2]",
            // A range isn't a number, so it's listed as written.
            "dairy: parmesan cheese = 2-3 tbsp [1]",
            "bakery: flour tortilla = 4 [1]",
            "pantry: chicken broth = 2.5 cup [1]",
            "pantry: honey = 3 tbsp [1]",
            "pantry: jasmine rice = 1.5 cup [1]",
            "pantry: olive oil = 1 tbsp [1]",
            "pantry: orzo = 1 cup [1]",
            "pantry: soy sauce = 2 tbsp [1]",
            // A bare mention (`@black pepper{}`) has no amount.
            "spices: black pepper =  [1]",
            "spices: chili powder = 1 tsp [1]",
            "spices: cumin = 0.5 tsp [1]",
            // ½ tsp (fajitas, halved) + ½ tsp fixed (orzo, never scaled) + 1 tsp (thighs).
            "spices: salt = 2 tsp [3]",
            "unmatched: calabrian chili paste = 1 tsp [1]",
        ]
    );
    assert!(list.excluded_staples.is_empty());
    assert_eq!(list.item_count(), 24);
}

#[tokio::test]
async fn staples_are_left_out_unless_asked() {
    let kitchen = Kitchen::new().await;
    household::update(
        &kitchen.store,
        &kitchen.household,
        HouseholdUpdate {
            add_staples: vec!["kosher salt".into(), "olive oil".into(), "flour".into()],
            ..Default::default()
        },
    )
    .await
    .unwrap();
    kitchen
        .plan(&[
            (0, "sheet-pan-chicken-fajitas", None),
            (1, "lemon-orzo-with-salmon", None),
        ])
        .await;

    let list = kitchen.list(None, false).await;
    // Only staples the recipes use are named; flour isn't in either.
    assert_eq!(list.excluded_staples, ["olive oil", "salt"]);
    let lines = layout(&list);
    assert!(
        !lines
            .iter()
            .any(|l| l.contains(": salt =") || l.contains("olive oil"))
    );

    let list = kitchen.list(None, true).await;
    assert!(list.excluded_staples.is_empty());
    let lines = layout(&list);
    assert!(
        lines.contains(&"spices: salt = 1 tsp [2] staple".to_owned()),
        "{lines:#?}"
    );
    assert!(lines.contains(&"pantry: olive oil = 1 tbsp [1] staple".to_owned()));
    assert!(lines.contains(&"produce: lemon = 1 [1]".to_owned()));
}

#[tokio::test]
async fn each_slot_scales_to_its_own_servings() {
    let kitchen = Kitchen::new().await;
    kitchen
        .plan(&[
            (0, "sheet-pan-chicken-fajitas", Some(2)),
            (3, "sheet-pan-chicken-fajitas", Some(8)),
            // Outside a 7-day list.
            (8, "sheet-pan-chicken-fajitas", Some(4)),
        ])
        .await;
    let list = kitchen.list(None, false).await;
    assert_eq!(list.recipes, ["sheet-pan-chicken-fajitas"]);
    let lines = layout(&list);
    // 1.5 lb x 0.5 + 1.5 lb x 2.
    assert!(
        lines.contains(&"meat: chicken breast = 3.75 lb [1]".to_owned()),
        "{lines:#?}"
    );
    // 8 tortillas x 0.5 + 8 x 2.
    assert!(lines.contains(&"bakery: flour tortilla = 20 [1]".to_owned()));

    let two_weeks = kitchen.list(Some(14), false).await;
    let lines = layout(&two_weeks);
    assert!(
        lines.contains(&"meat: chicken breast = 5.25 lb [1]".to_owned()),
        "{lines:#?}"
    );
}

#[tokio::test]
async fn empty_ranges_and_bad_input() {
    let kitchen = Kitchen::new().await;
    kitchen.plan(&[(0, "eat out", None)]).await;
    let list = kitchen.list(None, false).await;
    assert!(list.recipes.is_empty());
    assert!(list.aisles.is_empty() && list.unmatched.is_empty());

    for (request, expected) in [
        (
            IngredientsRequest {
                days: Some(15),
                ..Default::default()
            },
            "days must be between 1 and 14",
        ),
        (
            IngredientsRequest {
                start: Some("someday".into()),
                ..Default::default()
            },
            "next_week",
        ),
    ] {
        match aggregate::plan_ingredients(kitchen.ctx(), request).await {
            Err(Error::Fixable(message)) => assert!(message.contains(expected), "{message}"),
            other => panic!("expected a fixable error, got {other:?}"),
        }
    }
}
