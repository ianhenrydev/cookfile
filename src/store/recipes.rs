//! Recipes and their derived rows (`recipe_ingredient`, `recipe_tag`, `recipe_fts`).
//!
//! Every query is scoped by `household_id`.

use std::collections::HashMap;

use sqlx::{FromRow, QueryBuilder, Sqlite};

use super::{Store, new_id, now};

#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct RecipeRow {
    pub id: String,
    pub household_id: Option<String>,
    pub slug: String,
    pub title: String,
    pub description: Option<String>,
    pub source_text: String,
    pub servings: i64,
    pub total_minutes: Option<i64>,
    pub origin: String,
    pub source_url: Option<String>,
    pub tested: bool,
    pub created_at: String,
    pub updated_at: String,
    pub archived_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, FromRow)]
pub struct RecipeStats {
    pub times_cooked: i64,
    pub last_cooked: Option<String>,
    pub avg_rating: Option<f64>,
}

/// A stored ingredient occurrence joined with its canonical ingredient.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct IngredientRow {
    pub position: i64,
    pub raw_name: String,
    pub normalized_name: String,
    pub ingredient_id: Option<i64>,
    pub canonical_name: Option<String>,
    pub aisle: Option<String>,
    pub quantity: Option<f64>,
    pub quantity_text: Option<String>,
    pub unit: Option<String>,
    pub note: Option<String>,
    pub fixed: bool,
}

/// An ingredient occurrence to store.
#[derive(Debug, Clone, PartialEq)]
pub struct NewIngredient {
    pub raw_name: String,
    pub normalized_name: String,
    pub ingredient_id: Option<i64>,
    pub quantity: Option<f64>,
    pub quantity_text: Option<String>,
    pub unit: Option<String>,
    pub note: Option<String>,
    pub fixed: bool,
}

/// Everything a save writes. Built by `core::recipes::save`.
#[derive(Debug, Clone, PartialEq)]
pub struct RecipeWrite {
    pub title: String,
    pub description: Option<String>,
    pub source_text: String,
    pub servings: i64,
    pub total_minutes: Option<i64>,
    pub origin: String,
    pub source_url: Option<String>,
    pub tested: bool,
    pub ingredients: Vec<NewIngredient>,
    pub tags: Vec<String>,
    /// Text for the `ingredients` and `body` full-text columns.
    pub fts_ingredients: String,
    pub fts_body: String,
}

/// Create with a slug derived from `base_slug`, or update the recipe at `slug`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveTarget {
    Create { base_slug: String },
    Update { slug: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub id: String,
    pub slug: String,
    pub created: bool,
}

/// SQL-level search filters. Ingredient filters are applied in Rust by the caller.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchFilters {
    /// An FTS5 query; see `core::recipes::fts_query`.
    pub fts: Option<String>,
    /// All of these tags.
    pub tags: Vec<String>,
    pub max_minutes: Option<i64>,
    pub tested_only: bool,
    /// Keep recipes never cooked or last cooked on or before this date.
    pub last_cooked_on_or_before: Option<String>,
}

#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct Candidate {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub total_minutes: Option<i64>,
    pub servings: i64,
    pub tested: bool,
    pub created_at: String,
    pub times_cooked: i64,
    pub last_cooked: Option<String>,
    pub avg_rating: Option<f64>,
    /// bm25 rank (lower is better) when searching text.
    pub rank: Option<f64>,
}

macro_rules! recipe_columns {
    () => {
        "id, household_id, slug, title, description, source_text, servings, total_minutes, \
         origin, source_url, tested, created_at, updated_at, archived_at"
    };
}

impl Store {
    /// Write a recipe and rebuild its derived rows in one transaction.
    ///
    /// Returns `None` when updating a slug that doesn't exist in the household.
    pub async fn save_recipe(
        &self,
        household_id: &str,
        target: &SaveTarget,
        write: &RecipeWrite,
    ) -> sqlx::Result<Option<Saved>> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let now = now();

