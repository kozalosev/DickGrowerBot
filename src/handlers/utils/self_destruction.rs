#[cfg(test)]
#[path = "tests/self_destruction.rs"]
mod tests;

use std::time::Duration;
use chrono::{DateTime, Utc};
use teloxide::prelude::Requester;
use teloxide::types::{CallbackQuery, ChatId, Message, MessageId, UserId as TeloxideUserId};
use crate::config::{InlineRemoval, MessageGroup, SelfDestructionConfig, ThrottledBot, MAX_DELAY};
use crate::errors::flat::flat;
use crate::handlers::rights;
use crate::handlers::utils::try_resolve_chat_id;
use crate::domain::primitives::{CharCount, LanguageCode};
use crate::domain::objects::ChatCleanupSettings;
use crate::domain::primitives::chat::{ChatIdKind, InlineMessageId, TelegramChatId, TelegramMessageId};
use crate::cache::Cache;
use crate::cleanup::CleanupPolicy;
use crate::repo::{DeletionState, DeletionTarget, Keeping, MessageKind, NewDeletion, ScheduledDeletions};
use crate::instrumentation::span;

/// Estimated time needed to read `char_count` visible characters at `cpm` characters per
/// minute. Returns zero when `cpm` is zero (reading-time adjustment disabled).
fn reading_time(char_count: CharCount, cpm: u64) -> Duration {
    if cpm == 0 {
        return Duration::ZERO
    }
    Duration::from_secs(u64::from(char_count.value()) * 60 / cpm)
}

/// Writes down the messages that are to disappear on their own (see [`MessageGroup`]) and hands
/// them to the worker in `scheduler::deletions`, which comes back for them when their time is up.
///
/// Everything goes through the database, short-lived groups included, so a restart between an
/// answer and its deletion loses nothing. Scheduling costs one insert on the answering path; the
/// deletions themselves happen elsewhere.
#[derive(Clone)]
pub struct SelfDestructionService {
    config: SelfDestructionConfig,
    deletions: ScheduledDeletions,
    cleanup: CleanupPolicy,
    cache: Cache,
    bot_id: TeloxideUserId,
    /// How long what the cache learns about the bot's rights here stays worth believing.
    bot_admin_ttl: Duration,
}

/// Whether a message may be turned to another page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageTurn {
    Allowed,
    /// The message already carries the warning and is about to go.
    TooLate,
}

impl PageTurn {
    fn of(state: Option<DeletionState>) -> Self {
        match state {
            Some(DeletionState::Warned) => Self::TooLate,
            _ => Self::Allowed,
        }
    }
}

impl SelfDestructionService {
    pub fn new(
        config: SelfDestructionConfig,
        deletions: ScheduledDeletions,
        cleanup: CleanupPolicy,
        cache: Cache,
        bot_id: TeloxideUserId,
        bot_admin_ttl: Duration,
    ) -> Self {
        Self { config, deletions, cleanup, cache, bot_id, bot_admin_ttl }
    }

    /// Schedules the answer `sent` and, when the configuration and the bot's rights allow it, the
    /// `command` that caused it. Does nothing if the group is permanent (zero delay) or the chat is
    /// private — 1:1 chats aren't noisy, so we never clean them up. The delay is the larger of the
    /// group's configured base delay and the time needed to read the answer, so long messages
    /// linger long enough.
    ///
    /// A failure to write the rows is logged and swallowed: the answer has already been sent, and
    /// a message that outlives its welcome is a far smaller problem than a command that fails.
    #[span(skip_all, fields(group = %group, chat_id = %sent.chat.id, message_id = %sent.id))]
    pub async fn schedule(
        &self,
        bot: &ThrottledBot,
        command: &Message,
        sent: &Message,
        group: MessageGroup,
        lang_code: &LanguageCode,
    ) {
        let Some(base_delay) = self.chat_delay(sent, group).await else {
            return
        };
        let delay = self.stretched(base_delay, CharCount::of(sent.text().unwrap_or_default()));

        let with_command = self.config.deletes_commands()
            && self.may_delete_commands(bot, sent.chat.id).await;
        if self.config.requires_command() && !with_command {
            tracing::debug!("the answer is kept because its command can't be deleted");
            return
        }

        let fire_after = Utc::now() + delay;
        let mut rows = vec![NewDeletion {
            target: target_of(sent),
            kind: MessageKind::Reply,
            group,
            lang_code: lang_code.clone(),
            fire_after,
        }];
        if with_command {
            // The command outlives the answer by the grace period so that both disappear at once:
            // it can't be edited into the warning the answer shows meanwhile.
            rows.push(NewDeletion {
                target: target_of(command),
                kind: MessageKind::Command,
                group,
                lang_code: lang_code.clone(),
                fire_after: fire_after + self.config.warning,
            });
        }

        tracing::debug!(delay = ?delay, with_command = %with_command, "scheduling the self-destruction of a message");
        self.deletions.schedule(&rows).await
            .unwrap_or_else(|e| tracing::error!(error = flat!(e), "couldn't schedule the self-destruction"));
    }

