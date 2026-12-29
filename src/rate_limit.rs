//! Keeping one user, or one chat, from spending the bot's whole allowance of Telegram requests.
//!
//! Two counters per request, each in a fixed window: the sender's and the chat's. The one that has
//! gone further past its limit decides. The counters live in the store, which [`Cache::or_local`]
//! guarantees even where caching is turned off; a store that can't be asked lets the request
//! through, since refusing everybody is worse than letting a flood in.

#[cfg(test)]
#[path = "tests/rate_limit.rs"]
mod tests;

use std::time::Duration;
use derive_more::Display;
use crate::cache::{Cache, CacheKey};
use crate::config::{CommandSpamLimit, RateLimitConfig};
use crate::domain::primitives::chat::ChatIdKind;
use crate::domain::primitives::{RateLimit, UserId};
use crate::metrics::{self, ThresholdCurve};

/// What becomes of a request over the limit, from the mildest to the harshest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Exceeded {
    /// Still worth telling why nothing else happens.
    Warn,
    /// Already told, so dropped without a word.
    Ignore,
}

#[derive(Clone)]
pub struct RateLimiter {
    cache: Cache,
    config: RateLimitConfig,
}

impl RateLimiter {
    pub fn new(cache: &Cache, config: RateLimitConfig) -> Self {
        Self { cache: cache.or_local(), config }
    }

    /// How long a window lasts, which is also how long Telegram may keep an answer to a request
    /// that went over it.
    pub fn window(&self) -> Duration {
        self.config.window
    }

    /// Counts one request against each counter that applies and answers with the harsher verdict,
    /// or `None` while both are within their limits.
    pub async fn hit(&self, uid: Option<UserId>, chat: Option<ChatIdKind>) -> Option<Exceeded> {
        let window = self.config.window;
        let (user, chat) = futures::join!(
            self.count(uid.map(UserKey), self.config.user, window, &metrics::RATE_LIMIT_USER_WINDOWS),
            self.count(chat.map(ChatKey), self.config.chat, window, &metrics::RATE_LIMIT_CHAT_WINDOWS),
        );
        user.max(chat)
    }

    /// Counts one promo code attempt against its user.
    pub async fn promo_exceeded(&self, uid: UserId) -> Option<Exceeded> {
        let CommandSpamLimit { requests: limit, window } = self.config.commands.promo;
        self.count(Some(PromoKey(uid)), limit, window, &metrics::PROMO_ATTEMPT_USERS).await
    }

    /// How long a user waits at most once the promo limit is reached.
    pub fn promo_window(&self) -> Duration {
        self.config.commands.promo.window
    }

    /// Counts a bare `/start` against its chat and tells whether it went over the limit.
    pub async fn start_exceeded(&self, chat: ChatIdKind) -> bool {
        let CommandSpamLimit { requests: limit, window } = self.config.commands.start;
        if limit.is_zero() {
            return false
        }
        self.cache.increment(StartKey(chat), window)
            .await
            .is_some_and(|count| count > u64::from(limit.value()))
    }

    async fn count(
        &self,
        key: Option<impl CacheKey>,
        limit: RateLimit,
        window: Duration,
        curve: &ThresholdCurve,
    ) -> Option<Exceeded> {
        let key = key?;
        if limit.is_zero() {
            return None
        }
        let count = self.cache.increment(key, window).await?;
        curve.observe(count);
        let limit = u64::from(limit.value());
        let warnings = u64::from(self.config.warnings.value());
        if count <= limit {
            None
        } else if count <= limit.saturating_add(warnings) {
            Some(Exceeded::Warn)
        } else {
            Some(Exceeded::Ignore)
        }
    }
}

#[derive(Display)]
#[display("ratelimit:user:{_0}")]
struct UserKey(UserId);

impl CacheKey for UserKey {}

#[derive(Display)]
#[display("ratelimit:chat:{}", _0.qualified())]
struct ChatKey(ChatIdKind);

impl CacheKey for ChatKey {}

#[derive(Display)]
#[display("ratelimit:start:{}", _0.qualified())]
struct StartKey(ChatIdKind);

impl CacheKey for StartKey {}

#[derive(Display)]
#[display("ratelimit:promo:user:{_0}")]
struct PromoKey(UserId);

impl CacheKey for PromoKey {}
