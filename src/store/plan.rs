//! Meal plan entries (`plan_entry`). Every query is scoped by `household_id`.

use sqlx::FromRow;

use super::{Store, new_id, now};

/// A plan slot joined with its recipe.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct PlanRow {
    pub date: String,
    pub meal: String,
    pub recipe_id: Option<String>,
    pub recipe_slug: Option<String>,
    pub recipe_title: Option<String>,
    pub total_minutes: Option<i64>,
    pub recipe_servings: Option<i64>,
    pub servings: Option<i64>,
    pub note: Option<String>,
}

/// One slot to write. With neither a recipe nor a note, the slot is cleared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanWrite {
    pub date: String,
    pub meal: String,
    pub recipe_id: Option<String>,
    pub servings: Option<i64>,
    pub note: Option<String>,
}

impl Store {
    /// Slots from `start` to `end` inclusive (`YYYY-MM-DD`), by date then meal.
    pub async fn plan_entries(
        &self,
        household_id: &str,
        start: &str,
        end: &str,
    ) -> sqlx::Result<Vec<PlanRow>> {
        sqlx::query_as(
            "SELECT p.date, p.meal, p.recipe_id, r.slug AS recipe_slug, r.title AS recipe_title,
                    r.total_minutes, r.servings AS recipe_servings, p.servings, p.note
             FROM plan_entry p LEFT JOIN recipe r ON r.id = p.recipe_id
             WHERE p.household_id = ? AND p.date BETWEEN ? AND ?
             ORDER BY p.date, p.meal",
        )
        .bind(household_id)
        .bind(start)
        .bind(end)
        .fetch_all(&self.pool)
        .await
    }

    /// Write plan slots in one transaction, first clearing `clear` (`start`, `end`
    /// inclusive) if given. Upserts by date and meal.
    pub async fn write_plan(
        &self,
        household_id: &str,
        clear: Option<(&str, &str)>,
        entries: &[PlanWrite],
    ) -> sqlx::Result<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        if let Some((start, end)) = clear {
            sqlx::query("DELETE FROM plan_entry WHERE household_id = ? AND date BETWEEN ? AND ?")
                .bind(household_id)
                .bind(start)
                .bind(end)
                .execute(&mut *tx)
                .await?;
        }
        let created_at = now();
        for entry in entries {
            if entry.recipe_id.is_none() && entry.note.is_none() {
                sqlx::query(
                    "DELETE FROM plan_entry WHERE household_id = ? AND date = ? AND meal = ?",
                )
                .bind(household_id)
                .bind(&entry.date)
                .bind(&entry.meal)
                .execute(&mut *tx)
                .await?;
                continue;
            }
            sqlx::query(
                "INSERT INTO plan_entry (id, household_id, date, meal, recipe_id, note, servings, created_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT (household_id, date, meal) DO UPDATE SET
                   recipe_id = excluded.recipe_id, note = excluded.note, servings = excluded.servings",
            )
            .bind(new_id())
            .bind(household_id)
            .bind(&entry.date)
            .bind(&entry.meal)
            .bind(&entry.recipe_id)
            .bind(&entry.note)
            .bind(entry.servings)
            .bind(&created_at)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await
    }
}
