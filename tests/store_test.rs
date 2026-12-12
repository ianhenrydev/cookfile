//! Store integration tests: migrations, schema invariants, households, and members.

use cookfile::auth;
use cookfile::store::{RevokeOutcome, Store};

async fn store() -> Store {
    let store = Store::open_in_memory().await.unwrap();
    store.migrate().await.unwrap();
    store
}

#[tokio::test]
async fn migrations_apply_and_are_idempotent() {
    let store = store().await;
    store.migrate().await.unwrap();
    let applied = store.applied_migrations().await.unwrap();
    assert_eq!(applied.first().map(|(v, _)| *v), Some(1));
}

#[tokio::test]
async fn file_database_uses_wal_and_creates_parent_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/dir/cookfile.db");
    let store = Store::open(&path).await.unwrap();
    store.migrate().await.unwrap();
    let (mode,): (String,) = sqlx::query_as("PRAGMA journal_mode")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(mode, "wal");
    assert!(path.exists());
}

#[tokio::test]
async fn foreign_keys_are_enforced() {
    let store = store().await;
    let err = store
        .add_member("no-such-household", "Alex", &auth::hash_token("x"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("FOREIGN KEY"), "{err}");
}

#[tokio::test]
async fn fts5_and_recipe_stats_view_exist() {
    let store = store().await;
    sqlx::query(
        "INSERT INTO recipe_fts (recipe_id, title, description, ingredients, tags, body)
         VALUES ('r1', 'Sheet Pan Chicken Fajitas', '', 'chicken breast; bell pepper', 'weeknight', 'Roast it.')",
    )
    .execute(store.pool())
    .await
    .unwrap();
    let (id,): (String,) =
        sqlx::query_as("SELECT recipe_id FROM recipe_fts WHERE recipe_fts MATCH 'peppers'")
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert_eq!(
        id, "r1",
        "porter stemming should match 'peppers' to 'pepper'"
    );

    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM recipe_stats")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn household_gets_schema_defaults() {
    let store = store().await;
    let created = store
        .create_household("Example household", "America/Chicago")
        .await
        .unwrap();
    assert_eq!(created.id.len(), 26, "ULID");
    assert_eq!(created.time_zone, "America/Chicago");
    assert_eq!(created.week_start, "monday");
    assert_eq!(created.default_servings, 2);
    assert_eq!(created.planned_meals, r#"["dinner"]"#);
    assert!(created.created_at.ends_with('Z'), "{}", created.created_at);

    let fetched = store.get_household(&created.id).await.unwrap();
    assert_eq!(fetched.as_ref(), Some(&created));
    assert_eq!(store.list_households().await.unwrap(), vec![created]);
    assert_eq!(store.get_household("nope").await.unwrap(), None);
}

#[tokio::test]
async fn member_lifecycle_add_find_revoke() {
    let store = store().await;
    let household = store.create_household("H", "UTC").await.unwrap();
    let token = auth::generate_token();
    let hash = auth::hash_token(&token);

    let member = store
        .add_member(&household.id, "Alex", &hash)
        .await
        .unwrap();
    assert_eq!(member.household_id, household.id);
    assert_eq!(member.revoked_at, None);

    let found = store.find_active_member_by_token_hash(&hash).await.unwrap();
    assert_eq!(found.as_ref(), Some(&member));
    assert_eq!(
        store.list_members(&household.id).await.unwrap(),
        vec![member.clone()]
    );

    let RevokeOutcome::Revoked(revoked) = store.revoke_member(&member.id).await.unwrap() else {
        panic!("expected Revoked");
    };
    assert!(revoked.revoked_at.is_some());
    assert_eq!(
        store.find_active_member_by_token_hash(&hash).await.unwrap(),
        None
    );
    assert!(matches!(
        store.revoke_member(&member.id).await.unwrap(),
        RevokeOutcome::AlreadyRevoked(_)
    ));
    assert_eq!(
        store.revoke_member("nope").await.unwrap(),
        RevokeOutcome::NotFound
    );
    // Revoked members still show in the list.
    assert_eq!(store.list_members(&household.id).await.unwrap().len(), 1);
}

#[tokio::test]
async fn token_hashes_are_unique() {
    let store = store().await;
    let household = store.create_household("H", "UTC").await.unwrap();
    let hash = auth::hash_token(&auth::generate_token());
    store
        .add_member(&household.id, "Alex", &hash)
        .await
        .unwrap();
    assert!(store.add_member(&household.id, "Sam", &hash).await.is_err());
}
