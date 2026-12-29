use anyhow::Context;
use chrono::{DateTime, Utc};
use itertools::Itertools;
use crate::config::MessageGroup;
use crate::domain::primitives::{AttemptsCount, Count, LanguageCode, Limit, ScheduledDeletionId};
use crate::domain::primitives::chat::{InlineMessageId, TelegramChatId, TelegramMessageId};
use crate::errors::flat::flat;
use crate::repo::at_most_one_row_updated;
use crate::repository;
use crate::instrumentation::{autometrics, span};

/// What the row is about: the bot's own answer, the command that caused it, or an inline message.
/// A command is told apart from an answer because only it can be refused by Telegram for a reason
/// worth remembering — the bot not being an administrator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::Type, strum_macros::Display, strum_macros::EnumIter)]
#[strum(serialize_all = "lowercase")]
#[sqlx(type_name = "message_kind", rename_all = "lowercase")]
pub enum MessageKind {
    Reply,
    Command,
    Inline,
}

/// How far a row got. `Created` and `Warned` are the actionable ones — a message that already
/// carries the warning has only its deletion, or its placeholder, left.
///
/// The rest are terminal and stay in the table until the cleaning process removes them, so that a
/// queue which isn't doing its job can be read rather than guessed at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::Type, strum_macros::Display)]
#[strum(serialize_all = "snake_case")]
#[sqlx(type_name = "deletion_state", rename_all = "snake_case")]
pub enum DeletionState {
    Created,
    Warned,
    /// The bot deleted the message, or replaced it with its placeholder.
    Removed,
    /// The message was already gone when its turn came: someone deleted it first.
    RemovedBefore,
    /// The message was gone, or already carried its placeholder, after a request of ours had timed
    /// out: that request was most likely carried out and only its answer lost.
    RemovedOnRetry,
    /// The message grew older than Telegram lets a bot delete, so it was never even tried.
    Expired,
    /// Every attempt failed for a reason that looked transient and never stopped being one.
    Failed,
}

impl DeletionState {
    /// The states a row never leaves. What is kept in the table until the cleaning process runs.
    pub const TERMINAL: [Self; 5] = [Self::Removed, Self::RemovedBefore, Self::RemovedOnRetry, Self::Expired, Self::Failed];
}

/// The message a row points at. The two variants are the two things Telegram lets us address, and
/// they need different calls: a chat message is deleted, an inline one can only be edited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeletionTarget {
    ChatMessage {
        chat_id: TelegramChatId,
        message_id: TelegramMessageId,
    },
    InlineMessage(InlineMessageId),
}

/// A message waiting for its self-destruction, as it is written.
#[derive(Clone, Debug)]
pub struct NewDeletion {
    pub target: DeletionTarget,
    pub kind: MessageKind,
    pub group: MessageGroup,
    pub lang_code: LanguageCode,
    pub fire_after: DateTime<Utc>,
}

/// A row claimed by the worker.
#[derive(Clone, Debug)]
pub struct ScheduledDeletion {
    pub id: ScheduledDeletionId,
    pub target: DeletionTarget,
    pub kind: MessageKind,
    pub group: MessageGroup,
    pub lang_code: LanguageCode,
    pub state: DeletionState,
    /// When the message was scheduled, which is when it was sent — its age.
    pub created_at: DateTime<Utc>,
    /// Attempts that have already failed, which is what the back-off is computed from.
    pub attempts: AttemptsCount,
    /// Whether a request about the message timed out since the last step, and so may have been
    /// carried out.
    pub timed_out: bool,
}

/// Why Telegram gave no answer about the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unanswered {
    /// The connection failed, so the request never got there.
    Unreached,
    /// The request may have been carried out; only its answer never came.
    TimedOut,
    /// Telegram refused the request with a flood wait, without looking at the message.
    RateLimited,
}

/// What became of a request to keep a message from its self-destruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keeping {
    /// The message no longer self-destructs.
    Kept,
    /// The message already carries the warning, or got it while it was being kept.
    TooLate,
    /// Nothing of the bot's waits for its deletion there.
    NotFound,
}

