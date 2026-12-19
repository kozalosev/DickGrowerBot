use std::borrow::Cow;
use std::num::NonZeroU32;
use std::time::Duration;
use autometrics::autometrics;
use chrono::Utc;
use futures::{stream, StreamExt};
use governor::{DefaultDirectRateLimiter, Quota, RateLimiter};
use rust_i18n::t;
use teloxide::{ApiError, RequestError};
use teloxide::payloads::{EditMessageTextInlineSetters, EditMessageTextSetters};
use teloxide::requests::{Request, Requester};
use teloxide::types::{ChatId, MessageId};
use teloxide::types::ParseMode::Html;
use crate::config::{InlineRemoval, SelfDestructionConfig, ThrottledBot};
use crate::config::MessageGroup;
use domain_types::traits::ApproxInto;
use crate::cache::Cache;
use crate::cleanup::CleanupPolicy;
use crate::errors::flat::flat;
use crate::handlers::rights;
use crate::handlers::utils::resolve_inline_message_id;
use crate::domain::objects::ChatCleanupSettings;
use crate::domain::primitives::{Limit, RateLimit, ScheduledDeletionId};
use crate::domain::primitives::chat::InlineMessageId;
use crate::metrics;
use crate::repo::{DeletionState, DeletionTarget, MessageKind, Repositories, ScheduledDeletion, Unanswered};
use super::{backoff, never_reached_telegram};

/// The age at which Telegram stops letting a bot delete a message. This is the real limit;
/// [`crate::config::MAX_DELAY`] caps the delays an hour below it. Nothing is scheduled this late,
/// so a message gets here only if the queue fell behind. It is a constant and not a setting,
/// because the number is Telegram's and our own value would change nothing.
const MAX_AGE: Duration = Duration::from_hours(48);

/// What a paced batch's lease allows on top of the time its requests are spaced over: the round
/// trips of the last of them, and the writes that record their outcomes.
const LEASE_MARGIN: Duration = Duration::from_mins(1);

/// The most requests one message takes: an inline deletion that is refused, then the placeholder.
const MAX_REQUESTS_PER_MESSAGE: u64 = 2;

/// What the worker decided to do with a row once it had acted on its message.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// The message is dealt with — deleted or replaced by its placeholder.
    Removed,
    /// It was already gone when its turn came.
    RemovedBefore,
    /// It was gone, or already carried its placeholder, after an earlier request of ours timed out.
    RemovedOnRetry,
    /// The message now carries the warning; it comes back at the end of the grace period.
    Warned,
    /// Something transient went wrong; the row is tried again later.
    Retry,
    /// Telegram couldn't be reached, or didn't answer; the row is tried again later without spending
    /// an attempt.
    Offline(Unanswered),
    /// Telegram refused the request with a flood wait; the row is tried again once it is over,
    /// without spending an attempt.
    RateLimited(Duration),
    /// The message grew too old for Telegram to delete while it waited.
    Expired,
    /// It won't work, now or later: the bot may not touch that message, or the chat is gone.
    Failed,
}

/// Holds the worker's requests to Telegram to a rate: the ones over it wait rather than fail.
/// `Throttle` can't do this, since it passes edits and deletions straight through.
pub(super) struct Pacer(Option<(DefaultDirectRateLimiter, NonZeroU32)>);

/// Acts on the messages of one run and writes down what became of them.
struct Cleaner<'a> {
    bot: &'a ThrottledBot,
    pacer: &'a Pacer,
    repos: &'a Repositories,
    cache: &'a Cache,
    cleanup: &'a CleanupPolicy,
    config: &'a SelfDestructionConfig,
    bot_admin_ttl: Duration,
}

/// Takes one batch of messages whose time has come and acts on each of them.
#[autometrics]
#[tracing::instrument(skip_all)]
pub async fn run_pending_deletions(
    bot: &ThrottledBot,
    pacer: &Pacer,
    repos: &Repositories,
    cache: &Cache,
    cleanup: &CleanupPolicy,
    config: &SelfDestructionConfig,
    bot_admin_ttl: Duration,
) -> anyhow::Result<()> {
    let lease = pacer.lease(config.batch_size, config.lease);
    let due = repos.deletions.claim_due(config.batch_size, Utc::now() + lease).await?;
    // The empty runs are measured too: an idle worker is what tells a queue that keeps up from one
    // that is merely being asked for less than it holds.
    metrics::SELF_DESTRUCTION_BATCH_SIZE.observe(due.len().approx_into());
    if due.is_empty() {
        return Ok(())
    }
    tracing::debug!(count = due.len(), "acting on the messages due for self-destruction");

    // Concurrently, because what one run gets through would otherwise be one message per round
    // trip to Telegram however large the batch. The concurrency bounds how many requests are in
    // flight; how many go out in a second is the pacer's.
    let cleaner = &Cleaner { bot, pacer, repos, cache, cleanup, config, bot_admin_ttl };
    stream::iter(due)
        .for_each_concurrent(usize::from(config.concurrency), |deletion| cleaner.act_and_record(deletion))
        .await;
    Ok(())
}

