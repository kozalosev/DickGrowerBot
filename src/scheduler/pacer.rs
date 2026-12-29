#[cfg(test)]
#[path = "tests/pacer.rs"]
mod tests;

use std::num::NonZeroU32;
use std::time::Duration;
use governor::{DefaultDirectRateLimiter, Quota, RateLimiter};
use crate::domain::primitives::{Limit, RateLimit};

/// What a paced batch's lease allows on top of the time its requests are spaced over: the round
/// trips of the last of them, and the writes that record their outcomes.
const LEASE_MARGIN: Duration = Duration::from_mins(1);

/// Holds a worker's requests to Telegram to a rate: the ones over it wait rather than fail.
pub(super) struct Pacer(Option<(DefaultDirectRateLimiter, NonZeroU32)>);

impl Pacer {
    /// Zero leaves the requests unpaced. Up to a second's worth may go at once after a quiet spell.
    pub(super) fn new(per_sec: RateLimit) -> Self {
        let limiter = NonZeroU32::new(per_sec.value())
            .map(|rate| (RateLimiter::direct(Quota::per_second(rate)), rate));
        Self(limiter)
    }

    /// Waits until the next request may go.
    pub(super) async fn ready(&self) {
        if let Some((limiter, _)) = &self.0 {
            limiter.until_ready().await;
        }
    }

    /// The lease for a batch of `batch_size` rows, each taking up to `requests_per_row`: the
    /// configured one, stretched where the pace would spread the batch's requests past it, so that
    /// no row is claimed again while it is acted on.
    pub(super) fn lease(&self, batch_size: Limit, requests_per_row: u64, configured: Duration) -> Duration {
        let Some((_, rate)) = &self.0 else {
            return configured
        };
        let requests = u64::from(batch_size.value()) * requests_per_row;
        let paced = Duration::from_secs(requests) / rate.get();
        configured.max(paced + LEASE_MARGIN)
    }
}
