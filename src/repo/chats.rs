use autometrics::autometrics;
use std::str::FromStr;
use anyhow::Context;
use sqlx::{Postgres, Transaction};
use crate::domain::enums::MessageGroup;
use crate::domain::objects::{AllowedTopics, ChatCleanupSettings};
use crate::domain::primitives::{Count, DelayMinutes, SupportedLanguage};
use crate::domain::primitives::chat::{ChatIdFull, ChatIdKind, ChatIdPartiality, ChatIdSource, ChatTitle, InternalChatId, TelegramChatId, TelegramChatInstanceId, TopicId};
use crate::errors::details::{DetailedContext, Details};
use crate::repo::ensure_only_one_row_updated;
use crate::{error, repository};

/// The one key of the `cleanup` object that isn't a message group. A group can never be called
/// this, so the two live side by side.
const INLINE_KEY: &str = "inline";

#[derive(sqlx::FromRow, Debug, Clone)]
pub struct Chat {
    pub internal_id: InternalChatId,
    pub chat_id: Option<TelegramChatId>,
    pub chat_instance: Option<TelegramChatInstanceId>,
    /// The bot can't post to this chat: it was kicked, blocked, muted, or the chat is gone. Set
    /// when Telegram refuses a message for that reason, cleared by the next command processed in
    /// the chat.
    pub is_unreachable: bool,
}

#[derive(Debug, derive_more::Error, derive_more::Display)]
pub struct NoChatIdError(#[error(not(source))] InternalChatId);

/// What became of a chat when Telegram turned its group into a supergroup.
///
/// The `Display` strings are the values of the `outcome` label of the migration metric, so they
/// are a part of the observability contract — renaming a variant renames a time series.
#[derive(Debug, PartialEq, Eq, Clone, Copy, strum_macros::Display, strum_macros::EnumIter)]
#[strum(serialize_all = "snake_case")]
pub enum ChatMigrationOutcome {
    /// The row was repointed at the new id, keeping its internal one, so everything the chat had
    /// came along.
    Migrated,
    /// The row was repointed, but it had no `chat_instance` of its own — the chat was never
    /// anchored. Whatever it played through inline mode sits in a separate row keyed by an
    /// instance that the migration has just reissued, so that half is gone while the rest of the
    /// chat came across intact.
    MigratedUnanchored,
    /// Nothing was known by the old `chat_id`. Either the bot had never seen this chat, or it was
    /// only ever known by its `chat_instance` — and that changes with the migration too, which
    /// leaves such a row unreachable for good. The two are indistinguishable from here.
    Untraceable,
    /// Both ids already have a row of their own. Nothing is lost, but the chat's state is split in
    /// two and only a human can decide how to fold it together.
    Conflict,
}

/// Reads the `topics` object of `Chats.settings` — an id-keyed set, `{"<topic id>": true}`. Only
/// the keys carry meaning; the values exist because an object is what merges and deletes cleanly
/// in one statement (see [`Chats::allow_topic`]).
///
/// A key that isn't a topic id is skipped: nothing but this module writes there, but a hand-edited
/// row must not take the whole restriction down with it.
fn parse_allowed_topics(value: sqlx::types::JsonValue) -> AllowedTopics {
    let sqlx::types::JsonValue::Object(entries) = value else {
        tracing::warn!(value = ?value, "the allowed topics of a chat are not an object");
        return AllowedTopics::default()
    };
    let topics = entries.into_iter()
        .map(|(id, _)| id)
        .filter_map(|id| id.parse::<u32>()
            .inspect_err(|_| tracing::warn!(topic_id = %id, "an unparsable topic id is stored for the chat"))
            .map(TopicId::new)
            .ok())
        .collect();
    AllowedTopics::new(topics)
}

/// Reads the `cleanup` object of `Chats.settings` — a group-keyed map of the delays the chat chose,
/// in minutes, `{"notice": 5}`. Zero means the group is kept for ever, and a group that isn't there
/// follows the bot's own configuration.
///
/// A key that isn't a group name, or a value that isn't a number of minutes, is skipped: nothing
/// but this module writes there, but a hand-edited row must not take the whole setting down with
/// it.
fn parse_cleanup_settings(value: sqlx::types::JsonValue) -> ChatCleanupSettings {
    let sqlx::types::JsonValue::Object(mut entries) = value else {
        tracing::warn!(value = ?value, "the cleanup settings of a chat are not an object");
        return ChatCleanupSettings::default()
    };

    // Taken out first, so that everything left is a message group.
    let inline = entries.remove(INLINE_KEY)
        .and_then(|flag| flag.as_bool()
            .or_else(|| { tracing::warn!(value = ?flag, "the inline cleanup flag is not a boolean"); None }));
    let delays = entries.into_iter()
        .filter_map(|(name, delay)| {
            let group = MessageGroup::from_str(&name)
                .inspect_err(|_| tracing::warn!(group = %name, "an unknown message group is stored for the chat"))
                .ok()?;
            let minutes = delay.as_u64()
                .and_then(|minutes| u32::try_from(minutes).ok())
                .or_else(|| { tracing::warn!(group = %name, value = ?delay, "a cleanup delay is not a number of minutes"); None })?;
            Some((group, DelayMinutes::new(minutes)))
        })
        .collect();
    ChatCleanupSettings::new(delays, inline)
}

impl ChatMigrationOutcome {
    /// Which of the two "the row moved" outcomes applies, given the instance that row held.
    fn of_migrated(instance: Option<&TelegramChatInstanceId>) -> Self {
        instance.map(|_| Self::Migrated).unwrap_or(Self::MigratedUnanchored)
    }
}

/// SearchError is used when Option<T> may be returned theoretically but shouldn't in practice.
#[derive(Debug, derive_more::Error, derive_more::Display)]
pub enum SearchError<KEY> {
    NotFound(#[error(not(source))] KEY),
    Internal(anyhow::Error)
}

impl TryInto<ChatIdPartiality> for Chat {
    type Error = NoChatIdError;

    fn try_into(self) -> Result<ChatIdPartiality, Self::Error> {
        match (self.chat_id, self.chat_instance) {
            (Some(id), Some(instance)) => Ok(ChatIdPartiality::Both(
                ChatIdFull { id, instance },
                ChatIdSource::Database
            )),
            (Some(id), None) => Ok(ChatIdPartiality::Specific(ChatIdKind::ID(id))),
            (None, Some(instance)) => Ok(ChatIdPartiality::Specific(ChatIdKind::Instance(instance))),
            (None, None) => Err(NoChatIdError(self.internal_id))
        }
    }
}

repository!(Chats, with_feature_toggles,
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn get_chat(&self, chat_id: ChatIdKind) -> anyhow::Result<Option<Chat>> {
        sqlx::query_as!(Chat,
            r#"SELECT id AS "internal_id: InternalChatId", chat_id AS "chat_id: TelegramChatId",
                      chat_instance AS "chat_instance: TelegramChatInstanceId", is_unreachable
                FROM Chats WHERE chat_id = $1::bigint OR chat_instance = $1::text"#,
                chat_id.value() as String)
            .fetch_optional(&self.pool)
            .await
            .context("couldn't get the information about the chat")
    }
,
    /// Tells whether a chat is *anchored*: its row holds both the real `chat_id` and the
    /// `chat_instance`, so inline invocations (keyed by `chat_instance`) resolve to the very
    /// same row as command invocations (keyed by `chat_id`).
    ///
    /// Only meaningful for legacy (basic) groups: their `inline_message_id` doesn't encode the
    /// chat, so the pairing can't be recovered later and has to be captured up front by a tap
    /// on an in-chat button (see the `setup` callback).
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn is_anchored(&self, chat_id: &TelegramChatId) -> anyhow::Result<bool> {
        sqlx::query_scalar!(r#"SELECT EXISTS(SELECT 1 FROM Chats
                WHERE chat_id = $1 AND chat_instance IS NOT NULL) AS "exists!""#,
                chat_id as &TelegramChatId)
            .fetch_one(&self.pool)
            .await
            .context("couldn't check whether the chat is anchored")
    }
,
    /// Remembers that the bot couldn't post to this chat, so the regular shrink stops queueing
    /// summaries for it.
    ///
    /// Keyed by the Telegram id, since a chat known only by its `chat_instance` can't be sent to
    /// anyway. Updating no row is fine: the chat may have been merged or migrated away since.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn mark_unreachable(&self, chat_id: &TelegramChatId) -> anyhow::Result<()> {
        sqlx::query!("UPDATE Chats SET is_unreachable = true WHERE chat_id = $1",
                chat_id as &TelegramChatId)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .context("couldn't mark the chat as unreachable")
    }
,
    /// Takes the mark off again, and says whether there was one. Keyed by the Telegram id, so that
    /// the moment Telegram says the bot may post here again can clear it — which is the only signal
    /// that ever means it: time alone never un-kicks a bot.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn clear_unreachable(&self, chat_id: &TelegramChatId) -> anyhow::Result<bool> {
        sqlx::query!("UPDATE Chats SET is_unreachable = false WHERE chat_id = $1 AND is_unreachable",
                chat_id as &TelegramChatId)
            .execute(&self.pool)
            .await
            .map(|result| result.rows_affected() > 0)
            .context("couldn't clear the unreachable mark of the chat")
    }