/// Finishes every chat message older than [`MAX_AGE`] as expired, in batches, without claiming any.
///
/// Run once, before the worker's first tick: only a worker that isn't running can let a message
/// reach that age, and a restart is what ends that. Before the claim, because `claim_due` orders by
/// `fire_after` and would hand out the dead rows ahead of every live one. The per-message check in
/// [`Cleaner::act`] stays behind it for the row that crosses the line while the worker is up.
pub(super) async fn expire_stale(repos: &Repositories, config: &SelfDestructionConfig) {
    loop {
        let Ok(expired) = repos.deletions.expire_stale(Utc::now() - MAX_AGE, config.expiry_batch_size).await else {
            tracing::warn!("couldn't expire the stale self-destructions");
            return
        };
        if expired.is_empty() {
            return
        }
        for batch in expired {
            metrics::SELF_DESTRUCTION.record_many(batch.group, batch.kind, DeletionState::Expired, batch.count.value());
            tracing::warn!(group = %batch.group, kind = %batch.kind, count = batch.count.value(), oldest = %batch.oldest,
                "messages got too old to be deleted while they waited");
        }

        // Nothing waits on this: the rest costs a later first tick and nothing else.
        if !config.poll_interval.is_zero() {
            tokio::time::sleep(config.poll_interval).await;
        }
    }
}

/// Removes the rows that were finished long enough ago, and reports what is left.
///
/// Separate from the worker on purpose: the finished rows are the only account of what the worker
/// did, so how long they are kept is a decision of its own, and clearing them must never be part of
/// the run that produced them.
#[autometrics]
#[tracing::instrument(skip_all)]
pub async fn clean_finished_deletions(repos: &Repositories, retention: Duration) -> anyhow::Result<()> {
    let older_than = Utc::now() - retention;
    tracing::debug!(%older_than, ?retention, "cleaning the finished self-destructions up");
    let removed = repos.deletions.delete_finished(older_than).await?;
    if removed > 0 {
        tracing::info!(removed, "cleaned the finished self-destructions up");
    }
    Ok(())
}

impl Pacer {
    /// Zero leaves the requests unpaced. Up to a second's worth may go at once after a quiet spell.
    pub(super) fn new(per_sec: RateLimit) -> Self {
        let limiter = NonZeroU32::new(per_sec.value())
            .map(|rate| (RateLimiter::direct(Quota::per_second(rate)), rate));
        Self(limiter)
    }

    /// Waits until the next request may go.
    async fn ready(&self) {
        if let Some((limiter, _)) = &self.0 {
            limiter.until_ready().await;
        }
    }

    /// The lease for a batch of `batch_size` messages: the configured one, stretched where the pace
    /// would spread the batch's requests past it, so that no message is claimed while it is acted on.
    pub(super) fn lease(&self, batch_size: Limit, configured: Duration) -> Duration {
        let Some((_, rate)) = &self.0 else {
            return configured
        };
        let requests = u64::from(batch_size.value()) * MAX_REQUESTS_PER_MESSAGE;
        let paced = Duration::from_secs(requests) / rate.get();
        configured.max(paced + LEASE_MARGIN)
    }
}

