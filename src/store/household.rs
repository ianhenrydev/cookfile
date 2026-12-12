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
