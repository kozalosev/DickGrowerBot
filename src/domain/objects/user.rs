use chrono::{DateTime, Utc};
use crate::domain::primitives::{Length, UserId, DisplayName};

#[derive(sqlx::FromRow, Debug)]
pub struct User {
    pub uid: UserId,
    pub name: DisplayName,
    pub created_at: DateTime<Utc>
}

#[derive(sqlx::FromRow, Debug, PartialEq, derive_more::Constructor)]
pub struct ExternalUser {
    pub uid: UserId,
    pub length: Length,
}

#[derive(sqlx::FromRow, Debug, PartialEq)]
pub struct BannedUser {
    pub uid: UserId,
    pub banned_until: DateTime<Utc>,
}
