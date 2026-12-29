//! Keeping two answers to the same battle offer from being processed at once.
//!
//! The lock goes through the store rather than a set of this process's own. One instance of the bot
//! is served either way; the difference only shows with a second, which would see nothing of the
//! first one's locks and accept an attack it was already resolving.
//!
//! The value under the key is the token of whoever holds it, which is what makes the release safe:
//! a handler that outran the lifetime has already lost the lock, and must not take away the hold
//! that replaced it.
//!
//! There is no way to switch this off. It is not a feature but a guard against answering one offer
//! twice, and the store it needs is always there: [`Cache::or_local`] gives one even where an
//! operator turned the caching off.

#[cfg(test)]
#[path = "tests/locks.rs"]
mod tests;

use std::time::Duration;
use derive_more::Display;
use crate::cache::{Cache, CacheKey, LockToken};
use crate::domain::primitives::{Bet, UserId};
use crate::domain::primitives::chat::{InlineMessageId, TelegramChatId, TelegramMessageId};
use crate::handlers::utils::callbacks::NewLayoutValue;
use crate::metrics;
use crate::repo::DeletionTarget;

/// Identifies a battle offer, whichever of its buttons was pressed.
#[derive(Clone, Display)]
#[display("{initiator}:{bet}:{timestamp}")]
pub struct OfferKey {
    pub initiator: UserId,
    pub bet: Bet,
    pub timestamp: NewLayoutValue<i64>,
}

/// Keyed by the offer, because that is what may only be answered once.
#[derive(Clone, Display)]
#[display("lock:pvp:{_0}")]
pub struct BattleLockKey(OfferKey);

impl CacheKey for BattleLockKey {}

/// Keyed by the message and not by the offer: Telegram may post a cached inline result again, with
/// the same offer on a new message.
#[derive(Display)]
enum RefusedOfferKey<'a> {
    #[display("pvp:refused:{_0}:{_1}")]
    ChatMessage(&'a TelegramChatId, &'a TelegramMessageId),
    #[display("pvp:refused:{_0}")]
    InlineMessage(&'a InlineMessageId),
}

impl CacheKey for RefusedOfferKey<'_> {}

impl<'a> From<&'a DeletionTarget> for RefusedOfferKey<'a> {
    fn from(offer: &'a DeletionTarget) -> Self {
        match offer {
            DeletionTarget::ChatMessage { chat_id, message_id } => Self::ChatMessage(chat_id, message_id),
            DeletionTarget::InlineMessage(id) => Self::InlineMessage(id),
        }
    }
}

#[derive(Clone)]
pub struct BattleLocks {
    cache: Cache,
    ttl: Duration,
}

impl BattleLocks {
    pub fn new(cache: &Cache, ttl: Duration) -> Self {
        Self { cache: cache.or_local(), ttl }
    }

    /// Takes the lock on this battle, or answers `None` when somebody else holds it.
    pub async fn try_lock(&self, offer: OfferKey) -> Option<BattleGuard> {
        let key = BattleLockKey(offer);
        match self.cache.lock(key.clone(), self.ttl).await {
            Some(token) => {
                tracing::debug!(key = %key, "taking a lock guard");
                Some(BattleGuard { cache: self.cache.clone(), key, token })
            }
            None => {
                metrics::PVP_DOUBLE_ATTACKS_BLOCKED.inc();
                tracing::debug!(key = %key, "a double attack was blocked");
                None
            }
        }
    }

    /// Remembers that the offer on this message was called off, for a press from a screen that still
    /// shows its buttons.
    pub async fn remember_refusal(&self, offer: &DeletionTarget) {
        self.cache.set_flag(RefusedOfferKey::from(offer), true, self.ttl).await
    }

    pub async fn is_refused(&self, offer: &DeletionTarget) -> bool {
        self.cache.get_flag(RefusedOfferKey::from(offer)).await.unwrap_or_default()
    }
}

/// Frees the lock when the handler is done with it. The lifetime the key was taken for is only the
/// backstop for a guard that never gets to run — a process killed mid-battle.
///
/// It frees its own hold and not merely the key. A handler that outlives the lifetime has already
/// lost the lock to whoever asked next, and taking that one away would let a third answer in while
/// the second is still being resolved — the very thing the guard is here for.
pub struct BattleGuard {
    cache: Cache,
    key: BattleLockKey,
    token: LockToken,
}

impl Drop for BattleGuard {
    fn drop(&mut self) {
        tracing::debug!(key = %self.key, "dropping the lock guard");
        let (cache, key, token) = (self.cache.clone(), self.key.clone(), self.token.clone());
        tokio::spawn(async move {
            if !cache.unlock(key.clone(), &token).await {
                tracing::warn!(key = %key, "the battle outlived its lock, so somebody else may be resolving it");
            }
        });
    }
}
