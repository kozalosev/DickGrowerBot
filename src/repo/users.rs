use autometrics::autometrics;
use anyhow::Context;
use crate::domain::objects::{BannedUser, User};
use crate::domain::primitives::{BonusPercent, DaysCount, Ratio, UserId, DisplayName, Username};
use crate::errors::details::DetailedContext;
use crate::repo::ChatIdKind;
use crate::repository;
use domain_types::literal;

repository!(Users,
    /// A username is taken off whoever held it before, since it now belongs to this user.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(uid = user_id.value(), name = %name))]
    pub async fn create_or_update(
        &self,
        user_id: UserId,
        name: &str,
        username: Option<&Username>,
    ) -> anyhow::Result<User> {
        let mut tx = self.pool.begin()
            .await
            .user_context(user_id, "couldn't begin upserting the user")?;
        if let Some(username) = username {
            sqlx::query!(
                "UPDATE Users SET username = NULL WHERE lower(username) = lower($1) AND uid <> $2",
                    username as &Username, user_id as UserId)
                .execute(&mut *tx)
                .await
                .user_context(user_id, "couldn't take the username off its previous holder")?;
        }
        let user = sqlx::query_as!(User,
            r#"INSERT INTO Users(uid, name, username) VALUES ($1, $2, $3)
                ON CONFLICT (uid) DO UPDATE SET name = $2, username = $3
                RETURNING uid AS "uid: UserId", name AS "name: DisplayName", created_at"#,
                user_id as UserId, name, username as Option<&Username>)
            .fetch_one(&mut *tx)
            .await
            .user_context(user_id, "couldn't upsert the user")?;
        tx.commit()
            .await
            .user_context(user_id, "couldn't commit the upsert of the user")?;
        Ok(user)
    }
,
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn get_chat_members(&self, chat_id: &ChatIdKind) -> anyhow::Result<Vec<User>> {
        sqlx::query_as!(User,
            r#"SELECT u.uid AS "uid: UserId", name AS "name: DisplayName", created_at FROM Users u
                JOIN Dicks d USING (uid)
                JOIN Chats c ON d.chat_id = c.id
                WHERE c.chat_id = $1::bigint OR c.chat_instance = $1::text"#,
                chat_id.value() as String)
            .fetch_all(&self.pool)
            .await
            .context("couldn't get the users of the chat")
    }
,
    /// The member of the chat last seen with this username, ignoring case. A member is whoever has a
    /// dick there.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id, username = %username))]
    pub async fn find_chat_member_by_username(
        &self,
        chat_id: &ChatIdKind,
        username: &Username,
    ) -> anyhow::Result<Option<User>> {
        sqlx::query_as!(User,
            r#"SELECT u.uid AS "uid: UserId", name AS "name: DisplayName", u.created_at FROM Users u
                JOIN Dicks d USING (uid)
                JOIN Chats c ON d.chat_id = c.id
                WHERE (c.chat_id = $1::bigint OR c.chat_instance = $1::text)
                    AND lower(u.username) = lower($2)"#,
                chat_id.value() as String, username as &Username)
            .fetch_optional(&self.pool)
            .await
            .context("couldn't find the member of the chat by the username")
    }
,
    /// The player last seen with this username, ignoring case, in any chat. A player is whoever has
    /// a dick somewhere.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(username = %username))]
    pub async fn find_player_by_username(&self, username: &Username) -> anyhow::Result<Option<User>> {
        sqlx::query_as!(User,
            r#"SELECT uid AS "uid: UserId", name AS "name: DisplayName", created_at FROM Users u
                WHERE lower(username) = lower($1)
                    AND EXISTS (SELECT 1 FROM Dicks d WHERE d.uid = u.uid)"#,
                username as &Username)
            .fetch_optional(&self.pool)
            .await
            .context("couldn't find the player by the username")
    }
,
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn get_random_active_member(
        &self,
        chat_id: &ChatIdKind,
        inactivity_days: DaysCount,
    ) -> anyhow::Result<Option<User>> {
        sqlx::query_as!(User,
            r#"SELECT u.uid AS "uid: UserId", name AS "name: DisplayName", u.created_at FROM Users u
                JOIN Dicks d USING (uid)
                JOIN Chats c ON d.chat_id = c.id
                WHERE (c.chat_id = $1::bigint OR c.chat_instance = $1::text)
                    AND updated_at > current_timestamp - make_interval(days => $2::bigint::int)
                ORDER BY random() LIMIT 1"#,
                chat_id.value() as String, inactivity_days as DaysCount)
            .fetch_optional(&self.pool)
            .await
            .context("couldn't get a random active user of the chat")
    }
,
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id, rich_exclusion_ratio = rich_exclusion_ratio.value()))]
    pub async fn get_random_active_poor_member(
        &self,
        chat_id: &ChatIdKind,
        rich_exclusion_ratio: Ratio,
        inactivity_days: DaysCount,
    ) -> anyhow::Result<Option<User>> {
        let wealth_borderline = (literal!(Ratio = 1.0) - rich_exclusion_ratio)?;
        sqlx::query_as!(User,
            r#"WITH ranked_users AS (
                SELECT u.uid, name, u.created_at, PERCENT_RANK() OVER (ORDER BY length) AS percentile_rank
                    FROM Users u
                    JOIN Dicks d USING (uid)
                    JOIN Chats c ON d.chat_id = c.id
                    WHERE (c.chat_id = $1::bigint OR c.chat_instance = $1::text)
                        AND updated_at > current_timestamp - make_interval(days => $3::bigint::int)
            )
            SELECT uid AS "uid: UserId", name AS "name: DisplayName", created_at
            FROM ranked_users
            WHERE percentile_rank <= $2
            ORDER BY random() LIMIT 1"#,
                chat_id.value() as String, wealth_borderline as Ratio, inactivity_days as DaysCount)
            .fetch_optional(&self.pool)
            .await
            .context("couldn't get a random active poor user of the chat")
    }