impl Cleaner<'_> {
    /// Acts on one message and writes down what became of it.
    async fn act_and_record(&self, deletion: ScheduledDeletion) {
        let config = self.config;
        let id = deletion.id;
        let group = deletion.group;
        let kind = deletion.kind;
        let failures = deletion.attempts;
        let outcome = self.act(deletion).await;
        tracing::debug!(id = %id, group = %group, kind = %kind, ?outcome, "the message is dealt with");

        // Only an ending is counted, and each one only once, so the outcomes add up to the number of
        // messages. A warning and a retry are steps, not endings; retries have their own counter.
        let finish_as = |state| self.finish(id, group, kind, state);
        let result = match outcome {
            Outcome::Removed => finish_as(DeletionState::Removed).await,
            Outcome::RemovedBefore => finish_as(DeletionState::RemovedBefore).await,
            Outcome::RemovedOnRetry => finish_as(DeletionState::RemovedOnRetry).await,
            Outcome::Expired => finish_as(DeletionState::Expired).await,
            Outcome::Failed => finish_as(DeletionState::Failed).await,
            Outcome::Warned => self.repos.deletions.mark_warned(id, Utc::now() + config.warning).await,
            Outcome::Retry => {
                metrics::SELF_DESTRUCTION_RETRIES.record(group, kind);
                let next_attempt = Utc::now() + backoff(config.retry_delay, failures, config.max_retry_delay);
                match self.repos.deletions.postpone(id, next_attempt).await {
                    Ok(attempts) if attempts >= config.max_attempts => {
                        tracing::warn!(id = %id, attempts = %attempts, "giving up on a self-destructing message");
                        finish_as(DeletionState::Failed).await
                    },
                    other => other.map(|_| ()),
                }
            },
            Outcome::Offline(why) => {
                metrics::SELF_DESTRUCTION_RETRIES.record(group, kind);
                self.repos.deletions.defer(id, Utc::now() + config.retry_delay, why).await
            },
            Outcome::RateLimited(wait) => {
                metrics::SELF_DESTRUCTION_RETRIES.record(group, kind);
                self.repos.deletions.defer(id, Utc::now() + wait, Unanswered::RateLimited).await
            },
        };
        if let Err(e) = result {
            tracing::error!(id = %id, error = flat!(e), "couldn't record the outcome of a self-destruction");
        }
    }

    /// Stores the state a row ended in and counts that ending. Both happen here, so the table and the
    /// counter always say the same thing.
    async fn finish(
        &self,
        id: ScheduledDeletionId,
        group: MessageGroup,
        kind: MessageKind,
        state: DeletionState,
    ) -> anyhow::Result<()> {
        metrics::SELF_DESTRUCTION.record(group, kind, state);
        self.repos.deletions.finish(id, state).await
    }

    /// Does to the message whatever its row asks for, and says what became of it.
    async fn act(&self, deletion: ScheduledDeletion) -> Outcome {
        // Telegram refuses to delete a message older than 48 hours, so the row is kept as `expired`
        // rather than spent on a request that is certain to be refused. `expire_stale` finishes nearly
        // all of them before the claim; only a row that crossed the line since, or one it failed to
        // reach, gets here.
        let too_old = (Utc::now() - deletion.created_at).to_std().unwrap_or(Duration::ZERO) > MAX_AGE;
        // A command belongs to its sender, so it can't be edited into anything — it is only ever
        // deleted, at the moment its answer's warning runs out.
        let warn = !self.config.warning.is_zero()
            && deletion.state == DeletionState::Created
            && deletion.kind != MessageKind::Command;

        match &deletion.target {
            DeletionTarget::InlineMessage(inline_message_id) => {
                let resolved = resolve_inline(inline_message_id);
                let removal = match resolved {
                    Some((chat, _)) => rights::inline_removal(self.cache, chat).await,
                    None => InlineRemoval::Shrink,
                };
                let maybe_chat = resolved.map(|(chat, _)| chat);

                let Some((chat, message)) = resolved.filter(|_| removal.via_deletion() && !too_old) else {
                    let otherwise = if too_old {
                        tracing::debug!(kind = %deletion.kind, created_at = %deletion.created_at,
                            "the inline message got too old to be deleted while it waited");
                        Outcome::Expired
                    } else {
                        Outcome::Failed
                    };
                    if !self.may_shrink(&deletion, maybe_chat).await {
                        return otherwise
                    }
                    if warn {
                        return self.warn_inline(&deletion, inline_message_id).await
                    }
                    return self.shrink(&deletion, inline_message_id).await
                };

                if warn {
                    return self.warn_inline(&deletion, inline_message_id).await
                }
                let result = self.send(self.bot.delete_message(chat, message)).await;
                if let Some(outcome) = outcome_of_inline_deletion(result, &deletion) {
                    return outcome
                }
                rights::remember_deletion_right(self.cache, chat, false, self.bot_admin_ttl).await;
                if !self.may_shrink(&deletion, Some(chat)).await {
                    return Outcome::Failed
                }
                self.shrink(&deletion, inline_message_id).await
            },
            DeletionTarget::ChatMessage { chat_id, message_id } => {
                if too_old {
                    tracing::debug!(kind = %deletion.kind, created_at = %deletion.created_at,
                        "the message got too old to be deleted while it waited");
                    return Outcome::Expired
                }
                let chat = ChatId::from(*chat_id);
                let message = MessageId::from(*message_id);
                // A command is queued while the bot's right in the chat is unknown (`ENABLED` guesses
                // "yes"), and the refusal of an earlier command there may have answered the question
                // since. Every command of the chat waiting in the queue would otherwise be sent, and
                // refused, one by one.
                if deletion.kind == MessageKind::Command
                    && rights::cached_deletion_right(self.cache, chat).await == Some(false) {
                    tracing::debug!(kind = %deletion.kind, "the bot may not delete messages in the chat, so the command stays");
                    return Outcome::Failed
                }
                if warn {
                    let request = self.bot.edit_message_text(chat, message, self.warning(&deletion)).parse_mode(Html);
                    return outcome_of_warning(self.send(request).await, deletion.id)
                }
                let result = self.send(self.bot.delete_message(chat, message)).await;
                self.outcome_of(result, &deletion).await
            },
        }
    }

    /// Whether the chat lets an inline message the bot can't delete be replaced with the placeholder.
    async fn may_shrink(&self, deletion: &ScheduledDeletion, chat: Option<ChatId>) -> bool {
        let settings = match chat {
            Some(chat) => self.cleanup.settings(&chat.into()).await,
            None => ChatCleanupSettings::default(),
        };
        let allowed = self.config.inline_delay_for_chat(deletion.group, &settings).is_some();
        if !allowed {
            tracing::debug!(kind = %deletion.kind, "the inline message may be neither deleted nor shrunk");
        }
        allowed
    }

    async fn warn_inline(&self, deletion: &ScheduledDeletion, inline_message_id: &InlineMessageId) -> Outcome {
        let request = self.bot.edit_message_text_inline(inline_message_id.value(), self.warning(deletion))
            .parse_mode(Html);
        outcome_of_warning(self.send(request).await, deletion.id)
    }

    /// Replaces an inline message with the placeholder.
    async fn shrink(&self, deletion: &ScheduledDeletion, inline_message_id: &InlineMessageId) -> Outcome {
        let placeholder = t!("self_destruction.placeholder", locale = &deletion.lang_code);
        let request = self.bot.edit_message_text_inline(inline_message_id.value(), placeholder)
            .parse_mode(Html);
        self.outcome_of(self.send(request).await, deletion).await
    }

    fn warning(&self, deletion: &ScheduledDeletion) -> Cow<'static, str> {
        let seconds = self.config.warning.as_secs();
        t!("self_destruction.warning", locale = &deletion.lang_code, seconds = seconds)
    }

    /// Sends a request once the pacer lets it go.
    async fn send<R: Request<Err = RequestError>>(&self, request: R) -> Result<(), RequestError> {
        self.pacer.ready().await;
        request.send().await.map(|_| ())
    }

    /// Turns the answer of the Bot API into an outcome, remembering what it says about the chat.
    async fn outcome_of(&self, result: Result<(), RequestError>, deletion: &ScheduledDeletion) -> Outcome {
        let error = match result {
            Ok(()) => return Outcome::Removed,
            Err(e) => e,
        };

        if is_gone(&error) {
            tracing::debug!(kind = %deletion.kind, error = flat!(error), "the message was already gone");
            return found_gone(deletion)
        }

        // Only the placeholder is an edit here, so the message already carries it.
        if matches!(error, RequestError::Api(ApiError::MessageNotModified)) {
            return if deletion.timed_out { Outcome::RemovedOnRetry } else { Outcome::Removed }
        }

        let expected = is_expected_refusal(&error, deletion.kind);
        if expected {
            // The bot may not delete messages here. Remembering that keeps every later command out of
            // the queue, and the ones already in it away from Telegram, instead of into this same failure.
            if let DeletionTarget::ChatMessage { chat_id, .. } = deletion.target {
                rights::remember_deletion_right(self.cache, ChatId::from(chat_id), false, self.bot_admin_ttl).await;
            }
        }
        if let Some(why) = unanswered(&error) {
            tracing::warn!(kind = %deletion.kind, error = flat!(error), "couldn't reach Telegram to remove the message");
            return Outcome::Offline(why)
        }
        if let Some(wait) = flood_wait(&error) {
            tracing::warn!(kind = %deletion.kind, retry_after = ?wait, "Telegram refused to remove the message for a while");
            return Outcome::RateLimited(wait)
        }
        if is_final(&error) {
            if expected {
                tracing::debug!(kind = %deletion.kind, error = flat!(error), "the bot may not delete the command here");
            } else {
                tracing::warn!(kind = %deletion.kind, error = flat!(error), "the message can't be removed at all");
            }
            return Outcome::Failed
        }

        tracing::warn!(kind = %deletion.kind, error = flat!(error), "couldn't remove the self-destructing message");
        Outcome::Retry
    }
}

