//! Canonical ingredients, aliases, and the seed.

use std::collections::HashSet;

use super::Store;
use crate::core::ingredients::{Canonical, IngredientIndex, Seed, normalize_name};
use crate::core::rules::Rule;

/// What applying the seed changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SeedReport {
    pub ingredients_added: u64,
    pub aliases_added: u64,
}

impl Store {
    /// Insert seed ingredients and aliases that aren't present yet. Idempotent.
    ///
    /// Existing ingredients get the seed's aisle. Existing aliases are left alone, so
    /// local fixes (`cookfile ingredient alias`) survive re-seeding.
    pub async fn apply_seed(&self, seed: &Seed) -> sqlx::Result<SeedReport> {
        let mut report = SeedReport::default();
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        for ingredient in &seed.ingredients {
            let existed: Option<(i64,)> =
                sqlx::query_as("SELECT id FROM ingredient WHERE name = ?")
                    .bind(&ingredient.name)
                    .fetch_optional(&mut *tx)
                    .await?;
            let (id,): (i64,) = sqlx::query_as(
                "INSERT INTO ingredient (name, aisle) VALUES (?, ?)
                 ON CONFLICT (name) DO UPDATE SET aisle = excluded.aisle
                 RETURNING id",
            )
            .bind(&ingredient.name)
            .bind(&ingredient.aisle)
            .fetch_one(&mut *tx)
            .await?;
            if existed.is_none() {
                report.ingredients_added += 1;
            }
            for alias in std::iter::once(&ingredient.name).chain(&ingredient.aliases) {
                let result = sqlx::query(
                    "INSERT INTO ingredient_alias (alias, ingredient_id) VALUES (?, ?)
                     ON CONFLICT (alias) DO NOTHING",
                )
                .bind(normalize_name(alias))
                .bind(id)
                .execute(&mut *tx)
                .await?;
                report.aliases_added += result.rows_affected();
            }
        }
        tx.commit().await?;
        Ok(report)
    }

    /// Load every canonical ingredient and alias for matching.
    pub async fn ingredient_index(&self) -> sqlx::Result<IngredientIndex> {
        let ingredients: Vec<(i64, String, Option<String>)> =
            sqlx::query_as("SELECT id, name, aisle FROM ingredient")
                .fetch_all(&self.pool)
                .await?;
        let aliases: Vec<(String, i64)> =
            sqlx::query_as("SELECT alias, ingredient_id FROM ingredient_alias")
                .fetch_all(&self.pool)
                .await?;
        Ok(IngredientIndex::new(
            ingredients
                .into_iter()
                .map(|(id, name, aisle)| Canonical { id, name, aisle })
                .collect(),
            aliases,
        ))
    }

    /// IDs of the household's staple ingredients.
    pub async fn staple_ids(&self, household_id: &str) -> sqlx::Result<HashSet<i64>> {
        let rows: Vec<(i64,)> =
            sqlx::query_as("SELECT ingredient_id FROM staple WHERE household_id = ?")
                .bind(household_id)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    /// The household's rules, oldest first.
    pub async fn household_rules(&self, household_id: &str) -> sqlx::Result<Vec<Rule>> {
        sqlx::query_as(
            "SELECT id, kind, value, note FROM household_rule WHERE household_id = ? ORDER BY id",
        )
        .bind(household_id)
        .fetch_all(&self.pool)
        .await
    }
}