        let saved = match target {
            SaveTarget::Update { slug } => {
                let existing: Option<(String,)> =
                    sqlx::query_as("SELECT id FROM recipe WHERE household_id = ? AND slug = ?")
                        .bind(household_id)
                        .bind(slug)
                        .fetch_optional(&mut *tx)
                        .await?;
                let Some((id,)) = existing else {
                    return Ok(None);
                };
                sqlx::query(
                    "UPDATE recipe SET title = ?, description = ?, source_text = ?, servings = ?,
                       total_minutes = ?, origin = ?, source_url = ?, tested = ?, updated_at = ?
                     WHERE id = ?",
                )
                .bind(&write.title)
                .bind(&write.description)
                .bind(&write.source_text)
                .bind(write.servings)
                .bind(write.total_minutes)
                .bind(&write.origin)
                .bind(&write.source_url)
                .bind(write.tested)
                .bind(&now)
                .bind(&id)
                .execute(&mut *tx)
                .await?;
                for table in [
                    "DELETE FROM recipe_ingredient WHERE recipe_id = ?",
                    "DELETE FROM recipe_tag WHERE recipe_id = ?",
                    "DELETE FROM recipe_fts WHERE recipe_id = ?",
                ] {
                    sqlx::query(table).bind(&id).execute(&mut *tx).await?;
                }
                Saved {
                    id,
                    slug: slug.clone(),
                    created: false,
                }
            }
            SaveTarget::Create { base_slug } => {
                let taken: Vec<(String,)> = sqlx::query_as(
                    "SELECT slug FROM recipe WHERE household_id = ? AND (slug = ? OR slug LIKE ? || '-%')",
                )
                .bind(household_id)
                .bind(base_slug)
                .bind(base_slug)
                .fetch_all(&mut *tx)
                .await?;
                let taken: Vec<String> = taken.into_iter().map(|(s,)| s).collect();
                let slug = (1..)
                    .map(|n| {
                        if n == 1 {
                            base_slug.clone()
                        } else {
                            format!("{base_slug}-{n}")
                        }
                    })
                    .find(|candidate| !taken.contains(candidate))
                    .expect("an unused slug exists");
                let id = new_id();
                sqlx::query(
                    "INSERT INTO recipe (id, household_id, slug, title, description, source_text,
                       servings, total_minutes, origin, source_url, tested, created_at, updated_at)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&id)
                .bind(household_id)
                .bind(&slug)
                .bind(&write.title)
                .bind(&write.description)
                .bind(&write.source_text)
                .bind(write.servings)
                .bind(write.total_minutes)
                .bind(&write.origin)
                .bind(&write.source_url)
                .bind(write.tested)
                .bind(&now)
                .bind(&now)
                .execute(&mut *tx)
                .await?;
                Saved {
                    id,
                    slug,
                    created: true,
                }
            }
        };

        for (position, ingredient) in write.ingredients.iter().enumerate() {
            sqlx::query(
                "INSERT INTO recipe_ingredient (recipe_id, position, raw_name, normalized_name,
                   ingredient_id, quantity, quantity_text, unit, note, fixed)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&saved.id)
            .bind(i64::try_from(position).unwrap_or(i64::MAX))
            .bind(&ingredient.raw_name)
            .bind(&ingredient.normalized_name)
            .bind(ingredient.ingredient_id)
            .bind(ingredient.quantity)
            .bind(&ingredient.quantity_text)
            .bind(&ingredient.unit)
            .bind(&ingredient.note)
            .bind(ingredient.fixed)
            .execute(&mut *tx)
            .await?;
        }
        for tag in &write.tags {
            sqlx::query("INSERT INTO recipe_tag (recipe_id, tag) VALUES (?, ?)")
                .bind(&saved.id)
                .bind(tag)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query(
            "INSERT INTO recipe_fts (recipe_id, title, description, ingredients, tags, body)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&saved.id)
        .bind(&write.title)
        .bind(write.description.as_deref().unwrap_or(""))
        .bind(&write.fts_ingredients)
        .bind(write.tags.join(" "))
        .bind(&write.fts_body)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(Some(saved))
    }

    pub async fn get_recipe(
        &self,
        household_id: &str,
        slug: &str,
    ) -> sqlx::Result<Option<RecipeRow>> {
        sqlx::query_as(concat!(
            "SELECT ",
            recipe_columns!(),
            " FROM recipe WHERE household_id = ? AND slug = ?"
        ))
        .bind(household_id)
        .bind(slug)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn recipe_stats(&self, recipe_id: &str) -> sqlx::Result<RecipeStats> {
        Ok(sqlx::query_as(
            "SELECT times_cooked, last_cooked, avg_rating FROM recipe_stats WHERE recipe_id = ?",
        )
        .bind(recipe_id)
        .fetch_optional(&self.pool)
        .await?
        .unwrap_or_default())
    }

    pub async fn recipe_ingredients(&self, recipe_id: &str) -> sqlx::Result<Vec<IngredientRow>> {
        sqlx::query_as(
            "SELECT ri.position, ri.raw_name, ri.normalized_name, ri.ingredient_id,
                    i.name AS canonical_name, i.aisle, ri.quantity, ri.quantity_text, ri.unit,
                    ri.note, ri.fixed
             FROM recipe_ingredient ri LEFT JOIN ingredient i ON i.id = ri.ingredient_id
             WHERE ri.recipe_id = ? ORDER BY ri.position",
        )
        .bind(recipe_id)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn recipe_tags(&self, recipe_id: &str) -> sqlx::Result<Vec<String>> {
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT tag FROM recipe_tag WHERE recipe_id = ? ORDER BY rowid")
                .bind(recipe_id)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().map(|(t,)| t).collect())
    }

    /// Non-archived recipes matching the SQL-level filters, unsorted.
    pub async fn search_candidates(
        &self,
        household_id: &str,
        filters: &SearchFilters,
    ) -> sqlx::Result<Vec<Candidate>> {
        let mut q: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT r.id, r.slug, r.title, r.total_minutes, r.servings, r.tested, r.created_at, \
             s.times_cooked, s.last_cooked, s.avg_rating, ",
        );
        if let Some(fts) = &filters.fts {
            // Column weights: recipe_id, title, description, ingredients, tags, body.
            q.push(
                "f.rank FROM recipe r JOIN recipe_stats s ON s.recipe_id = r.id \
                 JOIN (SELECT recipe_id, bm25(recipe_fts, 0.0, 10.0, 4.0, 5.0, 5.0, 1.0) AS rank \
                       FROM recipe_fts WHERE recipe_fts MATCH ",
            );
            q.push_bind(fts.clone());
            q.push(") f ON f.recipe_id = r.id");
        } else {
            q.push("NULL AS rank FROM recipe r JOIN recipe_stats s ON s.recipe_id = r.id");
        }
        q.push(" WHERE r.household_id = ");
        q.push_bind(household_id.to_owned());
        q.push(" AND r.archived_at IS NULL");
        if let Some(max) = filters.max_minutes {
            q.push(" AND r.total_minutes IS NOT NULL AND r.total_minutes <= ");
            q.push_bind(max);
        }
        if filters.tested_only {
            q.push(" AND r.tested = 1");
        }
        if let Some(date) = &filters.last_cooked_on_or_before {
            q.push(" AND (s.last_cooked IS NULL OR s.last_cooked <= ");
            q.push_bind(date.clone());
            q.push(")");
        }
        if !filters.tags.is_empty() {
            q.push(" AND r.id IN (SELECT recipe_id FROM recipe_tag WHERE tag IN (");
            let mut list = q.separated(", ");
            for tag in &filters.tags {
                list.push_bind(tag.clone());
            }
            q.push(") GROUP BY recipe_id HAVING COUNT(DISTINCT tag) = ");
            q.push_bind(i64::try_from(filters.tags.len()).unwrap_or(i64::MAX));
            q.push(")");
        }
        q.build_query_as().fetch_all(&self.pool).await
    }

    /// `(normalized raw name, canonical name)` for every ingredient of the household's
    /// non-archived recipes, keyed by recipe ID.
    pub async fn household_ingredient_names(
        &self,
        household_id: &str,
    ) -> sqlx::Result<HashMap<String, Vec<(String, Option<String>)>>> {
        let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT ri.recipe_id, ri.normalized_name, i.name
             FROM recipe_ingredient ri
             JOIN recipe r ON r.id = ri.recipe_id
             LEFT JOIN ingredient i ON i.id = ri.ingredient_id
             WHERE r.household_id = ? AND r.archived_at IS NULL
             ORDER BY ri.recipe_id, ri.position",
        )
        .bind(household_id)
        .fetch_all(&self.pool)
        .await?;
        let mut out: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
        for (recipe_id, normalized, canonical) in rows {
            out.entry(recipe_id)
                .or_default()
                .push((normalized, canonical));
        }
        Ok(out)
    }

    /// Tags of the household's non-archived recipes, keyed by recipe ID.
    pub async fn household_recipe_tags(
        &self,
        household_id: &str,
    ) -> sqlx::Result<HashMap<String, Vec<String>>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT t.recipe_id, t.tag FROM recipe_tag t JOIN recipe r ON r.id = t.recipe_id
             WHERE r.household_id = ? AND r.archived_at IS NULL ORDER BY t.recipe_id, t.rowid",
        )
        .bind(household_id)
        .fetch_all(&self.pool)
        .await?;
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for (recipe_id, tag) in rows {
            out.entry(recipe_id).or_default().push(tag);
        }
        Ok(out)
    }
}
