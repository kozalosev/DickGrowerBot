//! Keeping track of what the bot is allowed to do in a chat.
//!
//! Telegram sends a `my_chat_member` update whenever the bot's **own** status somewhere changes —
//! when it is added, promoted or demoted — and that update is in the default set, so it arrives
//! without asking. It is the cheapest and the most accurate source there is, which is why nothing
//! here polls: the bot is told.
//!
//! The one right tracked here is deleting other members' messages.

#[cfg(test)]
#[path = "tests/rights.rs"]
mod tests;

use teloxide::types::{ChatId, ChatMember, ChatMemberKind, ChatMemberUpdated};
use std::time::Duration;
use crate::cache::{Cache, CacheKey};
use crate::config::{AppConfig, InlineRemoval};
use crate::domain::primitives::chat::{ChatIdKind, TelegramChatId};
use crate::errors::flat::flat;
use crate::metrics;
use crate::repo::Repositories;
use crate::instrumentation::{autometrics, span};

/// Keyed by chat, because the right is granted per chat.
#[derive(derive_more::Display)]
#[display("chat:{}:bot_admin", _0.qualified())]
struct BotAdminKey(ChatIdKind);

impl CacheKey for BotAdminKey {}

impl BotAdminKey {
    /// Only ever an id: a right is granted in a chat Telegram named, never in one known by its
    /// instance alone. The kind is spelled out regardless, so that every chat-keyed value reads the
    /// same way and none of them has a rendering of its own to keep in step.
    fn new(chat_id: ChatId) -> Self {
        Self(ChatIdKind::from(chat_id))
    }
}

/// What the cache last knew about the bot's right to delete messages here, or `None` when nothing
/// is known.
pub async fn cached_deletion_right(cache: &Cache, chat_id: ChatId) -> Option<bool> {
    let known = cache.get_flag(BotAdminKey::new(chat_id)).await;
    match known {
        Some(_) => metrics::BOT_ADMIN_LOOKUP.cache_hit(),
        None => metrics::BOT_ADMIN_LOOKUP.miss(),
    }
    known
}

/// Remembers what Telegram said, or showed, about that right, for as long as `ttl`.
pub async fn remember_deletion_right(cache: &Cache, chat_id: ChatId, may_delete: bool, ttl: Duration) {
    cache.set_flag(BotAdminKey::new(chat_id), may_delete, ttl).await
}

/// How an inline message posted into this chat goes. Nothing known counts as a deletion worth
/// trying: a refusal costs one request and is remembered.
pub async fn inline_removal(cache: &Cache, chat_id: ChatId) -> InlineRemoval {
    match cached_deletion_right(cache, chat_id).await {
        Some(false) => InlineRemoval::Shrink,
        _ => InlineRemoval::Delete,
    }
}

/// Records the bot's rights on every change of its own status.
///
/// Not an endpoint. The same update may be the one that adds the bot to a legacy group, and that
/// branch answers with the setup message and consumes it — including when the bot is added as an
/// administrator in one step, which is a single update with no second one to follow. Recorded here
/// instead, before the branches, so nothing depends on which of them wins.
///
/// The value is written on every update rather than only when it differs from the previous one.
/// The question is not whether the right *changed* but whether it is now *known*, and the two come
/// apart exactly where it matters: a bot added to a chat as an ordinary member goes from `left` to
/// `member`, neither of which may delete. Nothing changed, and yet this is the moment the bot is
/// told what it may do there — and the moment it starts answering commands.
///
/// Only a change is worth a log line. `my_chat_member` arrives when the bot is added, promoted,
/// demoted or removed, so the write is rare whatever the bot's traffic.
#[autometrics]
#[span(skip_all, fields(chat_id = upd.chat.id.0))]
pub async fn remember_bot_rights(upd: ChatMemberUpdated, cache: Cache, config: AppConfig, repos: Repositories) {
    let Some(may_delete) = right_to_remember(&upd) else {
        return
    };
    if may_delete != upd.old_chat_member.can_delete_messages() {
        tracing::info!(may_delete, "the bot's rights in the chat have changed");
    }
    remember_deletion_right(&cache, upd.chat.id, may_delete, config.caches.bot_admin).await;

    if may_post_again(&upd) {
        let chat_id = TelegramChatId::from(upd.chat.id);
        // Best-effort: a chat that stays marked merely waits for the next command in it, which is
        // what used to be the only way back.
        match repos.chats.clear_unreachable(&chat_id).await {
            Ok(true) => tracing::info!("the bot may post to the chat again"),
            Ok(false) => {},
            Err(e) => tracing::warn!(error = flat!(e), "couldn't clear the unreachable mark of the chat"),
        }
    }
}

/// Whether this update is the moment the bot regained the right to post here — added back, or
/// un-muted by an administrator. Both arrive as a `my_chat_member` update, which is why nothing has
/// to poll and why waiting for a command in the chat was never the right signal.
fn may_post_again(upd: &ChatMemberUpdated) -> bool {
    !may_post(&upd.old_chat_member) && may_post(&upd.new_chat_member)
}

/// Whether the bot could send a message with that status. Being present is enough for every status
/// but `restricted`, which is the muted one and carries the answer as a field of its own.
pub(crate) fn may_post(member: &ChatMember) -> bool {
    match &member.kind {
        ChatMemberKind::Restricted(restricted) => restricted.is_member && restricted.can_send_messages,
        kind => kind.is_present(),
    }
}

/// What to remember for this update, or `None` for a chat nothing is ever cleaned up in.
fn right_to_remember(upd: &ChatMemberUpdated) -> Option<bool> {
    (!upd.chat.is_private()).then(|| upd.new_chat_member.can_delete_messages())
}