    /// Schedules a command that is answered with no message of its own, when the bot may delete it.
    /// Nothing is left to read, so the group's delay is all it gets.
    #[span(skip_all, fields(group = %group, chat_id = %command.chat.id, message_id = %command.id))]
    pub async fn schedule_command(
        &self,
        bot: &ThrottledBot,
        command: &Message,
        group: MessageGroup,
        lang_code: &LanguageCode,
    ) {
        let Some(delay) = self.chat_delay(command, group).await else {
            return
        };
        if !self.config.deletes_commands() || !self.may_delete_commands(bot, command.chat.id).await {
            return
        }
        let row = NewDeletion {
            target: target_of(command),
            kind: MessageKind::Command,
            group,
            lang_code: lang_code.clone(),
            fire_after: Utc::now() + delay,
        };
        tracing::debug!(delay = ?delay, "scheduling the self-destruction of a command");
        self.deletions.schedule(&[row]).await
            .unwrap_or_else(|e| tracing::error!(error = flat!(e), "couldn't schedule the self-destruction"));
    }

    /// Calls off the self-destruction of one of the bot's own messages, unless it has already been
    /// warned.
    pub async fn keep(&self, message: &Message) -> anyhow::Result<Keeping> {
        self.deletions.keep(message.chat.id.into(), message.id.into()).await
    }

    /// Schedules an inline message to self-destruct on the terms of the chat it went to.
    ///
    /// In a supergroup the `inline_message_id` names the chat and the message, so a bot that may
    /// delete messages there deletes it on the ordinary delays. Anywhere else it can only be
    /// replaced with the placeholder, which the chat keeps for good, so the chat's say in whether
    /// inline messages are touched at all applies, and a chat that said nothing follows the
    /// operator's list rather than its own delays.
    ///
    /// `chat` is `None` where the update doesn't name one: a legacy group without an anchor, or a
    /// chosen result whose `inline_message_id` encodes no chat. Then the bot's own settings apply.
    #[span(skip_all, fields(group = %group, inline_message_id = %inline_message_id, chat_id = ?chat))]
    pub async fn schedule_inline(
        &self,
        inline_message_id: InlineMessageId,
        chat: Option<ChatIdKind>,
        group: MessageGroup,
        char_count: CharCount,
        lang_code: &LanguageCode,
    ) {
        let delay = self.inline_delay(&inline_message_id, chat.as_ref(), group, char_count).await;
        let Some(InlineDelay { delay, removal }) = delay else {
            return
        };

        let row = NewDeletion {
            target: DeletionTarget::InlineMessage(inline_message_id),
            kind: MessageKind::Inline,
            group,
            lang_code: lang_code.clone(),
            fire_after: Utc::now() + delay,
        };
        tracing::debug!(delay = ?delay, removal = ?removal, "scheduling the self-destruction of an inline message");
        self.deletions.schedule(&[row]).await
            .unwrap_or_else(|e| tracing::error!(error = flat!(e), "couldn't schedule the self-destruction"));
    }

    /// Puts off the self-destruction of a message whose page is about to be turned: somebody is
    /// reading it. The deletion moves to where a fresh answer of `char_count` characters would have
    /// it, the command behind the answer along with it. Nothing changes for a message that isn't
    /// waiting for its deletion.
    ///
    /// A message that already carries the warning is going, and its page isn't turned: the edit
    /// would put the page back over the warning, and the message would go with nothing said.
    ///
    /// `chat` is the chat the query came from, whose settings decide the delay.
    #[span(skip_all, fields(group = %group))]
    pub async fn extend_page(
        &self,
        q: &CallbackQuery,
        chat: &ChatIdKind,
        group: MessageGroup,
        char_count: CharCount,
    ) -> PageTurn {
        match (&q.message, &q.inline_message_id) {
            (Some(message), _) => match message.regular_message() {
                Some(message) => self.extend_message(message, group, char_count).await,
                None => PageTurn::Allowed,
            },
            (None, Some(inline_message_id)) => {
                let inline_message_id = InlineMessageId::new(inline_message_id.clone());
                self.extend_inline(inline_message_id, chat, group, char_count).await
            },
            (None, None) => PageTurn::Allowed,
        }
    }