/// The chat and the message an inline message was posted as, when its id names them: only a
/// supergroup's does.
fn resolve_inline(inline_message_id: &InlineMessageId) -> Option<(ChatId, MessageId)> {
    let info = resolve_inline_message_id(inline_message_id.value()).ok()?;
    info.chat_id.map(|chat_id| (ChatId::from(chat_id), info.message_id))
}

/// What the deletion of an inline message means for the row, or `None` when the bot can't delete
/// it and the message is to be shrunk instead.
fn outcome_of_inline_deletion(result: Result<(), RequestError>, deletion: &ScheduledDeletion) -> Option<Outcome> {
    let Err(error) = result else {
        return Some(Outcome::Removed)
    };
    if is_gone(&error) {
        return Some(found_gone(deletion))
    }
    if let Some(why) = unanswered(&error) {
        tracing::warn!(error = flat!(error), "couldn't reach Telegram to delete the inline message");
        return Some(Outcome::Offline(why))
    }
    if let Some(wait) = flood_wait(&error) {
        tracing::warn!(retry_after = ?wait, "Telegram refused to delete the inline message for a while");
        return Some(Outcome::RateLimited(wait))
    }
    if is_final(&error) {
        tracing::debug!(error = flat!(error), "the inline message can't be deleted, so it is shrunk instead");
        return None
    }
    tracing::warn!(error = flat!(error), "couldn't delete the self-destructing inline message");
    Some(Outcome::Retry)
}

/// What the warning attempt means for the row.
///
/// A message that is already gone will not come back, so the row ends here rather than a grace
/// period and a certain-to-fail deletion later. Nothing before a warning can have deleted it, so
/// somebody else did. A warning that never reached Telegram is tried again
/// with the row, since the deletion couldn't get through either, and so is one refused with a flood
/// wait, which says nothing about the message. Any other failure carries on: a message that could
/// not be warned is still worth deleting on time, and the notice is the part worth losing.
fn outcome_of_warning(result: Result<(), RequestError>, id: ScheduledDeletionId) -> Outcome {
    let error = match result {
        Ok(()) => return Outcome::Warned,
        Err(e) => e,
    };
    if is_gone(&error) {
        tracing::debug!(id = %id, "the message was gone before its warning");
        return Outcome::RemovedBefore
    }
    if let Some(why) = unanswered(&error) {
        tracing::warn!(id = %id, error = flat!(error), "couldn't reach Telegram to warn about the deletion");
        return Outcome::Offline(why)
    }
    if let Some(wait) = flood_wait(&error) {
        tracing::warn!(id = %id, retry_after = ?wait, "Telegram refused to warn about the deletion for a while");
        return Outcome::RateLimited(wait)
    }
    tracing::warn!(id = %id, error = flat!(error), "couldn't edit the message with the warning");
    Outcome::Warned
}