,
    /// Stores the chat's title and says whether it changed. A chat the bot doesn't know yet is
    /// left alone, and an unchanged title writes nothing.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn set_title(&self, chat_id: &TelegramChatId, title: &ChatTitle) -> anyhow::Result<bool> {
        sqlx::query!("UPDATE Chats SET title = $2 WHERE chat_id = $1 AND title IS DISTINCT FROM $2",
                chat_id as &TelegramChatId, title as &ChatTitle)
            .execute(&self.pool)
            .await
            .map(|result| result.rows_affected() > 0)
            .context("couldn't store the title of the chat")
    }
,
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn get_internal_id(&self, chat_id: &ChatIdKind) -> Result<InternalChatId, SearchError<ChatIdKind>> {
        self.get_chat(chat_id.clone()).await
            .map_err(SearchError::Internal)?
            .map(|chat| chat.internal_id)
            .ok_or(SearchError::NotFound(chat_id.clone()))
    }
,
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn get_chat_language(&self, chat_id: &ChatIdKind) -> anyhow::Result<Option<SupportedLanguage>> {
        sqlx::query_scalar!(
                "SELECT settings->>'language' FROM Chats
                    WHERE chat_id = $1::bigint OR chat_instance = $1::text",
                chat_id.value() as String)
            .fetch_optional(&self.pool)
            .await
            .context("couldn't get the language of the chat")?
            .flatten()
            .and_then(|code| SupportedLanguage::from_str(&code)
                .map_err(|_| tracing::warn!(code = ?code, "an unknown language is stored for the chat"))
                .ok())
            .map(Ok)
            .transpose()
    }
,
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id, lang = ?lang))]
    pub async fn set_chat_language(&self, chat_id: &ChatIdPartiality, lang: Option<SupportedLanguage>) -> anyhow::Result<()> {
        let internal_id = self.upsert_chat(chat_id).await?;
        match lang {
            Some(lang) => sqlx::query!(
                    "UPDATE Chats SET settings = jsonb_set(settings, '{language}', to_jsonb($2::text)) WHERE id = $1",
                    internal_id as InternalChatId, lang as SupportedLanguage)
                .execute(&self.pool)
                .await
                .detailed_context(Details::new("couldn't set the language of the chat")
                    .lang_code(lang))?,
            None => sqlx::query!("UPDATE Chats SET settings = settings - 'language' WHERE id = $1",
                    internal_id as InternalChatId)
                .execute(&self.pool)
                .await
                .context("couldn't clear the language of the chat")?,
        };
        Ok(())
    }
,
    /// The forum topics the chat lets the bot work in. An empty [`AllowedTopics`] means the chat
    /// never restricted anything, which is the default.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn get_allowed_topics(&self, chat_id: &ChatIdKind) -> anyhow::Result<AllowedTopics> {
        let topics = sqlx::query_scalar!(
                "SELECT settings->'topics' FROM Chats
                    WHERE chat_id = $1::bigint OR chat_instance = $1::text",
                chat_id.value() as String)
            .fetch_optional(&self.pool)
            .await
            .context("couldn't get the allowed topics of the chat")?
            .flatten();
        Ok(topics.map(parse_allowed_topics).unwrap_or_default())
    }