    async fn extend_inline(
        &self,
        inline_message_id: InlineMessageId,
        chat: &ChatIdKind,
        group: MessageGroup,
        char_count: CharCount,
    ) -> PageTurn {
        let delay = self.inline_delay(&inline_message_id, Some(chat), group, char_count).await;
        let Some(InlineDelay { delay, .. }) = delay else {
            return PageTurn::Allowed
        };
        let state = self.extend(DeletionTarget::InlineMessage(inline_message_id), Utc::now() + delay).await;
        PageTurn::of(state)
    }

    async fn extend_message(&self, message: &Message, group: MessageGroup, char_count: CharCount) -> PageTurn {
        let Some(base_delay) = self.chat_delay(message, group).await else {
            return PageTurn::Allowed
        };
        let fire_after = Utc::now() + self.stretched(base_delay, char_count);
        let state = self.extend(target_of(message), fire_after).await;
        if state == Some(DeletionState::Created) && let Some(command) = message.reply_to_message() {
            self.extend(target_of(command), fire_after + self.config.warning).await;
        }
        PageTurn::of(state)
    }

    /// The state the message's row was in. A failure counts as no row: the page is turned, and
    /// the message goes when it was going to.
    async fn extend(&self, target: DeletionTarget, fire_after: DateTime<Utc>) -> Option<DeletionState> {
        self.deletions.extend(&target, fire_after, MAX_DELAY).await
            .inspect_err(|e| tracing::error!(error = flat!(e), "couldn't extend a self-destruction"))
            .unwrap_or_default()
    }

    /// Counts the new text of the message as the warning, for one that says it is over: the message goes
    /// after the warning's grace period, and the command behind it at the same time. A message that
    /// was to be kept stays.
    #[span(skip_all)]
    pub async fn count_as_warned(&self, q: &CallbackQuery) {
        let fire_after = Utc::now() + self.config.warning;
        let message = q.message.as_ref().and_then(|message| message.regular_message());
        let target = message.map(target_of)
            .or_else(|| q.inline_message_id.clone().map(InlineMessageId::new).map(DeletionTarget::InlineMessage));
        let Some(target) = target else {
            return
        };
        let was_waiting = self.mark_warned(&target, fire_after).await;
        if was_waiting && let Some(command) = message.and_then(|message| message.reply_to_message()) {
            self.mark_warned(&target_of(command), fire_after).await;
        }
    }

    /// Makes the command behind a message that has just been deleted go now, unless it was to be kept.
    #[span(skip_all)]
    pub async fn hurry_command_behind(&self, q: &CallbackQuery) {
        let command = q.message.as_ref()
            .and_then(|message| message.regular_message())
            .and_then(|message| message.reply_to_message());
        if let Some(command) = command {
            self.mark_warned(&target_of(command), Utc::now()).await;
        }
    }

    async fn mark_warned(&self, target: &DeletionTarget, fire_after: DateTime<Utc>) -> bool {
        self.deletions.mark_message_warned(target, fire_after).await
            .inspect_err(|e| tracing::error!(error = flat!(e), "couldn't mark the message as warned"))
            .unwrap_or_default()
    }

    /// Calls off the self-destruction of an inline message that has become worth keeping — an
    /// application answered before it could expire.
    #[span(skip_all, fields(inline_message_id = %inline_message_id))]
    pub async fn cancel_inline(&self, inline_message_id: InlineMessageId) {
        if !self.config.enabled() {
            return
        }
        self.cancel(DeletionTarget::InlineMessage(inline_message_id)).await
    }

    /// The same for a message of a chat: an application that has just been answered is no longer
    /// one, and its outcome is worth as much as any other event.
    #[span(skip_all, fields(chat_id = %chat_id, message_id = %message_id))]
    pub async fn cancel_message(&self, chat_id: ChatId, message_id: MessageId) {
        if !self.config.enabled() {
            return
        }
        self.cancel(DeletionTarget::ChatMessage {
            chat_id: TelegramChatId::from(chat_id),
            message_id: TelegramMessageId::from(message_id),
        }).await
    }