/// The wordings Telegram uses for a bot that may not delete that message and that teloxide has no
/// variant for. The raw text is all there is to look at, as with the unreachable chats of the
/// regular shrink.
const REFUSAL_ERROR_TEXTS: [&str; 2] = [
    "rights to delete",
    "rights to manage messages",
];

/// Whether Telegram refused because the bot isn't allowed to touch that message.
fn is_refused(error: &RequestError) -> bool {
    match error {
        RequestError::Api(ApiError::MessageCantBeDeleted) => true,
        RequestError::Api(ApiError::Unknown(text)) =>
            REFUSAL_ERROR_TEXTS.iter().any(|refusal| text.contains(refusal)),
        _ => false,
    }
}

/// Whether the refusal is the price of the guess `ENABLED` makes, not a problem: a user's command is
/// queued while the bot doesn't know whether it may delete messages in the chat, and a refusal is how
/// it finds out. Its own replies are deleted by right of authorship, so a refusal of one is unexpected.
fn is_expected_refusal(error: &RequestError, kind: MessageKind) -> bool {
    kind == MessageKind::Command && is_refused(error)
}

/// Why Telegram gave no answer, if it gave none. Neither reason says anything about the message,
/// and every request here can be repeated harmlessly — a second deletion finds the message gone, a
/// second edit finds it unchanged — so the row waits for the network instead of spending its
/// attempts.
fn unanswered(error: &RequestError) -> Option<Unanswered> {
    if never_reached_telegram(error) {
        return Some(Unanswered::Unreached)
    }
    matches!(error, RequestError::Network(e) if e.is_timeout()).then_some(Unanswered::TimedOut)
}

/// How long Telegram asked us to wait, if it refused the request with a flood wait. It refused
/// without looking at the message, so the row waits that long instead of spending an attempt.
fn flood_wait(error: &RequestError) -> Option<Duration> {
    match error {
        RequestError::RetryAfter(wait) => Some(wait.duration()),
        _ => None,
    }
}

/// A message found gone was most likely deleted by our own request if the last one timed out, and
/// by somebody else otherwise.
fn found_gone(deletion: &ScheduledDeletion) -> Outcome {
    if deletion.timed_out { Outcome::RemovedOnRetry } else { Outcome::RemovedBefore }
}

/// Whether the message is already gone — the outcome we were after.
fn is_gone(error: &RequestError) -> bool {
    matches!(error, RequestError::Api(
        ApiError::MessageToDeleteNotFound | ApiError::MessageToEditNotFound | ApiError::MessageIdInvalid))
}