,
    /// Lets the bot work in one more topic. The first call on a chat turns the bot from working
    /// everywhere into working in this topic only.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id, topic_id = %topic_id))]
    pub async fn allow_topic(&self, chat_id: &ChatIdPartiality, topic_id: TopicId) -> anyhow::Result<()> {
        let internal_id = self.upsert_chat(chat_id).await?;
        // Merging into the existing object rather than reading it first keeps two admins pressing
        // the buttons at once from overwriting each other.
        sqlx::query!(
                "UPDATE Chats SET settings = jsonb_set(settings, '{topics}',
                    COALESCE(settings->'topics', '{}'::jsonb) || jsonb_build_object($2::text, true))
                    WHERE id = $1",
                internal_id as InternalChatId, topic_id as TopicId)
            .execute(&self.pool)
            .await
            .detailed_context(Details::new("couldn't allow the topic")
                .topic_id(topic_id))?;
        Ok(())
    }
,
    /// Stops the bot from working in a topic. Removing the last one leaves the chat unrestricted
    /// rather than one where the bot works nowhere.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id, topic_id = %topic_id))]
    pub async fn forbid_topic(&self, chat_id: &ChatIdPartiality, topic_id: TopicId) -> anyhow::Result<()> {
        let internal_id = self.upsert_chat(chat_id).await?;
        // The parentheses are load-bearing: `-` binds tighter than `->`, so without them the
        // key would be subtracted from the path instead of from the object it points at.
        sqlx::query!(
                "UPDATE Chats SET settings = CASE
                    WHEN (settings->'topics') - $2::text = '{}'::jsonb THEN settings - 'topics'
                    ELSE jsonb_set(settings, '{topics}', (settings->'topics') - $2::text)
                    END
                    WHERE id = $1 AND settings->'topics' IS NOT NULL",
                internal_id as InternalChatId, topic_id as TopicId)
            .execute(&self.pool)
            .await
            .detailed_context(Details::new("couldn't forbid the topic")
                .topic_id(topic_id))?;
        Ok(())
    }
,
    /// Drops the restriction: the bot works in every topic again.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn allow_all_topics(&self, chat_id: &ChatIdPartiality) -> anyhow::Result<()> {
        let internal_id = self.upsert_chat(chat_id).await?;
        sqlx::query!("UPDATE Chats SET settings = settings - 'topics' WHERE id = $1",
                internal_id as InternalChatId)
            .execute(&self.pool)
            .await
            .context("couldn't allow all the topics of the chat")?;
        Ok(())
    }
,
    /// What the chat decided about the self-destruction of each message group. An empty
    /// [`ChatCleanupSettings`] means it decided nothing and follows the bot's own configuration,
    /// which is the default.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn get_cleanup_settings(&self, chat_id: &ChatIdKind) -> anyhow::Result<ChatCleanupSettings> {
        let settings = sqlx::query_scalar!(
                "SELECT settings->'cleanup' FROM Chats
                    WHERE chat_id = $1::bigint OR chat_instance = $1::text",
                chat_id.value() as String)
            .fetch_optional(&self.pool)
            .await
            .context("couldn't get the cleanup settings of the chat")?
            .flatten();
        Ok(settings.map(parse_cleanup_settings).unwrap_or_default())
    }
,
    /// Writes down how long the chat wants one message group to live, leaving the other three as
    /// they were — including as undecided. Zero minutes means it wants them kept for ever.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id, group = %group, minutes = %minutes))]
    pub async fn set_cleanup_group(
        &self,
        chat_id: &ChatIdPartiality,
        group: MessageGroup,
        minutes: DelayMinutes,
    ) -> anyhow::Result<()> {
        let internal_id = self.upsert_chat(chat_id).await?;
        // Merging into the existing object rather than reading it first keeps two admins pressing
        // the buttons at once from overwriting each other.
        sqlx::query!(
                "UPDATE Chats SET settings = jsonb_set(settings, '{cleanup}',
                    COALESCE(settings->'cleanup', '{}'::jsonb) || jsonb_build_object($2::text, $3::int))
                    WHERE id = $1",
                internal_id as InternalChatId, group.to_string(), minutes as DelayMinutes)
            .execute(&self.pool)
            .await
            .detailed_context(Details::new("couldn't set the cleanup delay of the messages")
                .cleanup_group(group))?;
        Ok(())
    }
,
    /// Writes down whether the chat wants its inline messages shrunk to the placeholder, leaving
    /// the delays of the groups as they are.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id, compress = %compress))]
    pub async fn set_cleanup_inline(&self, chat_id: &ChatIdPartiality, compress: bool) -> anyhow::Result<()> {
        let internal_id = self.upsert_chat(chat_id).await?;
        sqlx::query!(
                "UPDATE Chats SET settings = jsonb_set(settings, '{cleanup}',
                    COALESCE(settings->'cleanup', '{}'::jsonb) || jsonb_build_object('inline', $2::bool))
                    WHERE id = $1",
                internal_id as InternalChatId, compress)
            .execute(&self.pool)
            .await
            .context("couldn't set the inline cleanup of the chat")?;
        Ok(())
    }
,
    /// Drops the chat's choice about one group, leaving the others as they are. Removing the last
    /// one takes the whole key with it, so a chat that follows the bot in everything looks like a
    /// chat that never chose — which is what it has become.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id, group = %group))]
    pub async fn forget_cleanup_group(
        &self,
        chat_id: &ChatIdPartiality,
        group: MessageGroup,
    ) -> anyhow::Result<()> {
        let internal_id = self.upsert_chat(chat_id).await?;
        // The parentheses are load-bearing: `-` binds tighter than `->`, so without them the
        // key would be subtracted from the path instead of from the object it points at.
        sqlx::query!(
                "UPDATE Chats SET settings = CASE
                    WHEN (settings->'cleanup') - $2::text = '{}'::jsonb THEN settings - 'cleanup'
                    ELSE jsonb_set(settings, '{cleanup}', (settings->'cleanup') - $2::text)
                    END
                    WHERE id = $1 AND settings->'cleanup' IS NOT NULL",
                internal_id as InternalChatId, group.to_string())
            .execute(&self.pool)
            .await
            .detailed_context(Details::new("couldn't forget the cleanup delay of the messages")
                .cleanup_group(group))?;
        Ok(())
    }
,
    /// Drops every choice the chat made: it follows the bot's configuration again.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn reset_cleanup(&self, chat_id: &ChatIdPartiality) -> anyhow::Result<()> {
        let internal_id = self.upsert_chat(chat_id).await?;
        sqlx::query!("UPDATE Chats SET settings = settings - 'cleanup' WHERE id = $1",
                internal_id as InternalChatId)
            .execute(&self.pool)
            .await
            .context("couldn't reset the cleanup settings of the chat")?;
        Ok(())
    }