/// The messages of one group and kind that one statement finished as expired.
#[derive(Clone, Copy, Debug)]
pub struct ExpiredDeletions {
    pub group: MessageGroup,
    pub kind: MessageKind,
    pub count: Count<ScheduledDeletion>,
    pub oldest: DateTime<Utc>,
}

impl DeletionTarget {
    /// The three columns a target is stored in: the form it doesn't take is NULL, which no
    /// comparison matches.
    pub(crate) fn columns(&self) -> (Option<TelegramChatId>, Option<TelegramMessageId>, Option<InlineMessageId>) {
        match self {
            Self::ChatMessage { chat_id, message_id } => (Some(*chat_id), Some(*message_id), None),
            Self::InlineMessage(id) => (None, None, Some(id.clone())),
        }
    }

    /// The way back. `None` means the row addresses no message at all: the table's CHECK constraint
    /// rules that out, so it takes a hand-edited row to produce one.
    fn of_columns(
        chat_id: Option<TelegramChatId>,
        message_id: Option<TelegramMessageId>,
        inline_message_id: Option<InlineMessageId>,
    ) -> Option<Self> {
        match (chat_id, message_id, inline_message_id) {
            (Some(chat_id), Some(message_id), _) => Some(Self::ChatMessage { chat_id, message_id }),
            (_, _, Some(inline_message_id)) => Some(Self::InlineMessage(inline_message_id)),
            _ => None,
        }
    }
}

