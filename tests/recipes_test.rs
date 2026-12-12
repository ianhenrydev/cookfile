//! Recipe save / get / search against a real (in-memory) database.

use cookfile::core::Error;
use cookfile::core::cooklang::Origin;
use cookfile::core::ingredients::Seed;
use cookfile::core::recipes::{
    self, Context, GetRequest, RecipeView, SaveOutcome, SaveRequest, SearchOutcome, SearchRequest,
    Sort,
};
use cookfile::store::{Household, Store};

const FAJITAS: &str = include_str!("fixtures/sheet-pan-chicken-fajitas.cook");
const ORZO: &str = include_str!("fixtures/lemon-orzo-salmon.cook");
const MAX_BYTES: usize = 65_536;
const PUBLIC_URL: &str = "https://cook.example.com";

async fn setup() -> (Store, Household) {
    let store = Store::open_in_memory().await.unwrap();
    store.migrate().await.unwrap();
    store.apply_seed(&Seed::embedded().unwrap()).await.unwrap();
    let household = store
        .create_household("Test kitchen", "America/Chicago")
        .await
        .unwrap();
    (store, household)
}

fn ctx<'a>(store: &'a Store, household: &'a Household) -> Context<'a> {
    Context {
        store,
        household,
        public_url: PUBLIC_URL,
    }
}

async fn save(store: &Store, household: &Household, cooklang: &str) -> SaveOutcome {
    recipes::save(
        ctx(store, household),
        SaveRequest {
            cooklang: cooklang.into(),
            ..Default::default()
        },
        MAX_BYTES,
    )
    .await
    .unwrap()
}

async fn save_err(store: &Store, household: &Household, request: SaveRequest) -> String {
    match recipes::save(ctx(store, household), request, MAX_BYTES).await {
        Err(Error::Fixable(message)) => message,
        other => panic!("expected a fixable error, got {other:?}"),
    }
}

async fn get(
    store: &Store,
    household: &Household,
    slug: &str,
    servings: Option<u32>,
) -> RecipeView {
    recipes::get(
        ctx(store, household),
        GetRequest {
            slug: slug.into(),
            servings,
            include_source: false,
        },
    )
    .await
    .unwrap()
}

async fn search(store: &Store, household: &Household, request: SearchRequest) -> SearchOutcome {
    recipes::search(ctx(store, household), request)
        .await
        .unwrap()
}

fn slugs(outcome: &SearchOutcome) -> Vec<&str> {
    outcome.results.iter().map(|r| r.slug.as_str()).collect()
}

async fn add_rule(
    store: &Store,
    household: &Household,
    kind: &str,
    value: &str,
    note: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO household_rule (household_id, kind, value, note, created_at)
         VALUES (?, ?, ?, ?, '2026-12-01T00:00:00Z')",
    )
    .bind(&household.id)
    .bind(kind)
    .bind(value)
    .bind(note)
    .execute(store.pool())
    .await
    .unwrap();
}

async fn log_cook(store: &Store, household: &Household, slug: &str, on: &str, rating: Option<i64>) {
    sqlx::query(
        "INSERT INTO cook_log (id, household_id, recipe_id, cooked_on, rating, created_at)
         SELECT ?, household_id, id, ?, ?, '2026-12-01T00:00:00Z'
         FROM recipe WHERE household_id = ? AND slug = ?",
    )
    .bind(ulid::Ulid::generate().to_string())
    .bind(on)
    .bind(rating)
    .bind(&household.id)
    .bind(slug)
    .execute(store.pool())
    .await
    .unwrap();
}

#[tokio::test]
async fn seed_is_idempotent() {
    let (store, _) = setup().await;
    let again = store.apply_seed(&Seed::embedded().unwrap()).await.unwrap();
    assert_eq!(again.ingredients_added, 0);
    assert_eq!(again.aliases_added, 0);
    assert!(
        store
            .ingredient_index()
            .await
            .unwrap()
            .lookup("Kosher Salt")
            .is_some()
    );
}