,
    /// Finds the chat's row, creating, completing or merging rows as needed.
    ///
    /// The lookup and the write that follows it would race between two upserts of the same chat,
    /// and the row they race over may not exist yet, so a row lock can't help. An advisory lock
    /// per identifier is taken first instead: an upsert waits for any other one that shares an
    /// identifier with it, then sees what that one committed.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = %chat_id))]
    pub async fn upsert_chat(&self, chat_id: &ChatIdPartiality) -> anyhow::Result<InternalChatId> {
        let (id, instance) = match chat_id {
            ChatIdPartiality::Both(full, _) if self.features.chats_merging => (Some(full.id), Some(&full.instance)),
            ChatIdPartiality::Both(full, ChatIdSource::Database) => (Some(full.id), None),
            ChatIdPartiality::Both(full, ChatIdSource::InlineQuery) => (None, Some(&full.instance)),
            ChatIdPartiality::Specific(ChatIdKind::ID(id)) => (Some(*id), None),
            ChatIdPartiality::Specific(ChatIdKind::Instance(instance)) => (None, Some(instance)),
        };
        let handled_in_chat = matches!(chat_id,
            ChatIdPartiality::Both(_, ChatIdSource::Database) | ChatIdPartiality::Specific(ChatIdKind::ID(_)));
        let mut tx = self.pool.begin().await?;
        Self::lock_identifiers(&mut tx, id, instance).await?;
        let chats = sqlx::query_as!(Chat,
            r#"SELECT id AS "internal_id: InternalChatId", chat_id AS "chat_id: TelegramChatId",
                      chat_instance AS "chat_instance: TelegramChatInstanceId", is_unreachable
                FROM Chats WHERE chat_id = $1 OR chat_instance = $2"#,
                id as Option<TelegramChatId>, instance as Option<&TelegramChatInstanceId>)
            .fetch_all(&mut *tx)
            .await
            .context("couldn't find the chat")?;
        let was_unreachable = chats.iter().any(|chat| chat.is_unreachable);
        let internal_id = match chats.len() {
            1 if chats[0].chat_id == id && chats[0].chat_instance.as_ref() == instance => Ok(chats[0].internal_id),
            1 => Self::update_chat(&mut tx, chats[0].internal_id, id, instance).await,
            0 => Self::create_chat(&mut tx, id, instance).await,
            2 => Self::merge_chats(&mut tx, [&chats[0], &chats[1]]).await,
            x => return Err(Details::new("unexpected count of chats")
                .count(Count::<Chat>::new(u64::try_from(x)?)).into()),
        }?;
        if handled_in_chat && was_unreachable {
            Self::mark_reachable(&mut tx, internal_id).await?;
        }
        tx.commit().await?;
        Ok(internal_id)
    }
,
    /// Takes the transaction's advisory locks on the chat's identifiers. The id always goes before
    /// the instance, so two upserts holding one each can't wait on each other. The prefixes keep an
    /// id and an instance spelled alike apart; a collision of the hashes only costs a wait.
    #[autometrics]
    #[tracing::instrument(skip_all)]
    async fn lock_identifiers(
        tx: &mut Transaction<'_, Postgres>,
        chat_id: Option<TelegramChatId>,
        chat_instance: Option<&TelegramChatInstanceId>,
    ) -> anyhow::Result<()> {
        if let Some(chat_id) = chat_id {
            sqlx::query!("SELECT pg_advisory_xact_lock(hashtextextended('chat_id:' || $1::bigint, 0))",
                    chat_id as TelegramChatId)
                .execute(&mut **tx)
                .await
                .context("couldn't lock the id of the chat")?;
        }
        if let Some(chat_instance) = chat_instance {
            sqlx::query!("SELECT pg_advisory_xact_lock(hashtextextended('chat_instance:' || $1::text, 0))",
                    chat_instance as &TelegramChatInstanceId)
                .execute(&mut **tx)
                .await
                .context("couldn't lock the instance of the chat")?;
        }
        Ok(())
    }
