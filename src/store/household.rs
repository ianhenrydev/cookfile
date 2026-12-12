//! Households and their members.

use sqlx::FromRow;

use super::{Store, new_id, now};

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Household {
    pub id: String,
    pub name: String,
    pub time_zone: String,
    pub week_start: String,
    pub default_servings: i64,
    /// JSON array of meal names, e.g. `["dinner"]`.
    pub planned_meals: String,
    pub created_at: String,
}

/// A person who can act on a household. Never carries the token or its hash.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Member {
    pub id: String,
    pub household_id: String,
    pub name: String,
    pub created_at: String,
    pub revoked_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevokeOutcome {
    Revoked(Member),
    AlreadyRevoked(Member),
    NotFound,
}

// Column lists as macros so queries stay `&'static str` (sqlx's `SqlSafeStr`).
macro_rules! household_columns {
    () => {
        "id, name, time_zone, week_start, default_servings, planned_meals, created_at"
    };
}
macro_rules! member_columns {
    () => {
        "id, household_id, name, created_at, revoked_at"
    };
}

impl Store {
    /// Create a household with schema defaults for everything but name and time zone.
    ///
    /// The caller validates `time_zone` as an IANA name.
    pub async fn create_household(&self, name: &str, time_zone: &str) -> sqlx::Result<Household> {
        sqlx::query_as(concat!(
            "INSERT INTO household (id, name, time_zone, created_at) VALUES (?, ?, ?, ?)
             RETURNING ",
            household_columns!()
        ))
        .bind(new_id())
        .bind(name)
        .bind(time_zone)
        .bind(now())
        .fetch_one(&self.pool)
        .await
    }