#[tokio::test]
async fn save_and_get_the_spec_example() {
    let (store, household) = setup().await;
    let saved = save(&store, &household, FAJITAS).await;
    assert_eq!(saved.slug, "sheet-pan-chicken-fajitas");
    assert!(saved.created);
    assert_eq!(saved.ingredient_count, 9);
    assert_eq!(saved.step_count, 5);
    assert_eq!(
        saved.web_url,
        "https://cook.example.com/r/sheet-pan-chicken-fajitas"
    );
    assert!(saved.warnings.is_empty(), "{:?}", saved.warnings);

    let recipe = get(&store, &household, "sheet-pan-chicken-fajitas", None).await;
    assert_eq!(recipe.title, "Sheet Pan Chicken Fajitas");
    assert_eq!(
        recipe.description.as_deref(),
        Some("Weeknight fajitas with one pan to wash.")
    );
    assert_eq!((recipe.servings, recipe.base_servings), (4, 4));
    assert_eq!(recipe.total_minutes, Some(40));
    assert_eq!(
        recipe.tags,
        ["chicken", "sheet-pan", "weeknight", "mexican"]
    );
    assert_eq!(recipe.origin, "generated");
    assert!(!recipe.tested);
    assert_eq!(recipe.cookware, ["sheet pan"]);
    assert_eq!(recipe.steps.len(), 5);
    assert_eq!(recipe.steps[0].text, "Heat the oven to 425°F.");
    assert_eq!(
        recipe.steps[3].text,
        "Roast for 20 minutes, until the chicken reaches 165°F."
    );
    assert_eq!(recipe.steps[3].timers.len(), 1);
    assert_eq!(recipe.steps[3].timers[0].quantity, Some(20.0));
    assert_eq!(recipe.steps[3].timers[0].unit.as_deref(), Some("minutes"));
    assert_eq!(recipe.stats.times_cooked, 0);
    assert!(recipe.conflicts.is_empty());
    assert_eq!(recipe.source_text, None);

    let chicken = &recipe.ingredients[0];
    assert_eq!(chicken.name, "chicken breast");
    assert_eq!(chicken.quantity, Some(1.5));
    assert_eq!(chicken.unit.as_deref(), Some("lb"));
    assert_eq!(chicken.canonical.as_deref(), Some("chicken breast"));
    assert_eq!(chicken.aisle.as_deref(), Some("meat"));
    let salt = recipe
        .ingredients
        .iter()
        .find(|i| i.name == "kosher salt")
        .unwrap();
    assert_eq!(salt.canonical.as_deref(), Some("salt"));
    assert_eq!(salt.aisle.as_deref(), Some("spices"));
}

#[tokio::test]
async fn get_scales_to_servings() {
    let (store, household) = setup().await;
    save(&store, &household, FAJITAS).await;
    let recipe = get(&store, &household, "sheet-pan-chicken-fajitas", Some(2)).await;
    assert_eq!((recipe.servings, recipe.base_servings), (2, 4));
    assert_eq!(
        recipe.web_url,
        "https://cook.example.com/r/sheet-pan-chicken-fajitas?servings=2"
    );
    let amount = |name: &str| {
        let i = recipe.ingredients.iter().find(|i| i.name == name).unwrap();
        (i.quantity, i.unit.clone())
    };
    assert_eq!(amount("chicken breast"), (Some(0.75), Some("lb".into())));
    assert_eq!(amount("kosher salt"), (Some(0.5), Some("tsp".into())));
    assert_eq!(amount("bell pepper"), (Some(1.5), None));
    assert_eq!(amount("olive oil"), (Some(1.0), Some("tbsp".into())));

    let err = recipes::get(
        ctx(&store, &household),
        GetRequest {
            slug: "sheet-pan-chicken-fajitas".into(),
            servings: Some(0),
            include_source: false,
        },
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("between 1 and 100"), "{err}");
}