,
    /// Undoes [`Self::mark_unreachable`]. Runs inside the caller's transaction, so it can't clear
    /// the flag for a chat whose upsert then rolls back.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(internal_chat_id = %internal_id))]
    async fn mark_reachable(tx: &mut Transaction<'_, Postgres>, internal_id: InternalChatId) -> anyhow::Result<()> {
        tracing::info!("the chat is reachable again");
        sqlx::query!("UPDATE Chats SET is_unreachable = false WHERE id = $1", internal_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .map(|_| ())
            .context("couldn't mark the chat as reachable")
    }
,
    /// Repoints a chat's row from its old (basic group) id to the new supergroup one after
    /// Telegram migrated the group.
    ///
    /// The row keeps its internal id, so everything referencing the chat — dicks, loans, battle
    /// stats, announcements — follows along untouched; only the external id changes.
    ///
    /// Telegram announces a migration in both chats at once, and the dispatcher hands updates of
    /// different chats to different workers, so the two calls genuinely race. `FOR UPDATE` is what
    /// serializes them: the loser blocks on the locked row, then re-evaluates its `WHERE` against
    /// the committed version and finds the chat no longer known by its old id. That looks exactly
    /// like a chat we never knew, which is why the outcome is decided by looking under the new id
    /// as well — the loser of the race has to report success, not loss.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(old = %old, new = %new))]
    pub async fn migrate_chat_id(
        &self,
        old: &TelegramChatId,
        new: &TelegramChatId,
    ) -> anyhow::Result<ChatMigrationOutcome> {
        let mut tx = self.pool.begin().await?;
        let old_chat = sqlx::query!(
            r#"SELECT id AS "id: InternalChatId", chat_instance AS "chat_instance: TelegramChatInstanceId"
                FROM Chats WHERE chat_id = $1 FOR UPDATE"#, old as &TelegramChatId)
            .fetch_optional(&mut *tx)
            .await
            .detailed_context(Details::new("couldn't look up the chat to migrate from")
                .old_chat_id(*old))?;
        let (old_internal_id, old_instance) = match old_chat {
            Some(chat) => (chat.id, chat.chat_instance),
            // Nothing under the old id can mean two very different things, and only one of them is
            // a loss: the row may be gone from there simply because the other announcement of this
            // same migration already repointed it. Its presence under the new id tells them apart.
            None => {
                // The repointed row still holds whatever instance it had before, so the loser of
                // the race reads the same answer the winner reported.
                let migrated = sqlx::query_scalar!(
                    r#"SELECT chat_instance AS "chat_instance: TelegramChatInstanceId"
                        FROM Chats WHERE chat_id = $1"#, new as &TelegramChatId)
                    .fetch_optional(&mut *tx)
                    .await
                    .detailed_context(Details::new("couldn't check whether the chat had already been migrated")
                        .new_chat_id(*new))?;
                return Ok(match migrated {
                    Some(instance) => {
                        tracing::debug!("the migrated chat had already been repointed");
                        ChatMigrationOutcome::of_migrated(instance.as_ref())
                    }
                    None => ChatMigrationOutcome::Untraceable
                })
            }
        };
        let new_internal_id = sqlx::query_scalar!(
            r#"SELECT id AS "id: InternalChatId" FROM Chats WHERE chat_id = $1"#, new as &TelegramChatId)
            .fetch_optional(&mut *tx)
            .await
            .detailed_context(Details::new("couldn't look up the chat to migrate to")
                .new_chat_id(*new))?;

        let outcome = match new_internal_id {
            // Telegram assigns a brand-new id to the supergroup, so this is the only case that
            // normally happens, and exactly one of the two announcements gets here — whichever
            // takes the lock first. The other one returns early above.
            None => {
                sqlx::query!("UPDATE Chats SET chat_id = $2 WHERE id = $1",
                        old_internal_id as InternalChatId, new as &TelegramChatId)
                    .execute(&mut *tx)
                    .await
                    .map_err(Into::into)
                    .and_then(ensure_only_one_row_updated)
                    .detailed_context(Details::new("couldn't migrate the chat")
                        .internal_chat_id(old_internal_id)
                        .old_chat_id(*old)
                        .new_chat_id(*new))?;
                Self::journal_migration(&mut tx, old_internal_id, old, old_instance.as_ref(), new).await?;
                tracing::info!(internal_id = %old_internal_id, "migrated the chat");
                ChatMigrationOutcome::of_migrated(old_instance.as_ref())
            }
            Some(id) if id == old_internal_id => {
                tracing::debug!(internal_id = %old_internal_id, "the chat has already been migrated");
                ChatMigrationOutcome::of_migrated(old_instance.as_ref())
            }
            // Two rows for what is one and the same chat. Folding them together would mean moving
            // dicks, loans and stats across rows, some of which sit behind triggers that forbid
            // updates outright — too destructive to attempt blindly for a case Telegram shouldn't
            // produce. Left for manual resolution instead.
            Some(id) => {
                tracing::error!(internal_id = %old_internal_id, conflicting_internal_id = %id,
                    "couldn't migrate the chat: the new id is already taken by another chat, the two rows have to be merged manually");
                ChatMigrationOutcome::Conflict
            }
        };
        tx.commit().await?;
        Ok(outcome)
    }
,
    /// Puts the migration on record — the supergroup's own `chat_instance` isn't part of it, since
    /// a service message never carries one and it would have to be collected from some later
    /// callback, at the cost of a write on every upsert forever.
    ///
    /// `old_chat_instance` is whatever the row held, which is `NULL` for a chat that was never
    /// anchored. A chat migrates once, so an existing record means the journal is being written
    /// twice for one event and the first one stands.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(internal_chat_id = %internal_id, old = %old, new = %new))]
    async fn journal_migration(
        tx: &mut Transaction<'_, Postgres>,
        internal_id: InternalChatId,
        old: &TelegramChatId,
        old_instance: Option<&TelegramChatInstanceId>,
        new: &TelegramChatId,
    ) -> anyhow::Result<()> {
        sqlx::query!(
            "INSERT INTO Chat_Migrations (internal_id, old_chat_id, old_chat_instance, new_chat_id)
                    VALUES ($1, $2, $3, $4)
                    ON CONFLICT (internal_id) DO NOTHING",
                internal_id as InternalChatId, old as &TelegramChatId,
                old_instance as Option<&TelegramChatInstanceId>, new as &TelegramChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't journal the migration of the chat")
                .internal_chat_id(internal_id)
                .old_chat_id(*old)
                .new_chat_id(*new))?;
        Ok(())
    }
,
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_id = ?chat_id, chat_instance = ?chat_instance))]
    async fn create_chat(
        tx: &mut Transaction<'_, Postgres>,
        chat_id: Option<TelegramChatId>,
        chat_instance: Option<&TelegramChatInstanceId>,
    ) -> anyhow::Result<InternalChatId> {
        tracing::info!("creating a chat");
        sqlx::query_scalar!(
            r#"INSERT INTO Chats (chat_id, chat_instance) VALUES ($1, $2) RETURNING id AS "id: InternalChatId""#,
                chat_id as Option<TelegramChatId>, chat_instance as Option<&TelegramChatInstanceId>)
            .fetch_one(&mut **tx)
            .await
            .context("couldn't create the chat")
    }
,
    #[autometrics]
    #[tracing::instrument(skip_all, fields(internal_chat_id = %internal_id, chat_id = ?chat_id, chat_instance = ?chat_instance))]
    async fn update_chat(
        tx: &mut Transaction<'_, Postgres>,
        internal_id: InternalChatId,
        chat_id: Option<TelegramChatId>,
        chat_instance: Option<&TelegramChatInstanceId>,
    ) -> anyhow::Result<InternalChatId> {
        tracing::debug!("updating the chat");
        sqlx::query!("UPDATE Chats SET chat_id = coalesce($2, chat_id), chat_instance = coalesce($3, chat_instance) WHERE id = $1",
            internal_id as InternalChatId,
            chat_id as Option<TelegramChatId>,
            chat_instance as Option<&TelegramChatInstanceId>
        )
            .execute(&mut **tx)
            .await
            .map(|_| internal_id)
            .context("couldn't update the ids of the chat")
    }
,
    /// Carries everything that references the chat being merged away over to the surviving row.
    ///
    /// `Loans`, `Announcements`, `Dick_of_Day` and `Stale_Dick_Shrinks` reference `Chats(id)`
    /// without `ON DELETE`, so leaving their rows behind doesn't just orphan them — it makes the
    /// whole merge fail on a foreign key violation. `Battle_Stats` cascades instead, which
    /// silently throws the statistics away.
    /// Every step reports how many rows it carried over, purely for the log line. They all write
    /// through the same transaction, so they run one after another rather than concurrently.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(main_id = %main_id, deleted_id = %deleted_id))]
    async fn move_dependent_rows(
        tx: &mut Transaction<'_, Postgres>,
        main_id: InternalChatId,
        deleted_id: InternalChatId,
    ) -> anyhow::Result<()> {
        let loans = Self::move_loans(tx, main_id, deleted_id).await?;
        let battle_stats = Self::move_battle_stats(tx, main_id, deleted_id).await?;
        let announcements = Self::move_announcements(tx, main_id, deleted_id).await?;
        let imports = Self::move_imports(tx, main_id, deleted_id).await?;
        let dod = Self::move_dicks_of_the_day(tx, main_id, deleted_id).await?;
        let shrinks = Self::move_shrinks(tx, main_id, deleted_id).await?;
        let perk_states = Self::move_perk_states(tx, main_id, deleted_id).await?;
        let player_settings = Self::move_player_settings(tx, main_id, deleted_id).await?;
        let migrations = Self::move_chat_migrations(tx, main_id, deleted_id).await?;

        tracing::info!(loans, battle_stats, announcements, imports, dod, shrinks, perk_states, player_settings,
            migrations, "moved the rows of the deleted chat to the main one");
        Ok(())
    }
,
    /// Nothing constrains `(uid, chat_id)` here, so the loans can just be repointed.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(main_id = %main_id, deleted_id = %deleted_id))]
    async fn move_loans(
        tx: &mut Transaction<'_, Postgres>,
        main_id: InternalChatId,
        deleted_id: InternalChatId,
    ) -> anyhow::Result<u64> {
        sqlx::query!("UPDATE Loans SET chat_id = $1 WHERE chat_id = $2",
                main_id as InternalChatId, deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .map(|res| res.rows_affected())
            .detailed_context(Details::new("couldn't move loans of the merged chat")
                .internal_chat_id(main_id)
                .merged_chat_id(deleted_id))
    }
,
    /// `(uid, chat_id)` is a primary key, so a user present in both chats needs their counters
    /// folded together instead of one row simply landing on top of the other.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(main_id = %main_id, deleted_id = %deleted_id))]
    async fn move_battle_stats(
        tx: &mut Transaction<'_, Postgres>,
        main_id: InternalChatId,
        deleted_id: InternalChatId,
    ) -> anyhow::Result<u64> {
        let moved = sqlx::query!(
            "INSERT INTO Battle_Stats (uid, chat_id, battles_total, battles_won, win_streak_current, win_streak_max, acquired_length, lost_length)
                    SELECT uid, $1, battles_total, battles_won, win_streak_current, win_streak_max, acquired_length, lost_length
                        FROM Battle_Stats WHERE chat_id = $2
                    ON CONFLICT (uid, chat_id) DO UPDATE SET
                        battles_total = Battle_Stats.battles_total + EXCLUDED.battles_total,
                        battles_won = Battle_Stats.battles_won + EXCLUDED.battles_won,
                        win_streak_max = GREATEST(Battle_Stats.win_streak_max, EXCLUDED.win_streak_max),
                        acquired_length = Battle_Stats.acquired_length + EXCLUDED.acquired_length,
                        lost_length = Battle_Stats.lost_length + EXCLUDED.lost_length",
                main_id as InternalChatId, deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't move battle stats of the merged chat")
                .internal_chat_id(main_id)
                .merged_chat_id(deleted_id))?
            .rows_affected();
        sqlx::query!("DELETE FROM Battle_Stats WHERE chat_id = $1", deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't delete battle stats of the merged chat")
                .merged_chat_id(deleted_id))?;
        Ok(moved)
    }
,
    /// Keyed by `(chat_id, language)`; the shown counters add up when both chats saw the same
    /// announcement.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(main_id = %main_id, deleted_id = %deleted_id))]
    async fn move_announcements(
        tx: &mut Transaction<'_, Postgres>,
        main_id: InternalChatId,
        deleted_id: InternalChatId,
    ) -> anyhow::Result<u64> {
        let moved = sqlx::query!(
            "INSERT INTO Announcements (chat_id, language, hash, times_shown)
                    SELECT $1, language, hash, times_shown FROM Announcements WHERE chat_id = $2
                    ON CONFLICT (chat_id, language) DO UPDATE SET
                        times_shown = Announcements.times_shown + EXCLUDED.times_shown",
                main_id as InternalChatId, deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't move announcements of the merged chat")
                .internal_chat_id(main_id)
                .merged_chat_id(deleted_id))?
            .rows_affected();
        sqlx::query!("DELETE FROM Announcements WHERE chat_id = $1", deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't delete announcements of the merged chat")
                .merged_chat_id(deleted_id))?;
        Ok(moved)
    }
,
    /// Keyed by `(chat_id, uid)`; an import already done in the main chat wins, so that a merge
    /// can't be used to import a second time.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(main_id = %main_id, deleted_id = %deleted_id))]
    async fn move_imports(
        tx: &mut Transaction<'_, Postgres>,
        main_id: InternalChatId,
        deleted_id: InternalChatId,
    ) -> anyhow::Result<u64> {
        let moved = sqlx::query!(
            "INSERT INTO Imports (chat_id, uid, original_length)
                    SELECT $1, uid, original_length FROM Imports WHERE chat_id = $2
                    ON CONFLICT (chat_id, uid) DO NOTHING",
                main_id as InternalChatId, deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't move imports of the merged chat")
                .internal_chat_id(main_id)
                .merged_chat_id(deleted_id))?
            .rows_affected();
        sqlx::query!("DELETE FROM Imports WHERE chat_id = $1", deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't delete imports of the merged chat")
                .merged_chat_id(deleted_id))?;
        Ok(moved)
    }
,
    /// An append-only history keyed by `(chat_id, created_at)`, where a day both chats crowned a
    /// winner keeps the main one's.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(main_id = %main_id, deleted_id = %deleted_id))]
    async fn move_dicks_of_the_day(
        tx: &mut Transaction<'_, Postgres>,
        main_id: InternalChatId,
        deleted_id: InternalChatId,
    ) -> anyhow::Result<u64> {
        let moved = sqlx::query!(
            "INSERT INTO Dick_of_Day (chat_id, winner_uid, created_at)
                    SELECT $1, winner_uid, created_at FROM Dick_of_Day WHERE chat_id = $2
                    ON CONFLICT (chat_id, created_at) DO NOTHING",
                main_id as InternalChatId, deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't move the dicks of the day of the merged chat")
                .internal_chat_id(main_id)
                .merged_chat_id(deleted_id))?
            .rows_affected();
        sqlx::query!("DELETE FROM Dick_of_Day WHERE chat_id = $1", deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't delete the dicks of the day of the merged chat")
                .merged_chat_id(deleted_id))?;
        Ok(moved)
    }
,
    /// An append-only history keyed by `(chat_id, uid, created_at)`. The same user really did
    /// shrink twice that day when both chats recorded it, so the lengths add up.
    ///
    /// The table forbids updates outright, and `ON CONFLICT DO UPDATE` fires `BEFORE UPDATE`
    /// triggers, so summing is only possible with the trigger muted — see
    /// [`Self::move_dicks_of_the_day`] for what that costs.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(main_id = %main_id, deleted_id = %deleted_id))]
    async fn move_shrinks(
        tx: &mut Transaction<'_, Postgres>,
        main_id: InternalChatId,
        deleted_id: InternalChatId,
    ) -> anyhow::Result<u64> {
        sqlx::query!("ALTER TABLE Stale_Dick_Shrinks DISABLE TRIGGER trg_forbid_stale_dick_shrinks_updates")
            .execute(&mut **tx)
            .await
            .context("couldn't mute the update trigger of Stale_Dick_Shrinks")?;
        let moved = sqlx::query!(
            "INSERT INTO Stale_Dick_Shrinks (chat_id, uid, lost_length, created_at)
                    SELECT $1, uid, lost_length, created_at FROM Stale_Dick_Shrinks WHERE chat_id = $2
                    ON CONFLICT (chat_id, uid, created_at) DO UPDATE SET
                        lost_length = Stale_Dick_Shrinks.lost_length + EXCLUDED.lost_length",
                main_id as InternalChatId, deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't move shrinks of the merged chat")
                .internal_chat_id(main_id)
                .merged_chat_id(deleted_id))?
            .rows_affected();
        sqlx::query!("ALTER TABLE Stale_Dick_Shrinks ENABLE TRIGGER trg_forbid_stale_dick_shrinks_updates")
            .execute(&mut **tx)
            .await
            .context("couldn't restore the update trigger of Stale_Dick_Shrinks")?;
        sqlx::query!("DELETE FROM Stale_Dick_Shrinks WHERE chat_id = $1", deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't delete shrinks of the merged chat")
                .merged_chat_id(deleted_id))?;
        Ok(moved)
    }
,
    /// A state means whatever its perk decided it means, so two of them can't be folded together
    /// here. The main chat's state wins and the other is dropped, the same choice the dicks make
    /// with their `updated_at`.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(main_id = %main_id, deleted_id = %deleted_id))]
    async fn move_perk_states(
        tx: &mut Transaction<'_, Postgres>,
        main_id: InternalChatId,
        deleted_id: InternalChatId,
    ) -> anyhow::Result<u64> {
        let moved = sqlx::query!(
            "INSERT INTO Perk_States (chat_id, uid, perk_id, state)
                    SELECT $1, uid, perk_id, state FROM Perk_States WHERE chat_id = $2
                    ON CONFLICT (chat_id, uid, perk_id) DO NOTHING",
                main_id as InternalChatId, deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't move the perk states of the merged chat")
                .internal_chat_id(main_id)
                .merged_chat_id(deleted_id))?
            .rows_affected();
        sqlx::query!("DELETE FROM Perk_States WHERE chat_id = $1", deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't delete the perk states of the merged chat")
                .merged_chat_id(deleted_id))?;
        Ok(moved)
    }
,
    /// The main chat's settings win, key by key, over the ones the deleted chat held.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(main_id = %main_id, deleted_id = %deleted_id))]
    async fn move_player_settings(
        tx: &mut Transaction<'_, Postgres>,
        main_id: InternalChatId,
        deleted_id: InternalChatId,
    ) -> anyhow::Result<u64> {
        let moved = sqlx::query!(
            "INSERT INTO Player_Settings (chat_id, uid, settings)
                    SELECT $1, uid, settings FROM Player_Settings WHERE chat_id = $2
                    ON CONFLICT (chat_id, uid) DO UPDATE SET settings = EXCLUDED.settings || Player_Settings.settings",
                main_id as InternalChatId, deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't move the player settings of the merged chat")
                .internal_chat_id(main_id)
                .merged_chat_id(deleted_id))?
            .rows_affected();
        sqlx::query!("DELETE FROM Player_Settings WHERE chat_id = $1", deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't delete the player settings of the merged chat")
                .merged_chat_id(deleted_id))?;
        Ok(moved)
    }
,
    /// Keyed by `internal_id`, so there is at most one record per row and the surviving chat's own
    /// wins. In practice the row being merged away is the one known only by its instance, and a
    /// migration is only ever journaled for a row known by its `chat_id` — but the journal points
    /// at `Chats(id)` without an `ON DELETE`, so it has to be carried over rather than assumed
    /// absent.
    #[autometrics]
    #[tracing::instrument(skip_all, fields(main_id = %main_id, deleted_id = %deleted_id))]
    async fn move_chat_migrations(
        tx: &mut Transaction<'_, Postgres>,
        main_id: InternalChatId,
        deleted_id: InternalChatId,
    ) -> anyhow::Result<u64> {
        let moved = sqlx::query!(
            "INSERT INTO Chat_Migrations (internal_id, old_chat_id, old_chat_instance, new_chat_id, migrated_at)
                    SELECT $1, old_chat_id, old_chat_instance, new_chat_id, migrated_at
                        FROM Chat_Migrations WHERE internal_id = $2
                    ON CONFLICT (internal_id) DO NOTHING",
                main_id as InternalChatId, deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't move the migration journal of the merged chat")
                .internal_chat_id(main_id)
                .merged_chat_id(deleted_id))?
            .rows_affected();
        sqlx::query!("DELETE FROM Chat_Migrations WHERE internal_id = $1", deleted_id as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't delete the migration journal of the merged chat")
                .merged_chat_id(deleted_id))?;
        Ok(moved)
    }
,
    #[autometrics]
    #[tracing::instrument(skip_all, fields(chat_a = %chats[0].internal_id, chat_b = %chats[1].internal_id))]
    async fn merge_chats(tx: &mut Transaction<'_, Postgres>, chats: [&Chat; 2]) -> anyhow::Result<InternalChatId> {
        let state = merge_chat_objects(&chats)
            .context("couldn't merge the chats")?;
        // Moving the dicks over rather than summing into the surviving rows: a user who only ever
        // played through inline mode has no row in the surviving chat at all, and updating in
        // place would skip them, leaving their length to be deleted below.
        let updated_dicks = sqlx::query!(
            "INSERT INTO Dicks (uid, chat_id, length, bonus_attempts, updated_at)
                    SELECT uid, $1, length, bonus_attempts, updated_at FROM Dicks WHERE chat_id = $2
                    ON CONFLICT (chat_id, uid) DO UPDATE SET
                        length = Dicks.length + EXCLUDED.length,
                        bonus_attempts = Dicks.bonus_attempts + EXCLUDED.bonus_attempts,
                        updated_at = GREATEST(Dicks.updated_at, EXCLUDED.updated_at)",
                state.main.internal_id as InternalChatId, state.deleted.0 as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't move the dicks of the merged chat")
                .internal_chat_id(state.main.internal_id)
                .merged_chat_id(state.deleted.0))?
            .rows_affected();
        let deleted_dicks = sqlx::query!("DELETE FROM Dicks WHERE chat_id = $1",
                state.deleted.0 as InternalChatId)
            .execute(&mut **tx)
            .await
            .detailed_context(Details::new("couldn't delete the dicks of the merged chat")
                .merged_chat_id(state.deleted.0))?
            .rows_affected();
        tracing::info!(updated_dicks, deleted_dicks, "merging the chats");
        Self::move_dependent_rows(tx, state.main.internal_id, state.deleted.0).await?;

        sqlx::query!("DELETE FROM Chats WHERE id = $1 AND chat_instance = $2",
                state.deleted.0 as InternalChatId, state.deleted.1 as &TelegramChatInstanceId)
            .execute(&mut **tx)
            .await
            .map_err(Into::into)
            .and_then(ensure_only_one_row_updated)
            .detailed_context(Details::new("couldn't delete the merged chat")
                .merged_chat_id(state.deleted.0)
                .merged_chat_instance(state.deleted.1))?;
        sqlx::query!("UPDATE Chats SET chat_instance = $3 WHERE id = $1 AND chat_id = $2",
            state.main.internal_id as InternalChatId,
            state.main.chat_id as TelegramChatId,
            state.main.chat_instance as &TelegramChatInstanceId
        )
            .execute(&mut **tx)
            .await
            .map_err(Into::into)
            .and_then(ensure_only_one_row_updated)
            .detailed_context(Details::new("couldn't give the merged chat's instance to the main one")
                .internal_chat_id(state.main.internal_id)
                .merged_chat_instance(state.main.chat_instance))?;
        Ok(state.main.internal_id)
    }
);

struct MergedChat<'a> {
    internal_id: InternalChatId,
    chat_id: TelegramChatId,
    chat_instance: &'a TelegramChatInstanceId
}