repository!(ScheduledDeletions,
    /// Writes the messages down as candidates for deletion.
    ///
    /// The same message can arrive here more than once: a button on an inline message rewrites it
    /// and schedules it again. `ON CONFLICT DO NOTHING` keeps the moment it was given the first
    /// time; moving it is [`Self::extend`]'s job.
    #[autometrics]
    #[span(skip_all, fields(count = deletions.len()))]
    pub async fn schedule(&self, deletions: &[NewDeletion]) -> anyhow::Result<()> {
        if deletions.is_empty() {
            return Ok(())
        }
        let (chat_ids, message_ids, inline_message_ids, kinds, groups, lang_codes, fire_afters):
            (Vec<_>, Vec<_>, Vec<_>, Vec<_>, Vec<_>, Vec<_>, Vec<_>) = deletions.iter()
            .map(|deletion| {
                let (chat_id, message_id, inline_message_id) = deletion.target.columns();
                (chat_id, message_id, inline_message_id,
                 deletion.kind, deletion.group, deletion.lang_code.clone(), deletion.fire_after)
            })
            .multiunzip();

        sqlx::query!(
            "INSERT INTO Scheduled_Message_Deletions (chat_id, message_id, inline_message_id,
                                                      message_kind, message_group, lang_code, fire_after)
                SELECT * FROM UNNEST($1::bigint[], $2::int[], $3::text[],
                                     $4::message_kind[], $5::message_group[], $6::text[], $7::timestamptz[])
                ON CONFLICT DO NOTHING",
            &chat_ids as &[Option<TelegramChatId>],
            &message_ids as &[Option<TelegramMessageId>],
            &inline_message_ids as &[Option<InlineMessageId>],
            &kinds as &[MessageKind],
            &groups as &[MessageGroup],
            &lang_codes as &[LanguageCode],
            &fire_afters
        )
            .execute(&self.pool)
            .await
            .context("couldn't schedule the deletion of the messages")?;
        Ok(())
    },

    /// Finishes up to `limit` pending chat messages created before `created_before` as expired, in
    /// one statement, and says how many went per group and kind. Inline messages are left alone:
    /// they are edited rather than deleted, and no age limit applies to that.
    ///
    /// Rows a concurrent claim holds are skipped rather than waited for; they are the claim's to
    /// finish.
    #[autometrics]
    #[span(skip_all, fields(limit = %limit))]
    pub async fn expire_stale(&self, created_before: DateTime<Utc>, limit: Limit) -> anyhow::Result<Vec<ExpiredDeletions>> {
        let rows = sqlx::query!(
            r#"WITH expired AS (
                    UPDATE Scheduled_Message_Deletions SET state = 'expired', finished_at = current_timestamp
                    WHERE id IN (
                        SELECT id FROM Scheduled_Message_Deletions
                        WHERE finished_at IS NULL AND inline_message_id IS NULL AND created_at < $1
                        LIMIT $2
                        FOR UPDATE SKIP LOCKED
                    )
                    RETURNING message_group, message_kind, created_at
                )
                SELECT message_group AS "group!: MessageGroup", message_kind AS "kind!: MessageKind",
                       count(*) AS "count!: Count<ScheduledDeletion>", min(created_at) AS "oldest!"
                FROM expired GROUP BY message_group, message_kind"#,
            created_before, limit as Limit
        )
            .fetch_all(&self.pool)
            .await
            .context("couldn't expire the stale deletions")?;
        Ok(rows.into_iter()
            .map(|row| ExpiredDeletions { group: row.group, kind: row.kind, count: row.count, oldest: row.oldest })
            .collect())
    },

    /// Takes up to `limit` messages whose time has come, leasing them until `lease_until`.
    ///
    /// The lease is what makes the claim exclusive: the row's lock lives only as long as this one
    /// statement, so pushing `fire_after` forward is the only thing that keeps a second instance of
    /// the bot (or an overlapping tick of the same one) from acting on the same message while it is
    /// being worked on. A worker that dies mid-batch leaves its messages to be claimed again once
    /// the lease runs out, rather than for ever.
    #[autometrics]
    #[span(skip_all, fields(limit = %limit))]
    pub async fn claim_due(&self, limit: Limit, lease_until: DateTime<Utc>) -> anyhow::Result<Vec<ScheduledDeletion>> {
        let rows = sqlx::query!(
            r#"UPDATE Scheduled_Message_Deletions SET fire_after = $2
                WHERE id IN (
                    SELECT id FROM Scheduled_Message_Deletions
                    WHERE fire_after <= current_timestamp AND finished_at IS NULL
                    ORDER BY fire_after
                    LIMIT $1
                    FOR UPDATE SKIP LOCKED
                )
                RETURNING id AS "id: ScheduledDeletionId", chat_id AS "chat_id: TelegramChatId",
                          message_id AS "message_id: TelegramMessageId",
                          inline_message_id AS "inline_message_id: InlineMessageId",
                          message_kind AS "kind: MessageKind", message_group AS "group: MessageGroup",
                          lang_code AS "lang_code: LanguageCode", state AS "state: DeletionState",
                          created_at, attempts AS "attempts!: AttemptsCount", timed_out"#,
            limit as Limit, lease_until
        )
            .fetch_all(&self.pool)
            .await
            .context("couldn't claim the messages due for deletion")?;

        let mut claimed = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(target) = DeletionTarget::of_columns(row.chat_id, row.message_id, row.inline_message_id) else {
                // Left as failed rather than skipped: the lease runs out, and a row nobody can act
                // on would come back with every tick for ever.
                tracing::error!(id = %row.id, "a scheduled deletion points at no message, giving up on it");
                self.finish(row.id, DeletionState::Failed).await
                    .unwrap_or_else(|e| tracing::error!(id = %row.id, error = flat!(e),
                        "couldn't give up on the unusable scheduled deletion"));
                continue
            };
            claimed.push(ScheduledDeletion {
                id: row.id,
                target,
                kind: row.kind,
                group: row.group,
                lang_code: row.lang_code,
                state: row.state,
                created_at: row.created_at,
                attempts: row.attempts,
                timed_out: row.timed_out,
            });
        }
        Ok(claimed)
    },

    /// How many messages are still waiting — reported as a gauge, so a queue that stops draining is
    /// visible before the chats are. The finished rows are left out: they are history, and counting
    /// them would make the gauge grow on its own until the cleaning process runs.
    #[autometrics]
    #[span(skip_all)]
    pub async fn count_pending(&self) -> anyhow::Result<Count<ScheduledDeletion>> {
        sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!: Count<ScheduledDeletion>"
                FROM Scheduled_Message_Deletions WHERE finished_at IS NULL"#)
            .fetch_one(&self.pool)
            .await
            .context("couldn't count the pending deletions")
    },

    /// Records that the message now carries the warning and moves it to the end of the grace period.
    #[autometrics]
    #[span(skip_all, fields(id = %id))]
    pub async fn mark_warned(&self, id: ScheduledDeletionId, fire_after: DateTime<Utc>) -> anyhow::Result<()> {
        sqlx::query!("UPDATE Scheduled_Message_Deletions SET state = 'warned', fire_after = $2, timed_out = false
                    WHERE id = $1",
                id as ScheduledDeletionId, fire_after)
            .execute(&self.pool)
            .await
            .context("couldn't mark the scheduled deletion as warned")?;
        Ok(())
    },

    /// Counts one failed attempt and pushes the row back by `retry_after`.
    #[autometrics]
    #[span(skip_all, fields(id = %id))]
    pub async fn postpone(&self, id: ScheduledDeletionId, retry_after: DateTime<Utc>) -> anyhow::Result<AttemptsCount> {
        let attempts = sqlx::query_scalar!(
            r#"UPDATE Scheduled_Message_Deletions SET attempts = attempts + 1, fire_after = $2
                    WHERE id = $1 RETURNING attempts AS "attempts!: AttemptsCount""#,
                id as ScheduledDeletionId, retry_after)
            .fetch_one(&self.pool)
            .await
            .context("couldn't postpone the scheduled deletion")?;
        Ok(attempts)
    },

    /// Pushes the row back to `retry_after` without counting an attempt. A timeout is remembered
    /// until the next step, since the request may still have been carried out.
    #[autometrics]
    #[span(skip_all, fields(id = %id))]
    pub async fn defer(&self, id: ScheduledDeletionId, retry_after: DateTime<Utc>, why: Unanswered) -> anyhow::Result<()> {
        sqlx::query!(
            "UPDATE Scheduled_Message_Deletions SET fire_after = $2, timed_out = timed_out OR $3 WHERE id = $1",
                id as ScheduledDeletionId, retry_after, why == Unanswered::TimedOut)
            .execute(&self.pool)
            .await
            .context("couldn't defer the scheduled deletion")?;
        Ok(())
    },

    /// Moves the deletion of a message that hasn't been warned yet to `fire_after`, as for a
    /// message somebody is still reading. The moment never comes earlier than the one stored, a
    /// lease included, nor later than `max_delay` after the message was sent.
    ///
    /// Says what state the waiting row was in, `None` if none was. A `warned` row is left alone:
    /// the message is already on its way out. The state is checked on the row being moved, so one
    /// the worker warns or finishes meanwhile is left alone too, and reported as warned.
    #[autometrics]
    #[span(skip_all, fields(target = ?target, fire_after = %fire_after))]
    pub async fn extend(
        &self,
        target: &DeletionTarget,
        fire_after: DateTime<Utc>,
        max_delay: std::time::Duration,
    ) -> anyhow::Result<Option<DeletionState>> {
        let (chat_id, message_id, inline_message_id) = target.columns();
        sqlx::query_scalar!(
            r#"WITH found AS (
                    SELECT id, state FROM Scheduled_Message_Deletions
                    WHERE ((chat_id = $1 AND message_id = $2) OR inline_message_id = $3) AND finished_at IS NULL
                ), extended AS (
                    UPDATE Scheduled_Message_Deletions d
                    SET fire_after = LEAST(GREATEST(d.fire_after, $4), d.created_at + $5::interval)
                    FROM found WHERE d.id = found.id AND d.state = 'created' AND d.finished_at IS NULL
                    RETURNING d.id
                )
                SELECT CASE WHEN state = 'created' AND NOT EXISTS (SELECT 1 FROM extended) THEN 'warned'
                            ELSE state END AS "state!: DeletionState"
                FROM found"#,
                chat_id as Option<TelegramChatId>, message_id as Option<TelegramMessageId>,
                inline_message_id as Option<InlineMessageId>, fire_after, max_delay as std::time::Duration)
            .fetch_optional(&self.pool)
            .await
            .context("couldn't extend the deletion of a message")
    },

    /// Calls off the self-destruction of one of the bot's own messages in a chat, unless it has
    /// already been warned: then its text is the warning, and there is nothing left worth keeping.
    ///
    /// The state is checked on the row being deleted, not on the one found, so a warning or an
    /// ending the worker writes meanwhile is seen and the row is left alone.
    #[autometrics]
    #[span(skip_all, fields(message_id = %message_id))]
    pub async fn keep(&self, chat_id: TelegramChatId, message_id: TelegramMessageId) -> anyhow::Result<Keeping> {
        let kept = sqlx::query_scalar!(
            r#"WITH found AS (
                    SELECT id FROM Scheduled_Message_Deletions
                    WHERE chat_id = $1 AND message_id = $2 AND message_kind = 'reply' AND finished_at IS NULL
                ), kept AS (
                    DELETE FROM Scheduled_Message_Deletions d
                    USING found WHERE d.id = found.id AND d.state = 'created' AND d.finished_at IS NULL
                    RETURNING d.id
                )
                SELECT EXISTS (SELECT 1 FROM kept) AS "kept!" FROM found"#,
                chat_id as TelegramChatId, message_id as TelegramMessageId)
            .fetch_optional(&self.pool)
            .await
            .context("couldn't keep a message from its self-destruction")?;
        Ok(match kept {
            Some(true) => Keeping::Kept,
            Some(false) => Keeping::TooLate,
            None => Keeping::NotFound,
        })
    },

    /// Like [`Self::mark_warned`], for a message known by its address and not by its row. Says whether
    /// the message was waiting for its deletion at all.
    #[autometrics]
    #[span(skip_all, fields(target = ?target, fire_after = %fire_after))]
    pub async fn mark_message_warned(
        &self,
        target: &DeletionTarget,
        fire_after: DateTime<Utc>,
    ) -> anyhow::Result<bool> {
        let (chat_id, message_id, inline_message_id) = target.columns();
        sqlx::query!(
            "UPDATE Scheduled_Message_Deletions SET state = 'warned', fire_after = $4, timed_out = false
                WHERE ((chat_id = $1 AND message_id = $2) OR inline_message_id = $3) AND finished_at IS NULL",
                chat_id as Option<TelegramChatId>, message_id as Option<TelegramMessageId>,
                inline_message_id as Option<InlineMessageId>, fire_after)
            .execute(&self.pool)
            .await
            .context("couldn't mark the deletion of a message as warned")
            .and_then(at_most_one_row_updated)
    },

    /// Leaves the row behind in a terminal state instead of dropping it, so that what the worker
    /// did — and what it couldn't do — can be read out of the table until the cleaning process
    /// takes it away.
    #[autometrics]
    #[span(skip_all, fields(id = %id, state = %state))]
    pub async fn finish(&self, id: ScheduledDeletionId, state: DeletionState) -> anyhow::Result<()> {
        sqlx::query!(
            "UPDATE Scheduled_Message_Deletions SET state = $2, finished_at = current_timestamp WHERE id = $1",
                id as ScheduledDeletionId, state as DeletionState)
            .execute(&self.pool)
            .await
            .context("couldn't finish the scheduled deletion")?;
        Ok(())
    },

    /// Removes the rows that were finished before `older_than`, and says how many went.
    #[autometrics]
    #[span(skip_all)]
    pub async fn delete_finished(&self, older_than: DateTime<Utc>) -> anyhow::Result<u64> {
        let result = sqlx::query!(
            "DELETE FROM Scheduled_Message_Deletions WHERE finished_at IS NOT NULL AND finished_at < $1",
                older_than)
            .execute(&self.pool)
            .await
            .context("couldn't clean the finished deletions up")?;
        Ok(result.rows_affected())
    },

    /// Calls the self-destruction off — for a message that has just become worth keeping, like an
    /// application answered before it could expire.
    #[autometrics]
    #[span(skip_all, fields(target = ?target))]
    pub async fn cancel(&self, target: &DeletionTarget) -> anyhow::Result<()> {
        let (chat_id, message_id, inline_message_id) = target.columns();
        sqlx::query!(
                "DELETE FROM Scheduled_Message_Deletions
                    WHERE (chat_id = $1 AND message_id = $2) OR inline_message_id = $3",
                chat_id as Option<TelegramChatId>, message_id as Option<TelegramMessageId>,
                inline_message_id as Option<InlineMessageId>)
            .execute(&self.pool)
            .await
            .context("couldn't cancel the deletion of a message")?;
        Ok(())
    }
);