#[tokio::test]
async fn sections_notes_fixed_and_text_amounts() {
    let (store, household) = setup().await;
    let saved = save(&store, &household, ORZO).await;
    assert_eq!(saved.slug, "lemon-orzo-with-salmon");
    assert!(saved.warnings.is_empty(), "{:?}", saved.warnings);

    let recipe = get(&store, &household, &saved.slug, Some(4)).await;
    assert_eq!(recipe.tags, ["seafood", "one-pot", "weeknight"]);
    assert_eq!(recipe.origin, "imported");
    assert_eq!(
        recipe.source_url.as_deref(),
        Some("https://example.com/lemon-orzo")
    );
    assert!(recipe.tested);
    assert_eq!(recipe.notes, ["Swap the salmon for shrimp if you like."]);

    let sections: Vec<(u32, Option<&str>)> = recipe
        .steps
        .iter()
        .map(|s| (s.n, s.section.as_deref()))
        .collect();
    assert_eq!(
        sections,
        [
            (1, Some("Orzo")),
            (2, Some("Orzo")),
            (3, Some("Salmon")),
            (4, Some("Salmon")),
            (5, Some("Salmon")),
        ]
    );

    let find = |name: &str| recipe.ingredients.iter().find(|i| i.name == name).unwrap();
    // Two 1 tbsp mentions of butter merge, then scale ×2.
    assert_eq!(find("butter").quantity, Some(4.0));
    assert_eq!(
        recipe
            .ingredients
            .iter()
            .filter(|i| i.name == "butter")
            .count(),
        1
    );
    assert_eq!(find("garlic").unit.as_deref(), Some("clove"));
    assert_eq!(find("garlic").note.as_deref(), Some("minced"));
    assert_eq!(find("chicken broth").quantity, Some(5.0));
    // Fixed amounts don't scale.
    let salt = find("salt");
    assert!(salt.fixed);
    assert_eq!(salt.quantity, Some(0.5));
    // Text and range amounts are kept as written and never scaled.
    assert_eq!(find("fresh dill").quantity, None);
    assert_eq!(find("fresh dill").quantity_text.as_deref(), Some("some"));
    assert_eq!(find("parmesan").quantity_text.as_deref(), Some("2-3"));
    assert_eq!(
        find("parmesan").canonical.as_deref(),
        Some("parmesan cheese")
    );
    assert_eq!(find("salmon fillets").canonical.as_deref(), Some("salmon"));
    // Bare mention: no amount.
    assert_eq!(find("black pepper").quantity, None);
    assert_eq!(find("black pepper").quantity_text, None);
}

