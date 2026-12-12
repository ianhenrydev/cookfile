//! SQLite storage: connection pool, migrations, and queries.

mod history;
mod household;
mod ingredients;
mod plan;
mod recipes;

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

pub use history::{CookRow, NewCook};
pub use household::{ChangeOutcome, Household, HouseholdChanges, Member, NewRule, RevokeOutcome};
pub use ingredients::SeedReport;
pub use plan::{PlanRow, PlanWrite};
pub use recipes::{
    Candidate, IngredientRow, NewIngredient, RecipeRow, RecipeStats, RecipeWrite, SaveTarget,
    Saved, SearchFilters,
};

/// Migrations embedded from `./migrations` at compile time.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Handle to the database. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Store {
    pool: SqlitePool,
}

impl Store {
    /// Open (creating if needed) the database file at `path`.
    ///
    /// Does not run migrations; call [`Store::migrate`].
    pub async fn open(path: &Path) -> sqlx::Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let options = Self::base_options()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal);
        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await?;
        Ok(Self { pool })
    }

    /// Open a private in-memory database (for tests).
    ///
    /// The pool holds exactly one connection that never expires, so the
    /// database lives as long as the `Store`.
    pub async fn open_in_memory() -> sqlx::Result<Self> {
        let options = Self::base_options().in_memory(true);
        let pool = SqlitePoolOptions::new()
            .min_connections(1)
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
            .await?;
        Ok(Self { pool })
    }

    fn base_options() -> SqliteConnectOptions {
        SqliteConnectOptions::from_str("sqlite:")
            .expect("static SQLite URL is valid")
            .foreign_keys(true)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5))
    }

    /// Apply any pending migrations. Safe to call on every start.
    pub async fn migrate(&self) -> sqlx::Result<()> {
        MIGRATOR.run(&self.pool).await?;
        Ok(())
    }

    /// Versions and descriptions of migrations already applied, oldest first.
    pub async fn applied_migrations(&self) -> sqlx::Result<Vec<(i64, String)>> {
        sqlx::query_as("SELECT version, description FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&self.pool)
            .await
    }

    /// Cheap liveness check for `/healthz`.
    pub async fn ping(&self) -> sqlx::Result<()> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    /// The underlying pool, for queries that don't have a helper yet.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Close all connections, waiting for in-flight queries.
    pub async fn close(&self) {
        self.pool.close().await;
    }
}

/// Current time as RFC 3339 UTC text with second precision, e.g. `2026-12-12T16:04:05Z`.
pub(crate) fn now() -> String {
    jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

/// A new time-ordered row ID.
pub(crate) fn new_id() -> String {
    ulid::Ulid::generate().to_string()
}