    pub async fn get_household(&self, id: &str) -> sqlx::Result<Option<Household>> {
        sqlx::query_as(concat!(
            "SELECT ",
            household_columns!(),
            " FROM household WHERE id = ?"
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn list_households(&self) -> sqlx::Result<Vec<Household>> {
        sqlx::query_as(concat!(
            "SELECT ",
            household_columns!(),
            " FROM household ORDER BY created_at, id"
        ))
        .fetch_all(&self.pool)
        .await
    }

    /// Add a member who authenticates with the token whose SHA-256 hex is `token_hash`.
    pub async fn add_member(
        &self,
        household_id: &str,
        name: &str,
        token_hash: &str,
    ) -> sqlx::Result<Member> {
        sqlx::query_as(concat!(
            "INSERT INTO member (id, household_id, name, token_hash, created_at)
             VALUES (?, ?, ?, ?, ?)
             RETURNING ",
            member_columns!()
        ))
        .bind(new_id())
        .bind(household_id)
        .bind(name)
        .bind(token_hash)
        .bind(now())
        .fetch_one(&self.pool)
        .await
    }

    pub async fn get_member(&self, id: &str) -> sqlx::Result<Option<Member>> {
        sqlx::query_as(concat!(
            "SELECT ",
            member_columns!(),
            " FROM member WHERE id = ?"
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// All members of a household, including revoked ones, oldest first.
    pub async fn list_members(&self, household_id: &str) -> sqlx::Result<Vec<Member>> {
        sqlx::query_as(concat!(
            "SELECT ",
            member_columns!(),
            " FROM member WHERE household_id = ? ORDER BY created_at, id"
        ))
        .bind(household_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Mark a member's token as revoked. Idempotent.
    pub async fn revoke_member(&self, id: &str) -> sqlx::Result<RevokeOutcome> {
        let revoked: Option<Member> = sqlx::query_as(concat!(
            "UPDATE member SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL
             RETURNING ",
            member_columns!()
        ))
        .bind(now())
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(match revoked {
            Some(member) => RevokeOutcome::Revoked(member),
            None => match self.get_member(id).await? {
                Some(member) => RevokeOutcome::AlreadyRevoked(member),
                None => RevokeOutcome::NotFound,
            },
        })
    }

    /// Find the non-revoked member whose token hashes to `token_hash`.
    pub async fn find_active_member_by_token_hash(
        &self,
        token_hash: &str,
    ) -> sqlx::Result<Option<Member>> {
        sqlx::query_as(concat!(
            "SELECT ",
            member_columns!(),
            " FROM member WHERE token_hash = ? AND revoked_at IS NULL"
        ))
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await
    }
}

/// A rule to add. `value` is stored as given: text, or a JSON array for combinations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRule {
    pub kind: String,
    pub value: String,
    pub note: Option<String>,
}

/// Everything `update_household` can change, already validated and resolved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HouseholdChanges {
    pub time_zone: Option<String>,
    pub week_start: Option<String>,
    pub default_servings: Option<i64>,
    /// JSON array of meal names.
    pub planned_meals: Option<String>,
    pub add_rules: Vec<NewRule>,
    pub remove_rule_ids: Vec<i64>,
    pub add_staple_ids: Vec<i64>,
    pub remove_staple_ids: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeOutcome {
    Applied,
    /// These rule IDs aren't the household's; nothing was changed.
    UnknownRuleIds(Vec<i64>),
}

impl Store {
    /// Apply household changes in one transaction: all or nothing.
    ///
    /// Adding a rule that already exists (same kind and value) is a no-op, as is
    /// adding a staple twice or removing one that isn't there.
    pub async fn update_household(
        &self,
        household_id: &str,
        changes: &HouseholdChanges,
    ) -> sqlx::Result<ChangeOutcome> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;

        let mut unknown = Vec::new();
        for id in &changes.remove_rule_ids {
            let found: Option<(i64,)> =
                sqlx::query_as("SELECT id FROM household_rule WHERE id = ? AND household_id = ?")
                    .bind(id)
                    .bind(household_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            if found.is_none() && !unknown.contains(id) {
                unknown.push(*id);
            }
        }
        if !unknown.is_empty() {
            return Ok(ChangeOutcome::UnknownRuleIds(unknown));
        }

        sqlx::query(
            "UPDATE household SET
               time_zone = COALESCE(?, time_zone),
               week_start = COALESCE(?, week_start),
               default_servings = COALESCE(?, default_servings),
               planned_meals = COALESCE(?, planned_meals)
             WHERE id = ?",
        )
        .bind(&changes.time_zone)
        .bind(&changes.week_start)
        .bind(changes.default_servings)
        .bind(&changes.planned_meals)
        .bind(household_id)
        .execute(&mut *tx)
        .await?;

        for id in &changes.remove_rule_ids {
            sqlx::query("DELETE FROM household_rule WHERE id = ? AND household_id = ?")
                .bind(id)
                .bind(household_id)
                .execute(&mut *tx)
                .await?;
        }
        let created_at = now();
        for rule in &changes.add_rules {
            sqlx::query(
                "INSERT INTO household_rule (household_id, kind, value, note, created_at)
                 SELECT ?, ?, ?, ?, ?
                 WHERE NOT EXISTS (
                   SELECT 1 FROM household_rule WHERE household_id = ? AND kind = ? AND value = ?)",
            )
            .bind(household_id)
            .bind(&rule.kind)
            .bind(&rule.value)
            .bind(&rule.note)
            .bind(&created_at)
            .bind(household_id)
            .bind(&rule.kind)
            .bind(&rule.value)
            .execute(&mut *tx)
            .await?;
        }
        for id in &changes.remove_staple_ids {
            sqlx::query("DELETE FROM staple WHERE household_id = ? AND ingredient_id = ?")
                .bind(household_id)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        for id in &changes.add_staple_ids {
            sqlx::query(
                "INSERT INTO staple (household_id, ingredient_id) VALUES (?, ?)
                 ON CONFLICT DO NOTHING",
            )
            .bind(household_id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(ChangeOutcome::Applied)
    }

    /// Names of the household's active (non-revoked) members, oldest first.
    pub async fn active_member_names(&self, household_id: &str) -> sqlx::Result<Vec<String>> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT name FROM member WHERE household_id = ? AND revoked_at IS NULL
             ORDER BY created_at, id",
        )
        .bind(household_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(name,)| name).collect())
    }

    /// Canonical names of the household's staples, alphabetical.
    pub async fn staple_names(&self, household_id: &str) -> sqlx::Result<Vec<String>> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT i.name FROM staple s JOIN ingredient i ON i.id = s.ingredient_id
             WHERE s.household_id = ? ORDER BY i.name",
        )
        .bind(household_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(name,)| name).collect())
    }
}