#[tokio::test]
async fn slugs_are_deduplicated_and_kept_on_update() {
    let (store, household) = setup().await;
    assert_eq!(
        save(&store, &household, FAJITAS).await.slug,
        "sheet-pan-chicken-fajitas"
    );
    assert_eq!(
        save(&store, &household, FAJITAS).await.slug,
        "sheet-pan-chicken-fajitas-2"
    );
    assert_eq!(
        save(&store, &household, FAJITAS).await.slug,
        "sheet-pan-chicken-fajitas-3"
    );

    let edited = FAJITAS
        .replace("title: Sheet Pan Chicken Fajitas", "title: Smoky Fajitas")
        .replace("servings: 4", "servings: 6");
    let updated = recipes::save(
        ctx(&store, &household),
        SaveRequest {
            cooklang: edited,
            slug: Some("sheet-pan-chicken-fajitas-2".into()),
            ..Default::default()
        },
        MAX_BYTES,
    )
    .await
    .unwrap();
    assert!(!updated.created);
    assert_eq!(updated.slug, "sheet-pan-chicken-fajitas-2");
    let recipe = get(&store, &household, "sheet-pan-chicken-fajitas-2", None).await;
    assert_eq!(recipe.title, "Smoky Fajitas");
    assert_eq!(recipe.base_servings, 6);
    // Derived rows were rebuilt, not appended.
    assert_eq!(recipe.ingredients.len(), 9);
    assert_eq!(recipe.tags.len(), 4);
    let hits = search(
        &store,
        &household,
        SearchRequest {
            query: Some("smoky".into()),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(slugs(&hits), ["sheet-pan-chicken-fajitas-2"]);
}

#[tokio::test]
async fn update_keeps_tested_and_origin_unless_given() {
    let (store, household) = setup().await;
    let slug = save(&store, &household, ORZO).await.slug;
    let without = ORZO
        .replace("tested: true\n", "")
        .replace("source: https://example.com/lemon-orzo\n", "");
    recipes::save(
        ctx(&store, &household),
        SaveRequest {
            cooklang: without,
            slug: Some(slug.clone()),
            ..Default::default()
        },
        MAX_BYTES,
    )
    .await
    .unwrap();
    let recipe = get(&store, &household, &slug, None).await;
    assert!(recipe.tested);
    assert_eq!(recipe.origin, "imported");
    assert_eq!(
        recipe.source_url.as_deref(),
        Some("https://example.com/lemon-orzo")
    );

    // Explicit input overrides the front matter.
    recipes::save(
        ctx(&store, &household),
        SaveRequest {
            cooklang: ORZO.replace("tested: true", "tested: false"),
            slug: Some(slug.clone()),
            origin: Some(Origin::Original),
            source_url: Some("https://example.org/other".into()),
        },
        MAX_BYTES,
    )
    .await
    .unwrap();
    let recipe = get(&store, &household, &slug, None).await;
    assert!(!recipe.tested);
    assert_eq!(recipe.origin, "original");
    assert_eq!(
        recipe.source_url.as_deref(),
        Some("https://example.org/other")
    );
}

#[tokio::test]
async fn fixable_errors_explain_the_fix() {
    let (store, household) = setup().await;
    let request = |cooklang: &str| SaveRequest {
        cooklang: cooklang.into(),
        ..Default::default()
    };

    let msg = save_err(
        &store,
        &household,
        request("---\nservings: 2\n---\nBoil @water{1%l}."),
    )
    .await;
    assert!(msg.contains("Missing `title`"), "{msg}");
    assert!(msg.contains("title: Sheet Pan Chicken Fajitas"), "{msg}");

    let msg = save_err(
        &store,
        &household,
        request("---\ntitle: Toast\n---\nToast @bread{1%slice}."),
    )
    .await;
    assert!(msg.contains("Missing `servings`"), "{msg}");

    let msg = save_err(
        &store,
        &household,
        request("---\ntitle: Toast\nservings: a few\n---\nToast @bread{1%slice}."),
    )
    .await;
    assert!(msg.contains("whole number"), "{msg}");

    let msg = save_err(
        &store,
        &household,
        request("---\ntitle: Toast\nservings: 1\n---\n"),
    )
    .await;
    assert!(msg.contains("no steps"), "{msg}");

    let msg = save_err(
        &store,
        &household,
        request("---\ntitle: Toast\nservings: 1\n---\nMix @flour{2%cups and @egg{1}."),
    )
    .await;
    assert!(msg.contains("missing `}`"), "{msg}");

    let msg = save_err(
        &store,
        &household,
        request("---\ntitle: Toast\nservings: 1\n---\nToast the bread.\n\nAdd @{1%tbsp}."),
    )
    .await;
    assert!(msg.contains("line 7, column 6"), "{msg}");
    assert!(msg.contains("ingredient name"), "{msg}");

    let msg = save_err(
        &store,
        &household,
        SaveRequest {
            cooklang: FAJITAS.into(),
            slug: Some("no-such-recipe".into()),
            ..Default::default()
        },
    )
    .await;
    assert!(
        msg.contains("No recipe with slug \"no-such-recipe\""),
        "{msg}"
    );
    assert!(msg.contains("search_recipes"), "{msg}");

    let big = format!("{FAJITAS}\n{}", "Stir. ".repeat(12_000));
    let msg = save_err(&store, &household, request(&big)).await;
    assert!(msg.contains("the limit is 65536"), "{msg}");

    // Nothing was written.
    let all = search(&store, &household, SearchRequest::default()).await;
    assert_eq!(all.total_matches, 0);
}

#[tokio::test]
async fn warnings_for_unmatched_ingredients_rules_and_missing_metadata() {
    let (store, household) = setup().await;
    add_rule(
        &store,
        &household,
        "avoid_ingredient",
        "celery",
        Some("strong dislike"),
    )
    .await;
    add_rule(
        &store,
        &household,
        "avoid_combination",
        r#"["fish", "cheese"]"#,
        None,
    )
    .await;
    let recipe = "---\ntitle: Odd Salad\nservings: 2\n---\n\
        Chop @celery stalks{2} and @zorblax root{1}. Toss with @yellow onion{1} and @cheddar cheese{1%oz}.";
    let saved = save(&store, &household, recipe).await;
    let codes: Vec<&str> = saved.warnings.iter().map(|w| w.code.as_str()).collect();
    assert_eq!(
        codes,
        [
            "missing_time",
            "missing_tags",
            "unmatched_ingredient",
            "rule_conflict"
        ],
        "{:?}",
        saved.warnings
    );
    assert!(
        saved.warnings[2]
            .message
            .starts_with("'zorblax root' has no canonical match")
    );
    assert_eq!(
        saved.warnings[3].message,
        "Contains 'celery', which the household avoids (strong dislike)."
    );

    let view = get(&store, &household, &saved.slug, None).await;
    assert_eq!(view.conflicts.len(), 1);
    assert_eq!(view.ingredients[1].canonical, None);
}

#[tokio::test]
async fn search_filters_and_sorts() {
    let (store, household) = setup().await;
    add_rule(&store, &household, "avoid_ingredient", "lime", None).await;
    save(&store, &household, FAJITAS).await;
    save(&store, &household, ORZO).await;
    let quick = "---\ntitle: Garlic Toast\nservings: 2\ntime: 10 minutes\ntags: [snack]\n---\n\
        Rub @bread{4%slices} with @garlic{1%clove} and toast.";
    save(&store, &household, quick).await;
    log_cook(
        &store,
        &household,
        "sheet-pan-chicken-fajitas",
        "2026-11-18",
        Some(4),
    )
    .await;
    log_cook(
        &store,
        &household,
        "sheet-pan-chicken-fajitas",
        "2026-10-01",
        Some(5),
    )
    .await;
    log_cook(&store, &household, "garlic-toast", "2026-12-01", Some(3)).await;

    // Newest first by default.
    let all = search(&store, &household, SearchRequest::default()).await;
    assert_eq!(all.total_matches, 3);
    assert_eq!(
        slugs(&all),
        [
            "garlic-toast",
            "lemon-orzo-with-salmon",
            "sheet-pan-chicken-fajitas"
        ]
    );

    // Text search: titles, ingredients (raw and canonical), and steps all count.
    let by = |query: &str| SearchRequest {
        query: Some(query.into()),
        ..Default::default()
    };
    assert_eq!(
        slugs(&search(&store, &household, by("fajitas")).await),
        ["sheet-pan-chicken-fajitas"]
    );
    assert_eq!(
        slugs(&search(&store, &household, by("salmon")).await),
        ["lemon-orzo-with-salmon"]
    );
    assert_eq!(
        slugs(&search(&store, &household, by("cumin")).await),
        ["sheet-pan-chicken-fajitas"]
    );
    assert_eq!(
        slugs(&search(&store, &household, by("shrimp")).await),
        ["lemon-orzo-with-salmon"]
    );
    // FTS syntax in queries is just words.
    assert_eq!(
        search(&store, &household, by("\"NEAR(\" OR *"))
            .await
            .total_matches,
        0
    );
    // Over-specified queries fall back to any word; the orzo matches on chicken broth.
    let fallback = search(&store, &household, by("chicken dinner tonight")).await;
    assert_eq!(
        slugs(&fallback),
        ["sheet-pan-chicken-fajitas", "lemon-orzo-with-salmon"]
    );

    // Ingredient filters match words and canonical names.
    let includes = search(
        &store,
        &household,
        SearchRequest {
            includes_ingredients: vec!["garlic".into()],
            ..Default::default()
        },
    )
    .await;
    assert_eq!(slugs(&includes), ["garlic-toast", "lemon-orzo-with-salmon"]);
    let excludes = search(
        &store,
        &household,
        SearchRequest {
            excludes_ingredients: vec!["salt".into()],
            ..Default::default()
        },
    )
    .await;
    assert_eq!(slugs(&excludes), ["garlic-toast"]);

    // Tags (all must match, normalized), time, tested.
    let tagged = search(
        &store,
        &household,
        SearchRequest {
            tags: vec!["Weeknight".into(), "one pot".into()],
            ..Default::default()
        },
    )
    .await;
    assert_eq!(slugs(&tagged), ["lemon-orzo-with-salmon"]);
    let quick_only = search(
        &store,
        &household,
        SearchRequest {
            max_minutes: Some(35),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(
        slugs(&quick_only),
        ["garlic-toast", "lemon-orzo-with-salmon"]
    );
    let tested = search(
        &store,
        &household,
        SearchRequest {
            tested_only: true,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(slugs(&tested), ["lemon-orzo-with-salmon"]);

    // Sorts.
    let sorted = |sort| SearchRequest {
        sort: Some(sort),
        ..Default::default()
    };
    let least_recent = search(&store, &household, sorted(Sort::LeastRecent)).await;
    assert_eq!(
        slugs(&least_recent),
        [
            "lemon-orzo-with-salmon",
            "sheet-pan-chicken-fajitas",
            "garlic-toast"
        ]
    );
    let top = search(&store, &household, sorted(Sort::TopRated)).await;
    assert_eq!(slugs(&top)[0], "sheet-pan-chicken-fajitas");
    assert_eq!(top.results[0].avg_rating, Some(4.5));
    assert_eq!(top.results[0].times_cooked, 2);
    assert_eq!(top.results[0].last_cooked.as_deref(), Some("2026-11-18"));
    assert_eq!(top.results[0].conflicts.len(), 1);
    assert_eq!(
        top.results[0].conflicts[0].message,
        "Contains 'lime', which the household avoids."
    );

    // Limit.
    let limited = search(
        &store,
        &household,
        SearchRequest {
            limit: Some(1),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(limited.results.len(), 1);
    assert_eq!(limited.total_matches, 3);

    // Archived recipes are hidden.
    sqlx::query(
        "UPDATE recipe SET archived_at = '2026-12-02T00:00:00Z' WHERE slug = 'garlic-toast'",
    )
    .execute(store.pool())
    .await
    .unwrap();
    assert_eq!(
        search(&store, &household, SearchRequest::default())
            .await
            .total_matches,
        2
    );
}

#[tokio::test]
async fn not_cooked_in_days_uses_the_household_date() {
    let (store, household) = setup().await;
    save(&store, &household, FAJITAS).await;
    save(&store, &household, ORZO).await;
    let today = cookfile::core::dates::today_in(&household.time_zone);
    let recent = cookfile::core::dates::days_before(today, 3).to_string();
    log_cook(
        &store,
        &household,
        "sheet-pan-chicken-fajitas",
        &recent,
        None,
    )
    .await;
    let request = |days| SearchRequest {
        not_cooked_in_days: Some(days),
        ..Default::default()
    };
    assert_eq!(
        slugs(&search(&store, &household, request(7)).await),
        ["lemon-orzo-with-salmon"]
    );
    assert_eq!(
        search(&store, &household, request(2)).await.total_matches,
        2
    );
}

#[tokio::test]
async fn households_cannot_see_each_other() {
    let (store, mine) = setup().await;
    let theirs = store
        .create_household("Neighbors", "Europe/London")
        .await
        .unwrap();
    save(&store, &mine, FAJITAS).await;

    assert_eq!(
        search(&store, &theirs, SearchRequest::default())
            .await
            .total_matches,
        0
    );
    let err = recipes::get(
        ctx(&store, &theirs),
        GetRequest {
            slug: "sheet-pan-chicken-fajitas".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, Error::Fixable(_)));
    let msg = save_err(
        &store,
        &theirs,
        SaveRequest {
            cooklang: FAJITAS.into(),
            slug: Some("sheet-pan-chicken-fajitas".into()),
            ..Default::default()
        },
    )
    .await;
    assert!(msg.contains("No recipe with slug"));

    // The same slug is free in another household.
    assert_eq!(
        save(&store, &theirs, FAJITAS).await.slug,
        "sheet-pan-chicken-fajitas"
    );
    assert_eq!(
        get(&store, &mine, "sheet-pan-chicken-fajitas", None)
            .await
            .title,
        "Sheet Pan Chicken Fajitas"
    );
}

#[tokio::test]
async fn staples_are_flagged() {
    let (store, household) = setup().await;
    sqlx::query(
        "INSERT INTO staple (household_id, ingredient_id) SELECT ?, id FROM ingredient WHERE name = 'salt'",
    )
    .bind(&household.id)
    .execute(store.pool())
    .await
    .unwrap();
    save(&store, &household, FAJITAS).await;
    let recipe = get(&store, &household, "sheet-pan-chicken-fajitas", None).await;
    let staples: Vec<&str> = recipe
        .ingredients
        .iter()
        .filter(|i| i.staple)
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(staples, ["kosher salt"]);
}

#[tokio::test]
async fn include_source_returns_the_cooklang() {
    let (store, household) = setup().await;
    save(&store, &household, FAJITAS).await;
    let recipe = recipes::get(
        ctx(&store, &household),
        GetRequest {
            slug: "sheet-pan-chicken-fajitas".into(),
            servings: None,
            include_source: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(recipe.source_text.as_deref(), Some(FAJITAS));
}