/// Whether retrying could ever help. Everything Telegram says about the message itself, about the
/// bot's rights or about the chat is final — only network hiccups and rate limits are worth
/// another attempt.
fn is_final(error: &RequestError) -> bool {
    if is_gone(error) || is_refused(error) {
        return true
    }
    matches!(error, RequestError::Api(
        ApiError::MessageNotModified
        | ApiError::BotBlocked
        | ApiError::BotKicked
        | ApiError::BotKickedFromSupergroup
        | ApiError::BotKickedFromChannel
        | ApiError::ChatNotFound
        | ApiError::GroupDeactivated
        | ApiError::UserDeactivated))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use crate::config::{CacheConfig, CacheMode, DeletionMode, InlineGroups};
    use crate::domain::primitives::{AttemptsCount, LanguageCode};
    use crate::domain::primitives::chat::{TelegramChatId, TelegramMessageId};
    use crate::fake_telegram::FakeApi;
    use crate::handlers::utils::inline_message_id_of;
    use crate::repo::test::{fresh_db, repos};
    use super::*;

    const CHAT_ID: i64 = -1001100294568;
    /// Too short to be any of Telegram's formats, so it names no chat.
    const UNRESOLVABLE_ID: &str = "AgAAAOEcAABzXwsRJ0Cs2A";

    /// A message someone else removed used to be warned first and only found missing a grace
    /// period later, at the cost of two requests and a warn-level line for a normal event.
    #[test]
    fn a_message_gone_before_its_warning_ends_there() {
        let id = ScheduledDeletionId::new(1);
        for gone in [ApiError::MessageToEditNotFound, ApiError::MessageToDeleteNotFound, ApiError::MessageIdInvalid] {
            let outcome = outcome_of_warning(Err(RequestError::Api(gone)), id);
            assert_eq!(outcome, Outcome::RemovedBefore);
        }
    }

    /// Anything else is transient as far as the warning is concerned: the notice is lost, the
    /// deletion is not.
    #[test]
    fn a_warning_that_merely_failed_still_leads_to_a_deletion() {
        let id = ScheduledDeletionId::new(1);
        assert_eq!(outcome_of_warning(Ok(()), id), Outcome::Warned);

        let transient = RequestError::Api(ApiError::Unknown("Bad Gateway".to_owned()));
        assert_eq!(outcome_of_warning(Err(transient), id), Outcome::Warned);
    }

    /// A flood wait says nothing about the message, so the warning isn't counted as given.
    #[test]
    fn a_rate_limited_warning_waits_for_the_flood_wait() {
        let id = ScheduledDeletionId::new(1);
        let outcome = outcome_of_warning(Err(rate_limited(5)), id);
        assert_eq!(outcome, Outcome::RateLimited(Duration::from_secs(5)));
    }

    /// Only a refusal hands the message over to the placeholder; a transient failure is retried.
    #[test]
    fn only_a_refused_inline_deletion_falls_back() {
        let deletion = inline_deletion(inline_message_id_of(CHAT_ID), DeletionState::Warned);
        assert_eq!(outcome_of_inline_deletion(Ok(()), &deletion), Some(Outcome::Removed));

        let gone = RequestError::Api(ApiError::MessageToDeleteNotFound);
        assert_eq!(outcome_of_inline_deletion(Err(gone), &deletion), Some(Outcome::RemovedBefore));

        for refused in [ApiError::MessageCantBeDeleted, ApiError::ChatNotFound, ApiError::BotKickedFromSupergroup] {
            assert_eq!(outcome_of_inline_deletion(Err(RequestError::Api(refused)), &deletion), None);
        }

        let transient = RequestError::Api(ApiError::Unknown("Bad Gateway".to_owned()));
        assert_eq!(outcome_of_inline_deletion(Err(transient), &deletion), Some(Outcome::Retry));

        let outcome = outcome_of_inline_deletion(Err(rate_limited(5)), &deletion);
        assert_eq!(outcome, Some(Outcome::RateLimited(Duration::from_secs(5))));
    }

    /// A message found gone after our own request timed out was most likely deleted by it.
    #[test]
    fn a_message_gone_after_a_timeout_was_removed_on_retry() {
        let deletion = ScheduledDeletion {
            timed_out: true,
            ..inline_deletion(inline_message_id_of(CHAT_ID), DeletionState::Warned)
        };
        let gone = RequestError::Api(ApiError::MessageToDeleteNotFound);
        assert_eq!(outcome_of_inline_deletion(Err(gone), &deletion), Some(Outcome::RemovedOnRetry));
    }

    #[test]
    fn a_message_that_is_gone_is_not_retried() {
        let gone = RequestError::Api(ApiError::MessageToDeleteNotFound);
        assert!(is_gone(&gone));
        assert!(is_final(&gone));
    }

    #[test]
    fn a_refused_deletion_is_final_but_not_a_success() {
        let refused = RequestError::Api(ApiError::MessageCantBeDeleted);
        assert!(is_refused(&refused));
        assert!(is_final(&refused));
        assert!(!is_gone(&refused));
    }

    #[test]
    fn a_refusal_telegram_words_its_own_way_is_recognized() {
        let refused = RequestError::Api(ApiError::Unknown(
            "Bad Request: not enough rights to delete a message".to_owned()));
        assert!(is_refused(&refused));
        assert!(is_final(&refused));
    }

    /// A refused command is how `ENABLED` finds out it may not delete in the chat; a refused reply of
    /// the bot's own is news.
    #[test]
    fn only_a_refused_command_is_expected() {
        let refused = RequestError::Api(ApiError::MessageCantBeDeleted);
        assert!(is_expected_refusal(&refused, MessageKind::Command));
        assert!(!is_expected_refusal(&refused, MessageKind::Reply));

        let transient = RequestError::Api(ApiError::Unknown("Bad Gateway".to_owned()));
        assert!(!is_expected_refusal(&transient, MessageKind::Command));
    }

    /// The first command of a chat that forbids deletion finds out, and the cache remembers it.
    #[tokio::test]
    async fn a_refused_command_teaches_the_cache() {
        let (outcome, api, cache) = act_on_command(None).await;

        assert_eq!(outcome, Outcome::Failed);
        assert_eq!(api.methods(), ["DeleteMessage"]);
        let known = rights::cached_deletion_right(&cache, ChatId(CHAT_ID)).await;
        assert_eq!(known, Some(false));
    }

    /// The commands queued before that refusal aren't sent to be refused again, one by one.
    #[tokio::test]
    async fn a_command_in_a_chat_known_to_forbid_deletion_is_not_sent() {
        let (outcome, api, _) = act_on_command(Some(false)).await;

        assert_eq!(outcome, Outcome::Failed);
        assert!(api.methods().is_empty());
    }

    #[tokio::test]
    async fn a_command_in_a_chat_known_to_allow_deletion_is_deleted() {
        let (_, api, _) = act_on_command(Some(true)).await;

        assert_eq!(api.methods(), ["DeleteMessage"]);
    }

    #[test]
    fn a_rate_limit_is_worth_another_attempt() {
        let rate_limited = rate_limited(5);
        assert!(!is_final(&rate_limited));
        assert!(!is_refused(&rate_limited));
    }

    /// A refused deletion waits for as long as Telegram asked, rather than spending an attempt.
    #[tokio::test]
    async fn a_rate_limited_deletion_waits_for_the_flood_wait() {
        let deletion = chat_deletion(MessageKind::Reply, DeletionState::Warned);
        let flood_wait = json!({
            "ok": false,
            "error_code": 429,
            "description": "Too Many Requests: retry after 23",
            "parameters": { "retry_after": 23 }
        });
        let (outcome, api, _) = act_answered(deletion, "", json!({ "ok": true, "result": true }), None, flood_wait).await;

        assert_eq!(outcome, Outcome::RateLimited(Duration::from_secs(23)));
        assert_eq!(api.methods(), ["DeleteMessage"]);
    }

    #[tokio::test]
    async fn an_unpaced_worker_never_waits() {
        let pacer = Pacer::new(RateLimit::new(0));
        let started = std::time::Instant::now();
        for _ in 0..1000 {
            pacer.ready().await;
        }
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    /// A second's worth goes at once, and the next request waits for its turn.
    #[tokio::test]
    async fn a_paced_worker_waits_past_its_rate() {
        let pacer = Pacer::new(RateLimit::new(20));
        let started = std::time::Instant::now();
        for _ in 0..20 {
            pacer.ready().await;
        }
        assert!(started.elapsed() < Duration::from_millis(500));

        pacer.ready().await;
        assert!(started.elapsed() >= Duration::from_millis(40));
    }

    /// A batch whose paced requests outlast the lease gets a longer one.
    #[test]
    fn a_paced_batch_is_leased_for_as_long_as_it_takes() {
        let configured = Duration::from_mins(5);

        let unpaced = Pacer::new(RateLimit::new(0));
        assert_eq!(unpaced.lease(Limit::new(500), configured), configured);

        let paced = Pacer::new(RateLimit::new(5));
        assert_eq!(paced.lease(Limit::new(50), configured), configured);

        let slow = Pacer::new(RateLimit::new(1));
        let lease = slow.lease(Limit::new(300), configured);
        assert_eq!(lease, Duration::from_secs(600) + LEASE_MARGIN);
    }

    /// An inline message the bot may delete is warned first, like any other.
    #[tokio::test]
    async fn an_inline_message_is_warned_before_it_is_deleted() {
        let (outcome, api, _) = act_on_inline(inline_message_id_of(CHAT_ID), "", DeletionState::Created).await;

        assert_eq!(outcome, Outcome::Warned);
        assert_eq!(api.methods(), ["EditMessageText"]);
        assert_eq!(api.calls()[0].1["text"], warning_text());
    }

    /// The deletion is refused, so the message is edited into the placeholder, and the bot
    /// remembers that it may not delete messages there.
    #[tokio::test]
    async fn an_inline_message_that_cant_be_deleted_is_shrunk_instead() {
        let (outcome, api, cache) = act_on_inline(inline_message_id_of(CHAT_ID), "report", DeletionState::Warned).await;

        assert_eq!(outcome, Outcome::Removed);
        assert_eq!(api.methods(), ["DeleteMessage", "EditMessageText"]);
        let calls = api.calls();
        assert_eq!(calls[0].1["chat_id"], CHAT_ID);
        assert_eq!(calls[0].1["message_id"], 42);
        assert_eq!(calls[1].1["inline_message_id"], inline_message_id_of(CHAT_ID));
        assert_eq!(calls[1].1["text"], placeholder_text());
        let known = rights::cached_deletion_right(&cache, ChatId(CHAT_ID)).await;
        assert_eq!(known, Some(false));
    }

    /// An earlier attempt timed out after putting the placeholder there, so Telegram finds nothing
    /// to change the second time.
    #[tokio::test]
    async fn a_placeholder_put_in_place_by_a_timed_out_request_is_removed_on_retry() {
        let deletion = ScheduledDeletion {
            timed_out: true,
            ..inline_deletion(inline_message_id_of(CHAT_ID), DeletionState::Warned)
        };
        let (outcome, api, _) = act_on_inline_answered(deletion, "report", not_modified()).await;

        assert_eq!(outcome, Outcome::RemovedOnRetry);
        assert_eq!(api.methods(), ["DeleteMessage", "EditMessageText"]);
    }

    /// With no timeout behind it, the placeholder can only have been there already.
    #[tokio::test]
    async fn a_placeholder_already_in_place_is_a_success() {
        let deletion = inline_deletion(inline_message_id_of(CHAT_ID), DeletionState::Warned);
        let (outcome, _, _) = act_on_inline_answered(deletion, "report", not_modified()).await;

        assert_eq!(outcome, Outcome::Removed);
    }

    /// A group the placeholder is not allowed for keeps its message when the deletion is refused.
    #[tokio::test]
    async fn an_inline_message_that_may_not_be_shrunk_is_left_alone() {
        let (outcome, api, _) = act_on_inline(inline_message_id_of(CHAT_ID), "", DeletionState::Warned).await;

        assert_eq!(outcome, Outcome::Failed);
        assert_eq!(api.methods(), ["DeleteMessage"]);
    }

    /// An id that names no chat can only be shrunk, and it is warned about first all the same.
    #[tokio::test]
    async fn an_inline_message_is_warned_before_it_is_shrunk() {
        let (outcome, api, _) = act_on_inline(UNRESOLVABLE_ID.to_owned(), "report", DeletionState::Created).await;
        assert_eq!(outcome, Outcome::Warned);
        assert_eq!(api.methods(), ["EditMessageText"]);
        assert_eq!(api.calls()[0].1["text"], warning_text());

        let (outcome, api, _) = act_on_inline(UNRESOLVABLE_ID.to_owned(), "report", DeletionState::Warned).await;
        assert_eq!(outcome, Outcome::Removed);
        assert_eq!(api.methods(), ["EditMessageText"]);
        assert_eq!(api.calls()[0].1["text"], placeholder_text());
    }

    /// A message that will be neither deleted nor shrunk isn't warned about either.
    #[tokio::test]
    async fn an_inline_message_that_will_stay_is_not_warned_about() {
        let (outcome, api, _) = act_on_inline(UNRESOLVABLE_ID.to_owned(), "", DeletionState::Created).await;

        assert_eq!(outcome, Outcome::Failed);
        assert!(api.methods().is_empty());
    }

    /// Runs one inline `Report` message through [`Cleaner::act`] against an API that refuses every
    /// deletion, with `inline_groups` deciding whether a placeholder is allowed.
    async fn act_on_inline(
        inline_message_id: String,
        inline_groups: &str,
        state: DeletionState,
    ) -> (Outcome, FakeApi, Cache) {
        let deletion = inline_deletion(inline_message_id, state);
        act_on_inline_answered(deletion, inline_groups, json!({ "ok": true, "result": true })).await
    }

    /// The same, with `edit` as Telegram's answer to every edit.
    async fn act_on_inline_answered(
        deletion: ScheduledDeletion,
        inline_groups: &str,
        edit: serde_json::Value,
    ) -> (Outcome, FakeApi, Cache) {
        act(deletion, inline_groups, edit, None).await
    }

    /// Runs a user's command in [`CHAT_ID`] through [`Cleaner::act`] against an API that refuses
    /// every deletion, with `known` as what the cache knows about the bot's right there.
    async fn act_on_command(known: Option<bool>) -> (Outcome, FakeApi, Cache) {
        let deletion = chat_deletion(MessageKind::Command, DeletionState::Created);
        act(deletion, "", json!({ "ok": true, "result": true }), known).await
    }

    async fn act(
        deletion: ScheduledDeletion,
        inline_groups: &str,
        edit: serde_json::Value,
        known: Option<bool>,
    ) -> (Outcome, FakeApi, Cache) {
        let refusal = json!({
            "ok": false,
            "error_code": 400,
            "description": "Bad Request: message can't be deleted"
        });
        act_answered(deletion, inline_groups, edit, known, refusal).await
    }

    /// The same, with `delete` as Telegram's answer to every deletion.
    async fn act_answered(
        deletion: ScheduledDeletion,
        inline_groups: &str,
        edit: serde_json::Value,
        known: Option<bool>,
        delete: serde_json::Value,
    ) -> (Outcome, FakeApi, Cache) {
        let api = FakeApi::start(move |method| match method {
            "DeleteMessage" => delete.clone(),
            _ => edit.clone(),
        }).await;
        let db = fresh_db().await;
        let repos = repos(&db);
        let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
        if let Some(may_delete) = known {
            rights::remember_deletion_right(&cache, ChatId(CHAT_ID), may_delete, Duration::from_hours(1)).await;
        }
        let cleanup = CleanupPolicy::new(repos.chats.clone(), cache.clone(), Duration::from_hours(1));
        let config = SelfDestructionConfig {
            mode: DeletionMode::Enabled,
            report: Duration::from_mins(2),
            warning: Duration::from_secs(15),
            inline_groups: inline_groups.parse::<InlineGroups>().expect("couldn't parse the groups"),
            ..Default::default()
        };
        let pacer = Pacer::new(RateLimit::new(0));
        let cleaner = Cleaner {
            bot: &api.bot, pacer: &pacer, repos: &repos, cache: &cache, cleanup: &cleanup, config: &config,
            bot_admin_ttl: Duration::from_hours(1),
        };

        let outcome = cleaner.act(deletion).await;
        (outcome, api, cache)
    }

    fn rate_limited(seconds: u32) -> RequestError {
        RequestError::RetryAfter(teloxide::types::Seconds::from_seconds(seconds))
    }

    fn not_modified() -> serde_json::Value {
        json!({
            "ok": false,
            "error_code": 400,
            "description": "Bad Request: message is not modified: specified new message content and reply markup are exactly the same as a current content and reply markup of the message"
        })
    }

    fn inline_deletion(inline_message_id: String, state: DeletionState) -> ScheduledDeletion {
        ScheduledDeletion {
            id: ScheduledDeletionId::new(1),
            target: DeletionTarget::InlineMessage(InlineMessageId::new(inline_message_id)),
            kind: MessageKind::Inline,
            group: MessageGroup::Report,
            lang_code: LanguageCode::new("en".to_owned()),
            state,
            created_at: Utc::now(),
            attempts: AttemptsCount::new(0),
            timed_out: false,
        }
    }

    /// Message 42 of [`CHAT_ID`].
    fn chat_deletion(kind: MessageKind, state: DeletionState) -> ScheduledDeletion {
        ScheduledDeletion {
            target: DeletionTarget::ChatMessage {
                chat_id: TelegramChatId::from(ChatId(CHAT_ID)),
                message_id: TelegramMessageId::from(MessageId(42)),
            },
            kind,
            ..inline_deletion(inline_message_id_of(CHAT_ID), state)
        }
    }

    fn warning_text() -> String {
        t!("self_destruction.warning", locale = "en", seconds = 15).into_owned()
    }

    fn placeholder_text() -> String {
        t!("self_destruction.placeholder", locale = "en").into_owned()
    }
}
