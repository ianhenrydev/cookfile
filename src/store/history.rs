//! What the household cooked (`cook_log`). Every query is scoped by `household_id`.

use sqlx::FromRow;

use super::{Store, new_id, now};

/// A cook log entry joined with its recipe and the member who logged it.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct CookRow {
    pub cooked_on: String,
    pub recipe_slug: String,
    pub recipe_title: String,
    pub rating: Option<i64>,
    pub notes: Option<String>,
    pub logged_by: Option<String>,
}

/// One cooking to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCook<'a> {
    pub recipe_id: &'a str,
    pub member_id: Option<&'a str>,
    pub cooked_on: &'a str,
    pub rating: Option<i64>,
    pub notes: Option<&'a str>,
    pub mark_tested: bool,
}

impl Store {
    /// Record a cooking. A second log of the same recipe on the same date updates the
    /// first (rating and notes, where given) instead of counting twice; returns true then.
    pub async fn log_cook(&self, household_id: &str, cook: &NewCook<'_>) -> sqlx::Result<bool> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let existing: Option<(String,)> = sqlx::query_as(
            "SELECT id FROM cook_log WHERE household_id = ? AND recipe_id = ? AND cooked_on = ?
             ORDER BY created_at LIMIT 1",
        )
        .bind(household_id)
        .bind(cook.recipe_id)
        .bind(cook.cooked_on)
        .fetch_optional(&mut *tx)
        .await?;
        let updated = match existing {
            Some((id,)) => {
                sqlx::query(
                    "UPDATE cook_log SET rating = COALESCE(?, rating), notes = COALESCE(?, notes)
                     WHERE id = ?",
                )
                .bind(cook.rating)
                .bind(cook.notes)
                .bind(id)
                .execute(&mut *tx)
                .await?;
                true
            }
            None => {
                sqlx::query(
                    "INSERT INTO cook_log (id, household_id, recipe_id, member_id, cooked_on, rating,
                       notes, created_at)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(new_id())
                .bind(household_id)
                .bind(cook.recipe_id)
                .bind(cook.member_id)
                .bind(cook.cooked_on)
                .bind(cook.rating)
                .bind(cook.notes)
                .bind(now())
                .execute(&mut *tx)
                .await?;
                false
            }
        };
        if cook.mark_tested {
            sqlx::query("UPDATE recipe SET tested = 1 WHERE id = ? AND household_id = ?")
                .bind(cook.recipe_id)
                .bind(household_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(updated)
    }

    /// Cook log entries, newest first: since `since` (inclusive), or for one recipe.
    pub async fn cook_history(
        &self,
        household_id: &str,
        since: Option<&str>,
        recipe_id: Option<&str>,
    ) -> sqlx::Result<Vec<CookRow>> {
        sqlx::query_as(
            "SELECT c.cooked_on, r.slug AS recipe_slug, r.title AS recipe_title, c.rating, c.notes,
                    m.name AS logged_by
             FROM cook_log c
             JOIN recipe r ON r.id = c.recipe_id
             LEFT JOIN member m ON m.id = c.member_id
             WHERE c.household_id = ?
               AND (? IS NULL OR c.cooked_on >= ?)
               AND (? IS NULL OR c.recipe_id = ?)
             ORDER BY c.cooked_on DESC, c.created_at DESC",
        )
        .bind(household_id)
        .bind(since)
        .bind(since)
        .bind(recipe_id)
        .bind(recipe_id)
        .fetch_all(&self.pool)
        .await
    }
}
