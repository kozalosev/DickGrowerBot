#[cfg(test)]
#[path = "tests/shrink.rs"]
mod tests;

use std::time::Duration;
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, TimeDelta, Utc};
use crate::domain::primitives::{AttemptsCount, DaysCount, Limit, RateLimit, Ratio};
use domain_types::literal;

/// Tuning for the regular job that shrinks dicks neglected for a while (issue #15), and for the
/// worker that delivers the summaries it owes (issue #154).
#[derive(Clone, Default)]
pub struct RegularShrinkConfig {
    pub ratio: Ratio,
    pub inactivity_days: DaysCount,
    pub ramp_up_days: DaysCount,
    /// Days between two runs.
    pub period_days: DaysCount,
    /// The time of day, in UTC, a run starts at.
    pub start_time: NaiveTime,
    /// How many chats one shrinking statement takes on. It bounds both the rows the statement locks
    /// and the ones a failure costs, so a `/grow` sent at midnight waits behind one batch rather
    /// than behind every stale dick in the database.
    pub batch_size: Limit,
    /// How long the run rests between two batches. Zero runs them back to back, which is what it did
    /// before there was a knob for it. Nothing waits on this job, so the rest costs only a longer
    /// run — and buys back the connections the chats being answered at midnight are queueing for.
    pub batch_delay: Duration,
    /// How many leftover summaries one statement of the nightly cleanup finishes as expired. It
    /// bounds the rows that statement locks and the time it may spend inside `statement_timeout`,
    /// not how much gets cleared: the cleanup repeats until the queue is empty.
    pub expiry_batch_size: Limit,
    /// Whether a run starts as soon as the bot does, besides the scheduled ones.
    pub run_on_startup: bool,
    pub broadcast: BroadcastConfig,
}

/// Tuning for the worker that sends the queued shrink summaries.
#[derive(Clone)]
pub struct BroadcastConfig {
    /// How often the worker looks for the summaries whose time has come.
    pub poll_interval: Duration,
    /// How many summaries one run of the worker claims.
    pub batch_size: Limit,
    /// How many of them it sends at once. What one run gets through is this many messages per round
    /// trip to Telegram, up to `requests_per_sec`; `batch_size` only bounds how much a run claims.
    pub concurrency: Limit,
    /// How many summaries go out in a second; the ones over it wait. Zero leaves them unpaced.
    pub requests_per_sec: RateLimit,
    /// How long a claimed batch stays out of every other worker's reach.
    pub lease: Duration,
    /// The longest a single send may take before the worker gives up on it and moves on. A backstop
    /// against a hang that `BOT_HTTP_TIMEOUT`/`BOT_HTTP_CONNECT_TIMEOUT` don't cover — e.g. a stuck
    /// `Throttle` queue entry, whose wait happens before the HTTP client is even asked to send
    /// anything, so no request-level timeout ever sees it. Without this, one such hang freezes the
    /// whole worker: the tick that owns it never returns, so `ticker.tick()` is never awaited again.
    pub send_timeout: Duration,
    /// How long a summary rests after a failure that is worth another attempt.
    pub retry_delay: Duration,
    /// The longest a summary may rest between two attempts, however many have failed.
    pub max_retry_delay: Duration,
    /// How many attempts a summary gets before the row is marked `failed` and left alone.
    pub max_attempts: AttemptsCount,
    /// How long a finished row is kept before the cleaning process removes it. Zero keeps them for
    /// ever, which is what makes the queue's own history readable.
    pub retention: Duration,
    /// How many of a chat's players the language tally looks at, when the chat has chosen no
    /// language of its own. A tally does not become truer for having every last member in it, and
    /// the whole roll of a large chat is a list the user-service then has to look up in one go.
    pub language_sample: Limit,
}

impl RegularShrinkConfig {
    /// The regular shrink runs only when both knobs are meaningfully set: a positive ratio to lose
    /// and a positive grace period. Either being zero disables the feature — there's no separate flag.
    pub fn enabled(&self) -> bool {
        self.ratio > literal!(Ratio = 0.0) && !self.inactivity_days.is_zero()
    }

    /// Whether the shrink runs on `date`: its day number since 0001-01-01 is a multiple of the period.
    /// A zero period means daily.
    pub fn is_due(&self, date: NaiveDate) -> bool {
        i64::from(date.num_days_from_ce())
            .checked_rem_euclid(i64::from(self.period_days.value()))
            .is_none_or(|rest| rest == 0)
    }

    /// How long to wait from `now` for the next start: today's, if it is still ahead, or tomorrow's.
    pub fn till_next_run(&self, now: DateTime<Utc>) -> Duration {
        let today = self.scheduled_at(now.date_naive());
        let next = if today > now { today } else { today + TimeDelta::days(1) };
        (next - now).to_std()
            .unwrap_or_default()
    }

    /// The moment the run of `date` is scheduled for.
    pub fn scheduled_at(&self, date: NaiveDate) -> DateTime<Utc> {
        date.and_time(self.start_time).and_utc()
    }
}

impl Default for BroadcastConfig {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(5),
            batch_size: Limit::new(200),
            concurrency: Limit::new(16),
            requests_per_sec: RateLimit::new(20),
            lease: Duration::from_mins(5),
            send_timeout: Duration::from_secs(30),
            retry_delay: Duration::from_mins(1),
            max_retry_delay: Duration::from_hours(1),
            max_attempts: AttemptsCount::new(3),
            retention: Duration::from_hours(72),
            language_sample: Limit::new(100),
        }
    }
}