,
    /// A weighted draw among the active members. The weight grows linearly down the ranking by
    /// length, from 1 for the longest to `1 + poorest_bonus` for the shortest, and is divided by
    /// one plus the member's wins of the last `recent_wins_days` days.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn get_random_active_member_with_poor_in_priority(
        &self,
        chat_id: &ChatIdKind,
        inactivity_days: DaysCount,
        poorest_bonus: BonusPercent,
        recent_wins_days: DaysCount,
    ) -> anyhow::Result<Option<User>> {
        sqlx::query_as!(User,
            r#"WITH members AS (
                SELECT u.uid, u.name, u.created_at, d.chat_id,
                       1.0 + $3::smallint / 100.0 * (1.0 - PERCENT_RANK() OVER (ORDER BY d.length)) AS rank_weight
                FROM Users u
                  JOIN Dicks d USING (uid)
                  JOIN Chats c ON d.chat_id = c.id
                WHERE (c.chat_id = $1::bigint OR c.chat_instance = $1::text)
                  AND d.updated_at > current_timestamp - make_interval(days => $2::bigint::int)
            ),
                 user_weights AS (
                     SELECT m.uid, m.name, m.created_at,
                            m.rank_weight / (1 + (
                                SELECT COUNT(*) FROM Dick_of_Day dod
                                WHERE dod.chat_id = m.chat_id AND dod.winner_uid = m.uid
                                  AND dod.created_at >= current_date - $4::int
                            )) AS weight
                     FROM members m
                 ),
                 cumulative_weights AS (
                     SELECT uid, name, created_at, weight,
                            SUM(weight) OVER (ORDER BY uid) AS cumulative_weight, -- Cumulative weight
                            SUM(weight) OVER () AS total_weight
                     FROM user_weights
                 ),
                 random_value AS (
                     SELECT RANDOM() * (SELECT total_weight FROM cumulative_weights LIMIT 1) AS rand_value  -- Generate one random value
                 )
            SELECT uid AS "uid: UserId", name AS "name: DisplayName", created_at
            FROM cumulative_weights, random_value
            WHERE cumulative_weight >= random_value.rand_value
            ORDER BY cumulative_weight
            LIMIT 1;  -- Select the first user whose cumulative weight exceeds the random value"#,
                chat_id.value() as String, inactivity_days as DaysCount,
                poorest_bonus as BonusPercent, recent_wins_days as DaysCount)
            .fetch_optional(&self.pool)
            .await
            .context("couldn't get a random active user of the chat")
    }
,
    #[autometrics]
    #[tracing::instrument(skip_all, fields(uid = user_id.value()))]
    pub async fn get_user(&self, user_id: UserId) -> anyhow::Result<Option<User>> {
        sqlx::query_as!(User, r#"SELECT uid AS "uid: UserId", name AS "name: DisplayName", created_at FROM Users WHERE uid = $1"#, user_id as UserId)
            .fetch_optional(&self.pool)
            .await
            .user_context(user_id, "couldn't get the user")
    }
,
    /// Every user whose ban is still running. The list is tiny, so the bot keeps the whole of it
    /// in memory instead of asking the database about each user separately.
    #[autometrics]
    #[tracing::instrument(skip_all)]
    pub async fn get_banned(&self) -> anyhow::Result<Vec<BannedUser>> {
        sqlx::query_as!(BannedUser,
            r#"SELECT uid AS "uid: UserId", banned_until AS "banned_until!"
                FROM Users WHERE banned_until > current_timestamp"#)
            .fetch_all(&self.pool)
            .await
            .context("couldn't get the list of banned users")
    }
,
    /// The user's mention setting for every chat; `true` when unset.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(uid = user_id.value()))]
    pub async fn get_shrink_mentions_enabled(&self, user_id: UserId) -> anyhow::Result<bool> {
        sqlx::query_scalar!(
                "SELECT (settings->>'shrink_mentions_enabled')::bool FROM Users WHERE uid = $1",
                user_id as UserId)
            .fetch_optional(&self.pool)
            .await
            .user_context(user_id, "couldn't get the mention setting of the user")
            .map(|value| value.flatten().unwrap_or(true))
    }
,
    #[autometrics]
    #[tracing::instrument(skip_all, fields(uid = user_id.value(), enabled))]
    pub async fn set_shrink_mentions_enabled(&self, user_id: UserId, enabled: bool) -> anyhow::Result<()> {
        sqlx::query!(
                "UPDATE Users SET settings = jsonb_set(settings, '{shrink_mentions_enabled}', to_jsonb($2::bool))
                    WHERE uid = $1",
                user_id as UserId, enabled)
            .execute(&self.pool)
            .await
            .user_context(user_id, "couldn't set the mention setting of the user")?;
        Ok(())
    }
,
    #[cfg(test)]
    pub async fn get_all_users(&self) -> anyhow::Result<Vec<User>> {
        sqlx::query_as!(User, r#"SELECT uid AS "uid: UserId", name AS "name: DisplayName", created_at FROM Users"#)
            .fetch_all(&self.pool)
            .await
            .map_err(Into::into)
    }
);