    async fn cancel(&self, target: DeletionTarget) {
        self.deletions.cancel(&target).await
            .unwrap_or_else(|e| tracing::error!(error = flat!(e), "couldn't cancel a self-destruction"));
    }

    /// Whether the bot may delete other members' messages in this chat.
    ///
    /// The answer comes from the cache, which `handlers::rights` fills from every `my_chat_member`
    /// update and the worker corrects on a refusal. When the cache knows nothing, what to do
    /// depends on the mode, because the two modes pay different prices for a wrong guess:
    ///
    /// * [`DeletionMode::Enabled`] guesses "yes" and finds out by trying. A refusal costs one
    ///   request, marks the row `failed` and teaches the cache, and no one sees any of it.
    /// * [`DeletionMode::OnlyWithCommand`] can't guess. The answer is deleted *before* its command,
    ///   so a refusal would leave the command sitting alone in the chat — the very thing the mode
    ///   exists to prevent. Only there is Telegram asked, and only when nothing is known.
    ///
    /// [`DeletionMode::Enabled`]: crate::config::DeletionMode::Enabled
    /// [`DeletionMode::OnlyWithCommand`]: crate::config::DeletionMode::OnlyWithCommand
    async fn may_delete_commands(&self, bot: &ThrottledBot, chat_id: ChatId) -> bool {
        if let Some(known) = rights::cached_deletion_right(&self.cache, chat_id).await {
            return known
        }
        if !self.config.requires_command() {
            return true
        }
        self.ask_about_the_rights(bot, chat_id).await
    }

    /// The same question without the guessing, for the one caller that has to know: the picker of
    /// `/cleanup`, which warns an admin whose chat is about to lose the answers while keeping the
    /// commands. A press is rare enough to be worth the request, and the answer it stores serves
    /// every message that follows.
    pub async fn may_delete_here(&self, bot: &ThrottledBot, chat_id: ChatId) -> bool {
        match rights::cached_deletion_right(&self.cache, chat_id).await {
            Some(known) => known,
            None => self.ask_about_the_rights(bot, chat_id).await,
        }
    }

    /// Asks Telegram and remembers the answer. A failed request answers "no": keeping both
    /// messages is the harmless outcome.
    async fn ask_about_the_rights(&self, bot: &ThrottledBot, chat_id: ChatId) -> bool {
        let is_admin = match bot.get_chat_member(chat_id, self.bot_id).await {
            Ok(member) => member.can_delete_messages(),
            Err(e) => {
                tracing::warn!(error = flat!(e), "couldn't ask Telegram about the bot's rights in the chat");
                return false
            }
        };
        rights::remember_deletion_right(&self.cache, chat_id, is_admin, self.bot_admin_ttl).await;
        is_admin
    }

    /// `None` when the message is kept.
    async fn inline_delay(
        &self,
        inline_message_id: &InlineMessageId,
        chat: Option<&ChatIdKind>,
        group: MessageGroup,
        char_count: CharCount,
    ) -> Option<InlineDelay> {
        let settings = match chat {
            Some(chat) => self.cleanup.settings(chat).await,
            None => ChatCleanupSettings::default(),
        };
        let removal = match try_resolve_chat_id(inline_message_id.value()) {
            Some(chat_id) => rights::inline_removal(&self.cache, chat_id.into()).await,
            None => InlineRemoval::Shrink,
        };
        self.config.inline_delay(group, &settings, removal)
            .map(|base_delay| InlineDelay { delay: self.stretched(base_delay, char_count), removal })
    }

    /// The chat's delay for the group; `None` where the message is kept: a private chat, or a
    /// permanent group.
    async fn chat_delay(&self, message: &Message, group: MessageGroup) -> Option<Duration> {
        if message.chat.is_private() {
            return None
        }
        let settings = self.cleanup.settings(&message.chat.id.into()).await;
        self.config.delay_for_chat(group, &settings)
    }

    /// A message lives at least as long as it takes to read, and never past the cap.
    fn stretched(&self, base_delay: Duration, char_count: CharCount) -> Duration {
        base_delay
            .max(reading_time(char_count, self.config.reading_speed_cpm))
            .min(MAX_DELAY)
    }
}

/// When an inline message goes, and how.
struct InlineDelay {
    delay: Duration,
    removal: InlineRemoval,
}

fn target_of(msg: &Message) -> DeletionTarget {
    DeletionTarget::ChatMessage {
        chat_id: TelegramChatId::from(msg.chat.id),
        message_id: TelegramMessageId::from(msg.id),
    }
}
