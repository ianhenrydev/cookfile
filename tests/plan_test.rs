//! Household, plan, and history against a real (in-memory) database.

use cookfile::core::Error;
use cookfile::core::dates::{self, WeekStart};
use cookfile::core::history::{self, HistoryRequest, LogCookedRequest};
use cookfile::core::household::{self, HouseholdUpdate, NewRuleInput, RuleKind, RuleValue};
use cookfile::core::ingredients::Seed;
use cookfile::core::plan::{
    self, GetPlanRequest, PlanEntryInput, PlanMode, RangeInput, SetPlanRequest,
};
use cookfile::core::recipes::{self, Context, SaveRequest, SearchRequest};
use cookfile::store::{Household, Store};
use jiff::civil::Date;

const FAJITAS: &str = include_str!("fixtures/sheet-pan-chicken-fajitas.cook");
const ORZO: &str = include_str!("fixtures/lemon-orzo-salmon.cook");
const TZ: &str = "America/Chicago";

struct Kitchen {
    store: Store,
    household: Household,
    member_id: String,
}

impl Kitchen {
    async fn new() -> Self {
        let store = Store::open_in_memory().await.unwrap();
        store.migrate().await.unwrap();
        store.apply_seed(&Seed::embedded().unwrap()).await.unwrap();
        let household = store.create_household("Test kitchen", TZ).await.unwrap();
        let member = store
            .add_member(&household.id, "Alex", "hash")
            .await
            .unwrap();
        let kitchen = Self {
            store,
            household,
            member_id: member.id,
        };
        for recipe in [FAJITAS, ORZO] {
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

    /// Apply an update and reload the household, as each tool call would.
    async fn update(&mut self, update: HouseholdUpdate) -> Result<household::HouseholdView, Error> {
        let result = household::update(&self.store, &self.household, update).await;
        self.household = self
            .store
            .get_household(&self.household.id)
            .await
            .unwrap()
            .unwrap();
        result
    }

    async fn set(&self, request: SetPlanRequest) -> Result<plan::SetPlanOutcome, Error> {
        plan::set(self.ctx(), request).await
    }

    async fn log(
        &self,
        slug: &str,
        date: Option<&str>,
        rating: Option<u8>,
    ) -> history::LogCookedOutcome {
        history::log(
            self.ctx(),
            &self.member_id,
            LogCookedRequest {
                recipe_slug: slug.into(),
                date: date.map(Into::into),
                rating,
                ..Default::default()
            },
        )
        .await
        .unwrap()
    }
}

fn today() -> Date {
    dates::today_in(TZ)
}

fn next_week() -> Date {
    dates::resolve_start("next_week", today(), WeekStart::Monday).unwrap()
}

fn day(offset: i64) -> String {
    dates::add_days(next_week(), offset).to_string()
}

fn entry(date: &str, slug: Option<&str>, note: Option<&str>) -> PlanEntryInput {
    PlanEntryInput {
        date: date.into(),
        recipe_slug: slug.map(Into::into),
        note: note.map(Into::into),
        ..Default::default()
    }
}

fn fixable(result: Result<impl std::fmt::Debug, Error>) -> String {
    match result {
        Err(Error::Fixable(message)) => message,
        other => panic!("expected a fixable error, got {other:?}"),
    }
}

fn codes(warnings: &[recipes::WarningView]) -> Vec<&str> {
    warnings.iter().map(|w| w.code.as_str()).collect()
}

#[tokio::test]
async fn profile_starts_with_schema_defaults() {
    let kitchen = Kitchen::new().await;
    let profile = household::profile(&kitchen.store, &kitchen.household)
        .await
        .unwrap();
    assert_eq!(profile.name, "Test kitchen");
    assert_eq!(profile.time_zone, TZ);
    assert_eq!(profile.week_start, "monday");
    assert_eq!(profile.default_servings, 2);
    assert_eq!(profile.planned_meals, ["dinner"]);
    assert_eq!(profile.members.len(), 1);
    assert_eq!(profile.members[0].name, "Alex");
    assert!(profile.rules.is_empty());
    assert!(profile.staples.is_empty());
}

#[tokio::test]
async fn update_household_settings_rules_and_staples() {
    let mut kitchen = Kitchen::new().await;
    let profile = kitchen
        .update(HouseholdUpdate {
            default_servings: Some(4),
            planned_meals: Some(vec!["Lunch".into(), "dinner".into()]),
            week_start: Some("Sunday".into()),
            time_zone: Some("europe/london".into()),
            add_rules: vec![
                NewRuleInput {
                    kind: RuleKind::AvoidIngredient,
                    value: RuleValue::Text("Celery".into()),
                    note: Some("strong dislike".into()),
                },
                NewRuleInput {
                    kind: RuleKind::AvoidCombination,
                    value: RuleValue::List(vec!["fish".into(), "cheese".into()]),
                    note: None,
                },
                NewRuleInput {
                    kind: RuleKind::Prefer,
                    value: RuleValue::Text("weeknight meals under 45 minutes".into()),
                    note: None,
                },
            ],
            add_staples: vec![
                "kosher salt".into(),
                "Olive Oil".into(),
                "garlic cloves".into(),
            ],
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(profile.default_servings, 4);
    assert_eq!(profile.planned_meals, ["lunch", "dinner"]);
    assert_eq!(profile.week_start, "sunday");
    assert_eq!(profile.time_zone, "Europe/London");
    assert_eq!(profile.staples, ["garlic", "olive oil", "salt"]);
    let rules: Vec<(RuleKind, RuleValue)> = profile
        .rules
        .iter()
        .map(|r| (r.kind, r.value.clone()))
        .collect();
    assert_eq!(
        rules,
        [
            (RuleKind::AvoidIngredient, RuleValue::Text("celery".into())),
            (
                RuleKind::AvoidCombination,
                RuleValue::List(vec!["fish".into(), "cheese".into()])
            ),
            (
                RuleKind::Prefer,
                RuleValue::Text("weeknight meals under 45 minutes".into())
            ),
        ]
    );
    assert_eq!(profile.rules[0].note.as_deref(), Some("strong dislike"));

    // Adding the same rule again is a no-op; removing works by ID.
    let celery_id = profile.rules[0].id;
    let profile = kitchen
        .update(HouseholdUpdate {
            add_rules: vec![NewRuleInput {
                kind: RuleKind::AvoidIngredient,
                value: RuleValue::Text("celery".into()),
                note: None,
            }],
            remove_rule_ids: vec![profile.rules[2].id],
            remove_staples: vec!["garlic".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(profile.rules.len(), 2);
    assert_eq!(profile.rules[0].id, celery_id);
    assert_eq!(profile.staples, ["olive oil", "salt"]);
}

#[tokio::test]
async fn update_household_is_all_or_nothing() {
    let mut kitchen = Kitchen::new().await;
    let msg = fixable(
        kitchen
            .update(HouseholdUpdate {
                default_servings: Some(6),
                add_staples: vec!["rice".into(), "mozarella".into(), "unobtainium".into()],
                ..Default::default()
            })
            .await,
    );
    assert!(msg.contains("'mozarella' (close:"), "{msg}");
    assert!(msg.contains("'unobtainium' (no close matches)"), "{msg}");
    let msg = fixable(
        kitchen
            .update(HouseholdUpdate {
                default_servings: Some(6),
                remove_rule_ids: vec![999],
                ..Default::default()
            })
            .await,
    );
    assert!(msg.contains("No rules with IDs [999]"), "{msg}");
    let profile = household::profile(&kitchen.store, &kitchen.household)
        .await
        .unwrap();
    assert_eq!(profile.default_servings, 2);
    assert!(profile.staples.is_empty());

    let bad = [
        HouseholdUpdate {
            default_servings: Some(0),
            ..Default::default()
        },
        HouseholdUpdate {
            week_start: Some("friday".into()),
            ..Default::default()
        },
        HouseholdUpdate {
            time_zone: Some("Mars/Olympus".into()),
            ..Default::default()
        },
        HouseholdUpdate {
            planned_meals: Some(vec![]),
            ..Default::default()
        },
    ];
    for update in bad {
        fixable(kitchen.update(update).await);
    }
}

#[tokio::test]
async fn rules_added_by_tool_flag_recipes() {
    let mut kitchen = Kitchen::new().await;
    kitchen
        .update(HouseholdUpdate {
            add_rules: vec![NewRuleInput {
                kind: RuleKind::AvoidCombination,
                value: RuleValue::List(vec!["salmon".into(), "parmesan".into()]),
                note: None,
            }],
            ..Default::default()
        })
        .await
        .unwrap();
    let found = recipes::search(kitchen.ctx(), SearchRequest::default())
        .await
        .unwrap();
    let orzo = found
        .results
        .iter()
        .find(|r| r.slug == "lemon-orzo-with-salmon")
        .unwrap();
    assert_eq!(orzo.conflicts.len(), 1);
    assert_eq!(
        orzo.conflicts[0].message,
        "Combines 'salmon' and 'parmesan', which the household avoids together."
    );
}

#[tokio::test]
async fn set_and_get_a_week() {
    let kitchen = Kitchen::new().await;
    let outcome = kitchen
        .set(SetPlanRequest {
            entries: vec![
                entry(&day(0), Some("sheet-pan-chicken-fajitas"), None),
                entry(&day(1), None, Some("leftovers")),
                PlanEntryInput {
                    servings: Some(4),
                    ..entry(
                        &day(2),
                        Some("lemon-orzo-with-salmon"),
                        Some("double for lunches"),
                    )
                },
            ],
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
    assert_eq!(
        (outcome.plan.start.as_str(), outcome.plan.end.as_str()),
        (day(0).as_str(), day(2).as_str())
    );

    let week = plan::get(
        kitchen.ctx(),
        GetPlanRequest {
            start: Some("next_week".into()),
            days: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(week.start, day(0));
    assert_eq!(week.end, day(6));
    assert_eq!(week.entries.len(), 3);
    let first = &week.entries[0];
    assert_eq!(
        (first.weekday.as_str(), first.meal.as_str()),
        ("Mon", "dinner")
    );
    let recipe = first.recipe.as_ref().unwrap();
    assert_eq!(recipe.slug, "sheet-pan-chicken-fajitas");
    assert_eq!(recipe.total_minutes, Some(40));
    // The household default (2) is planned; the link is scaled from the recipe's 4.
    assert_eq!(first.servings, Some(2));
    assert_eq!(
        recipe.web_url,
        "https://cook.example.com/r/sheet-pan-chicken-fajitas?servings=2"
    );
    assert_eq!(week.entries[1].recipe, None);
    assert_eq!(week.entries[1].note.as_deref(), Some("leftovers"));
    assert_eq!(week.entries[1].servings, None);
    assert_eq!(week.entries[2].servings, Some(4));
    assert_eq!(week.entries[2].note.as_deref(), Some("double for lunches"));
    assert_eq!(week.unplanned_dates, [day(3), day(4), day(5), day(6)]);

    // Merge replaces a slot and clears another; the rest stays.
    kitchen
        .set(SetPlanRequest {
            entries: vec![
                entry(&day(0), None, Some("eat out")),
                entry(&day(1), None, None),
            ],
            ..Default::default()
        })
        .await
        .unwrap();
    let week = plan::get(
        kitchen.ctx(),
        GetPlanRequest {
            start: Some(day(0)),
            days: Some(3),
        },
    )
    .await
    .unwrap();
    let notes: Vec<(String, Option<String>)> = week
        .entries
        .iter()
        .map(|e| (e.date.clone(), e.note.clone()))
        .collect();
    assert_eq!(
        notes,
        [
            (day(0), Some("eat out".into())),
            (day(2), Some("double for lunches".into()))
        ]
    );

    // replace_range clears the range first.
    let outcome = kitchen
        .set(SetPlanRequest {
            entries: vec![entry(&day(3), Some("sheet-pan-chicken-fajitas"), None)],
            mode: PlanMode::ReplaceRange,
            range: Some(RangeInput {
                start: "next_week".into(),
                end: None,
            }),
        })
        .await
        .unwrap();
    assert_eq!(outcome.plan.entries.len(), 1);
    assert_eq!(outcome.plan.entries[0].date, day(3));
    assert_eq!(outcome.plan.unplanned_dates.len(), 6);
}

#[tokio::test]
async fn set_plan_is_all_or_nothing_and_explains_fixes() {
    let kitchen = Kitchen::new().await;
    let msg = fixable(
        kitchen
            .set(SetPlanRequest {
                entries: vec![
                    entry(&day(0), Some("sheet-pan-chicken-fajitas"), None),
                    entry(&day(1), Some("no-such-recipe"), None),
                ],
                ..Default::default()
            })
            .await,
    );
    assert!(
        msg.starts_with("Entry 2: no recipe with slug \"no-such-recipe\""),
        "{msg}"
    );
    let week = plan::get(
        kitchen.ctx(),
        GetPlanRequest {
            start: Some("next_week".into()),
            days: None,
        },
    )
    .await
    .unwrap();
    assert!(week.entries.is_empty(), "nothing was written");

    let cases: Vec<(SetPlanRequest, &str)> = vec![
        (
            SetPlanRequest {
                entries: vec![entry(
                    "next tuesday",
                    Some("sheet-pan-chicken-fajitas"),
                    None,
                )],
                ..Default::default()
            },
            "Entry 1: Invalid date",
        ),
        (
            SetPlanRequest {
                entries: vec![PlanEntryInput {
                    meal: Some("breakfast".into()),
                    ..entry(&day(0), Some("sheet-pan-chicken-fajitas"), None)
                }],
                ..Default::default()
            },
            "isn't one of the household's planned meals (dinner)",
        ),
        (
            SetPlanRequest {
                entries: vec![
                    entry(&day(0), None, Some("leftovers")),
                    entry(&day(0), None, Some("eat out")),
                ],
                ..Default::default()
            },
            "appears twice",
        ),
        (
            SetPlanRequest {
                entries: vec![entry(&day(0), None, Some("leftovers"))],
                mode: PlanMode::ReplaceRange,
                range: None,
            },
            "replace_range needs a range",
        ),
        (
            SetPlanRequest {
                entries: vec![entry(&day(9), None, Some("leftovers"))],
                mode: PlanMode::ReplaceRange,
                range: Some(RangeInput {
                    start: day(0),
                    end: None,
                }),
            },
            "is outside the range",
        ),
        (
            SetPlanRequest {
                entries: vec![
                    entry(&day(0), None, Some("leftovers")),
                    entry(&day(40), None, Some("leftovers")),
                ],
                ..Default::default()
            },
            "set at most 31 days at a time",
        ),
        (
            SetPlanRequest {
                entries: vec![PlanEntryInput {
                    servings: Some(0),
                    ..entry(&day(0), Some("sheet-pan-chicken-fajitas"), None)
                }],
                ..Default::default()
            },
            "servings must be between 1 and 100",
        ),
        (SetPlanRequest::default(), "No entries to set"),
    ];
    for (request, expected) in cases {
        let msg = fixable(kitchen.set(request).await);
        assert!(msg.contains(expected), "expected {expected:?} in {msg:?}");
    }
}

#[tokio::test]
async fn set_plan_warns_about_conflicts_repeats_and_recent_meals() {
    let mut kitchen = Kitchen::new().await;
    kitchen
        .update(HouseholdUpdate {
            add_rules: vec![NewRuleInput {
                kind: RuleKind::AvoidIngredient,
                value: RuleValue::Text("lime".into()),
                note: None,
            }],
            ..Default::default()
        })
        .await
        .unwrap();
    kitchen
        .log("lemon-orzo-with-salmon", Some("yesterday"), None)
        .await;
    let outcome = kitchen
        .set(SetPlanRequest {
            entries: vec![
                entry(&day(0), Some("sheet-pan-chicken-fajitas"), None),
                entry(&day(2), Some("lemon-orzo-with-salmon"), None),
                entry(&day(4), Some("sheet-pan-chicken-fajitas"), None),
                entry(
                    &dates::add_days(today(), -3).to_string(),
                    None,
                    Some("leftovers"),
                ),
            ],
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        codes(&outcome.warnings),
        [
            "past_date",
            "recently_cooked",
            "rule_conflict",
            "repeat_in_plan"
        ],
        "{:?}",
        outcome.warnings
    );
    assert_eq!(
        outcome.warnings[2].message,
        "sheet-pan-chicken-fajitas: Contains 'lime', which the household avoids."
    );
    assert!(
        outcome.warnings[3]
            .message
            .starts_with("sheet-pan-chicken-fajitas is planned 2 times")
    );
}

#[tokio::test]
async fn log_cooked_updates_stats_and_tested() {
    let kitchen = Kitchen::new().await;
    let first = history::log(
        kitchen.ctx(),
        &kitchen.member_id,
        LogCookedRequest {
            recipe_slug: "sheet-pan-chicken-fajitas".into(),
            date: None,
            rating: Some(4),
            notes: Some("more garlic next time".into()),
            mark_tested: true,
        },
    )
    .await
    .unwrap();
    assert!(first.logged && !first.updated_existing && first.tested);
    assert_eq!(first.date, today().to_string());
    assert_eq!(first.stats.times_cooked, 1);
    assert_eq!(first.stats.avg_rating, Some(4.0));

    // Logging the same recipe and date again updates that entry.
    let again = kitchen
        .log("sheet-pan-chicken-fajitas", Some("today"), Some(5))
        .await;
    assert!(again.updated_existing);
    assert_eq!(again.stats.times_cooked, 1);
    assert_eq!(again.stats.avg_rating, Some(5.0));

    let earlier = kitchen
        .log("sheet-pan-chicken-fajitas", Some("yesterday"), Some(3))
        .await;
    assert_eq!(earlier.stats.times_cooked, 2);
    assert_eq!(earlier.stats.avg_rating, Some(4.0));
    assert_eq!(earlier.stats.last_cooked, Some(today().to_string()));

    let recipe = recipes::get(
        kitchen.ctx(),
        recipes::GetRequest {
            slug: "sheet-pan-chicken-fajitas".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(recipe.tested);

    let log = |slug: &str, date: &str, rating| {
        history::log(
            kitchen.ctx(),
            &kitchen.member_id,
            LogCookedRequest {
                recipe_slug: slug.into(),
                date: Some(date.into()),
                rating,
                ..Default::default()
            },
        )
    };
    assert!(
        fixable(log("sheet-pan-chicken-fajitas", "tomorrow", None).await).contains("in the future")
    );
    assert!(fixable(log("sheet-pan-chicken-fajitas", "today", Some(6)).await).contains("1 to 5"));
    assert!(fixable(log("nope", "today", None).await).contains("No recipe with slug \"nope\""));
}

#[tokio::test]
async fn history_window_limit_and_summary() {
    let kitchen = Kitchen::new().await;
    let ago = |days: i64| dates::add_days(today(), -days).to_string();
    kitchen
        .log("sheet-pan-chicken-fajitas", Some(&ago(1)), Some(4))
        .await;
    kitchen
        .log("lemon-orzo-with-salmon", Some(&ago(3)), Some(5))
        .await;
    kitchen
        .log("sheet-pan-chicken-fajitas", Some(&ago(10)), Some(5))
        .await;
    kitchen
        .log("sheet-pan-chicken-fajitas", Some(&ago(40)), None)
        .await;

    let recent = history::history(kitchen.ctx(), HistoryRequest::default())
        .await
        .unwrap();
    assert_eq!(recent.since, Some(ago(27)));
    assert_eq!(recent.total_entries, 3);
    let dates: Vec<&str> = recent.entries.iter().map(|e| e.date.as_str()).collect();
    assert_eq!(dates, [ago(1), ago(3), ago(10)]);
    assert_eq!(recent.entries[0].logged_by.as_deref(), Some("Alex"));
    assert_eq!(
        recent.summary.most_cooked[0].slug,
        "sheet-pan-chicken-fajitas"
    );
    assert_eq!(recent.summary.most_cooked[0].count, 2);
    assert_eq!(recent.summary.top_rated[0].slug, "lemon-orzo-with-salmon");
    assert_eq!(recent.summary.top_rated[1].avg_rating, 4.5);

    let limited = history::history(
        kitchen.ctx(),
        HistoryRequest {
            limit: Some(1),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!((limited.entries.len(), limited.total_entries), (1, 3));
    assert_eq!(
        limited.summary.most_cooked[0].count, 2,
        "summary ignores limit"
    );

    let one = history::history(
        kitchen.ctx(),
        HistoryRequest {
            recipe_slug: Some("sheet-pan-chicken-fajitas".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(one.since, None);
    assert_eq!(one.total_entries, 3);

    let msg = fixable(
        history::history(
            kitchen.ctx(),
            HistoryRequest {
                days: Some(0),
                ..Default::default()
            },
        )
        .await,
    );
    assert!(msg.contains("between 1 and 365"), "{msg}");
}

#[tokio::test]
async fn plans_and_history_are_per_household() {
    let kitchen = Kitchen::new().await;
    let other = kitchen
        .store
        .create_household("Neighbors", TZ)
        .await
        .unwrap();
    let theirs = Context {
        store: &kitchen.store,
        household: &other,
        public_url: "https://cook.example.com",
    };
    kitchen
        .log("sheet-pan-chicken-fajitas", None, Some(5))
        .await;
    kitchen
        .set(SetPlanRequest {
            entries: vec![entry(&day(0), Some("sheet-pan-chicken-fajitas"), None)],
            ..Default::default()
        })
        .await
        .unwrap();

    let msg = fixable(
        plan::set(
            theirs,
            SetPlanRequest {
                entries: vec![entry(&day(0), Some("sheet-pan-chicken-fajitas"), None)],
                ..Default::default()
            },
        )
        .await,
    );
    assert!(msg.contains("no recipe with slug"), "{msg}");
    let week = plan::get(
        theirs,
        GetPlanRequest {
            start: Some("next_week".into()),
            days: None,
        },
    )
    .await
    .unwrap();
    assert!(week.entries.is_empty());
    let history = history::history(theirs, HistoryRequest::default())
        .await
        .unwrap();
    assert_eq!(history.total_entries, 0);
    fixable(
        history::log(
            theirs,
            &kitchen.member_id,
            LogCookedRequest {
                recipe_slug: "sheet-pan-chicken-fajitas".into(),
                ..Default::default()
            },
        )
        .await,
    );
}
