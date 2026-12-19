use anyhow::Context;
use autometrics::autometrics;
use crate::domain::primitives::chat::{InlineMessageId, TelegramChatId, TelegramMessageId};
use crate::repo::DeletionTarget;
use crate::repository;

/// The result of a battle that Telegram didn't let the bot put on its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnshownBattleResult {
    /// The result as the message shows it, in HTML.
    pub text: String,
    /// The same, short and plain, for an answer to a callback query.
    pub alert: String,
}

repository!(UnshownBattleResults,
    #[autometrics]
    #[tracing::instrument(skip_all, fields(target = ?target))]
    pub async fn get(&self, target: &DeletionTarget) -> anyhow::Result<Option<UnshownBattleResult>> {
        let (chat_id, message_id, inline_message_id) = target.columns();
        sqlx::query_as!(UnshownBattleResult,
                "SELECT text, alert FROM Unshown_Battle_Results
                    WHERE (chat_id = $1 AND message_id = $2) OR inline_message_id = $3",
                chat_id as Option<TelegramChatId>, message_id as Option<TelegramMessageId>,
                inline_message_id as Option<InlineMessageId>)
            .fetch_optional(&self.pool)
            .await
            .context("couldn't read an unshown battle result")
    },

    /// Keeps the first result of a message: a message has one battle.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(target = ?target))]
    pub async fn store(&self, target: &DeletionTarget, result: &UnshownBattleResult) -> anyhow::Result<()> {
        let (chat_id, message_id, inline_message_id) = target.columns();
        sqlx::query!(
                "INSERT INTO Unshown_Battle_Results (chat_id, message_id, inline_message_id, text, alert)
                    VALUES ($1, $2, $3, $4, $5)
                    ON CONFLICT DO NOTHING",
                chat_id as Option<TelegramChatId>, message_id as Option<TelegramMessageId>,
                inline_message_id as Option<InlineMessageId>, result.text, result.alert)
            .execute(&self.pool)
            .await
            .context("couldn't store an unshown battle result")?;
        Ok(())
    },

    #[autometrics]
    #[tracing::instrument(skip_all, fields(target = ?target))]
    pub async fn forget(&self, target: &DeletionTarget) -> anyhow::Result<()> {
        let (chat_id, message_id, inline_message_id) = target.columns();
        sqlx::query!(
                "DELETE FROM Unshown_Battle_Results
                    WHERE (chat_id = $1 AND message_id = $2) OR inline_message_id = $3",
                chat_id as Option<TelegramChatId>, message_id as Option<TelegramMessageId>,
                inline_message_id as Option<InlineMessageId>)
            .execute(&self.pool)
            .await
            .context("couldn't forget an unshown battle result")?;
        Ok(())
    }
);