struct MergedChatState<'a> {
    main: MergedChat<'a>,
    deleted: (InternalChatId, &'a TelegramChatInstanceId)
}

error!(MergeChatsError);

fn merge_chat_objects<'a>(chats: &'a [&Chat; 2]) -> Result<MergedChatState<'a>, MergeChatsError> {
    let chat_ids: Vec<(InternalChatId, TelegramChatId)> = chats.iter()
        .filter_map(|c| c.chat_id.map(|id| (c.internal_id, id)))
        .collect();
    let chat_instances: Vec<(InternalChatId, &'a TelegramChatInstanceId)> = chats.iter()
        .filter_map(|c| c.chat_instance.as_ref().map(|inst| (c.internal_id, inst)))
        .collect();

    if chat_ids.len() != 1 || chat_instances.len() != 1 {
        Err(MergeChatsError::message("both chats contain the same identifiers"))
    } else if chat_ids[0].0 == chat_instances[0].0 {
        Err(MergeChatsError::message("both chats have the same internal id"))
    } else {
        Ok(MergedChatState::<'a> {
            main: MergedChat {
                internal_id: chat_ids[0].0,
                chat_id: chat_ids[0].1,
                chat_instance: chat_instances[0].1,
            },
            deleted: (chat_instances[0].0, chat_instances[0].1)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Chat, merge_chat_objects};
    use crate::domain::primitives::chat::{InternalChatId, TelegramChatId, TelegramChatInstanceId};

    fn chat(internal_id: u64, chat_id: Option<i64>, chat_instance: Option<&str>) -> Chat {
        Chat {
            internal_id: InternalChatId::new(internal_id),
            chat_id: chat_id.map(TelegramChatId::new),
            chat_instance: chat_instance.map(|instance| TelegramChatInstanceId::new(instance.to_owned())),
            is_unreachable: false,
        }
    }

    #[test]
    fn merge_valid_chats() {
        let id = 123;
        let inst = "one".to_owned();
        let chat1 = chat(1, Some(id), None);
        let chat2 = chat(2, None, Some(&inst));
        let chats = [&chat1, &chat2];
        let res = merge_chat_objects(&chats)
            .expect("merge_chat_objects failed");

        assert_eq!(res.main.internal_id, InternalChatId::new(1));
        assert_eq!(res.main.chat_id, TelegramChatId::new(id));
        assert_eq!(res.main.chat_instance, &TelegramChatInstanceId::new(inst.clone()));
        assert_eq!(res.deleted.0, InternalChatId::new(2));
        assert_eq!(res.deleted.1, &TelegramChatInstanceId::new(inst));
    }

    #[test]
    fn merge_both_filled_chats() {
        let chat1 = chat(1, Some(123), Some("one"));
        let chat2 = chat(2, Some(123), Some("one"));
        let chats = [&chat1, &chat2];
        let res = merge_chat_objects(&chats);

        assert!(res.is_err())
    }

    #[test]
    fn merge_chats_with_same_id() {
        let chat1 = chat(1, Some(123), None);
        let chat2 = chat(1, None, Some("one"));
        let chats = [&chat1, &chat2];
        let res = merge_chat_objects(&chats);

        assert!(res.is_err())
    }
}
