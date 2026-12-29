use prometheus::{IntGaugeVec, Opts};
use super::macros::counter_set;
use super::primitives::register;

counter_set! {
    pub struct UserServiceCounters by "source" {
        /// A `get()` resolution served from the local TTL cache.
        cache_hit => "cache",
        /// A `get()` resolution that hit the network (an actual gRPC request).
        request_sent => "sent",
    }
}

counter_set! {
    /// A pair of counters for a read-through cache: where each lookup was answered from.
    pub struct CacheSourceCounters by "source" {
        /// A lookup served from the local TTL cache.
        cache_hit => "cache",
        /// A lookup that hit the database.
        db_query => "db",
    }
}

counter_set! {
    /// Whether a cache knew the answer. A miss is not a failure: the caller does the work itself.
    pub struct CacheLookupCounters by "source" {
        /// The cache knew the answer.
        cache_hit => "cache",
        /// It didn't, so the caller did the work instead.
        miss => "miss",
    }
}

counter_set! {
    /// Where a proactive broadcast got its language.
    pub struct BroadcastLanguageCounter by "source" {
        /// The chat has a language of its own.
        decided_by_chat => "chat",
        /// The players' own languages decided it.
        decided_by_tally => "tally",
        /// Neither did, so English was used.
        defaulted => "default",
    }
}

/// What a startup check found, by the kind of check.
pub struct StartupVerificationGauge(IntGaugeVec);

/// A check made once at startup, named by what its failure means.
#[derive(Clone, Copy, derive_more::Display)]
pub enum StartupCheck {
    #[display("support_chat_unusable")]
    SupportChat,
}

impl StartupVerificationGauge {
    pub fn new(name: &str, help: &str) -> Self {
        Self(register(name, IntGaugeVec::new(Opts::new(name, help), &["kind"])))
    }

    pub fn report(&self, check: StartupCheck, failed: bool) {
        self.0.with_label_values(&[&check.to_string()]).set(failed.into())
    }
}
