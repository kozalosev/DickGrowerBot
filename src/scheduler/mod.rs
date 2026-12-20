mod shrink;
mod deletions;
mod broadcasts;

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::time::Duration;
use futures::FutureExt;
use teloxide::RequestError;
use domain_types::traits::SaturatingInto;
use crate::cache::Cache;
use crate::cleanup::CleanupPolicy;
use crate::config::{AppConfig, ThrottledBot};
use crate::domain::primitives::AttemptsCount;
use crate::errors::flat::flat;
use crate::metrics;
use crate::telegram_backoff::TelegramBackoff;
use crate::repo::Repositories;
use crate::topics::TopicPolicy;
use crate::users::LanguageService;
use shrink::run_regular_shrink;
use deletions::{clean_finished_deletions, run_pending_deletions, Pacer};
use broadcasts::{clean_finished_broadcasts, run_pending_broadcasts, BroadcastDeps};

/// How often the depth of the queues is published.
///
/// A constant rather than a variable, on the same grounds as the cache's sweep interval: it decides
/// only how fresh a gauge is, not whether anything works. It is deliberately far longer than either
/// worker's poll interval — counting a queue is a scan of its whole pending index, and at a few
/// hundred thousand rows doing that every five seconds costs more than the work being measured.
const QUEUE_GAUGE_INTERVAL: Duration = Duration::from_mins(1);

const SECONDS_PER_DAY: i64 = 24 * 60 * 60;

/// Spawns a detached, best-effort task that runs the regular shrink at `REGULAR_SHRINK_TIME` (UTC),
/// once every `REGULAR_SHRINK_PERIOD_DAYS` days. No-op when the feature is disabled. The run itself
/// isn't persisted — a restart just waits for the next start; failures are logged and never abort
/// the loop.
///
/// What the run produces *is* persisted: the summaries it owes are rows, written by the same
/// statement that shrank the dicks, so nothing here has to survive for a chat to be notified.
pub fn spawn_regular_shrink(repos: Repositories, config: AppConfig) {
    if !config.regular_shrink.enabled() {
        tracing::info!("the regular shrink is disabled (set REGULAR_SHRINK_RATIO and REGULAR_SHRINK_INACTIVITY_DAYS to enable it)");
        if config.regular_shrink.run_on_startup {
            tracing::warn!(variable = "REGULAR_SHRINK_RUN_ON_STARTUP", "the variable is set, but the regular shrink is disabled, so nothing runs");
        }
        return;
    }
    let period_days = config.regular_shrink.period_days;
    metrics::REGULAR_SHRINK_PERIOD.set(i64::from(period_days.value()) * SECONDS_PER_DAY);
    tracing::info!(batch_size = %config.regular_shrink.batch_size, ratio = %config.regular_shrink.ratio,
        inactivity_days = %config.regular_shrink.inactivity_days, %period_days,
        start_time = %config.regular_shrink.start_time, "the regular shrink scheduler has started");
    tokio::spawn(metrics::TASK_REGULAR_SHRINK.instrument(async move {
        // A failed run is logged and forgotten: the next start tries again, and one bad day
        // must not stop the scheduler for good.
        let run = || async {
            run_regular_shrink(repos.clone(), config.clone())
                .await
                .unwrap_or_else(|e| tracing::error!(error = flat!(e), "the regular shrink run failed"))
        };
        // Puts the feature into effect at once instead of hours later. Re-running the same day is
        // harmless: nothing here touches `updated_at`, so the repeat picks the same victims and
        // aborts on Stale_Dick_Shrinks' primary key, rolling the length change back with it.
        if config.regular_shrink.run_on_startup {
            tracing::warn!(variable = "REGULAR_SHRINK_RUN_ON_STARTUP", "the variable is set, running the regular shrink right now");
            resilient(run()).await;
        }
        loop {
            let till_next_run = config.regular_shrink.till_next_run(chrono::Utc::now());
            tracing::debug!(sleeping_for = ?till_next_run, "waiting for the next shrink run");
            tokio::time::sleep(till_next_run).await;

            if !config.regular_shrink.is_due(chrono::Utc::now().date_naive()) {
                tracing::debug!("not a shrink day");
                continue
            }
            resilient(run()).await;
        }
    }));
}

/// Spawns the task that sends the shrink summaries the chats are owed. No-op when the regular shrink
/// is disabled, since nothing would ever write a row.
///
/// Unlike the shrink above, this one survives a restart: what it acts on are rows, and the tick
/// after the restart claims every summary that fell due meanwhile — which is what makes a broadcast
/// to a few hundred thousand chats possible at all.
pub fn spawn_broadcast_worker(
    bot: ThrottledBot,
    repos: Repositories,
    language_service: LanguageService,
    topics: TopicPolicy,
    cache: Cache,
    config: AppConfig,
) {
    if !config.regular_shrink.enabled() {
        return;
    }
    // Published so that a graph of the batch size can be read against the limit it may reach,
    // instead of against a number written into the dashboard.
    metrics::REGULAR_SHRINK_BROADCAST_BATCH_LIMIT.set(i64::from(config.regular_shrink.broadcast.batch_size));
    tracing::info!(poll_interval = ?config.regular_shrink.broadcast.poll_interval,
        batch_size = %config.regular_shrink.broadcast.batch_size,
        concurrency = %config.regular_shrink.broadcast.concurrency,
        "the shrink broadcast worker has started");
    tokio::spawn(metrics::TASK_REGULAR_SHRINK_BROADCAST.instrument(async move {
        let mut ticker = paced(config.regular_shrink.broadcast.poll_interval);
        loop {
            ticker.tick().await;
            // Set before any work of the tick, not after: a tick stuck inside claim_due or a send
            // must stop moving this forward, which is the whole point of a heartbeat.
            metrics::REGULAR_SHRINK_BROADCAST_LAST_TICK_TIMESTAMP.set(chrono::Utc::now().timestamp());

            // A failed tick is logged and forgotten: the rows are still there, and the next tick
            // picks them up. Only the count is skipped, as it comes from the same database.
            resilient(async {
                let deps = BroadcastDeps {
                    bot: &bot, repos: &repos, language_service: &language_service,
                    topics: &topics, cache: &cache, config: &config,
                };
                if let Err(e) = run_pending_broadcasts(deps).await {
                    tracing::error!(error = flat!(e), "a shrink broadcast run failed");
                }
            }).await;
        }
    }));
}

/// Spawns the task that clears the finished rows out of the broadcast queue's table. Separate from
/// the worker so that the history of what it did can be kept (and read) for as long as the
/// retention says — zero keeps it for ever, which is what to set while debugging the worker itself.
pub fn spawn_broadcast_cleaner(repos: Repositories, config: AppConfig) {
    let retention = config.regular_shrink.broadcast.retention;
    if !config.regular_shrink.enabled() {
        return;
    }
    if retention.is_zero() {
        tracing::info!(variable = "REGULAR_SHRINK_BROADCAST_TABLE_CLEANING_DELAY",
            "the finished shrink summaries are kept for ever");
        return;
    }
    tracing::info!(?retention, "the shrink broadcast cleaner has started");
    tokio::spawn(metrics::TASK_REGULAR_SHRINK_BROADCAST_CLEANING.instrument(async move {
        // Runs as often as it keeps, so a row lives between one and two retention periods. There's
        // nothing to gain from looking more often: nothing becomes stale in between.
        let mut ticker = paced(retention);
        loop {
            ticker.tick().await;

            resilient(async {
                clean_finished_broadcasts(&repos, retention).await
                    .unwrap_or_else(|e| tracing::error!(error = flat!(e), "the cleaning of the finished shrink summaries failed"));
            }).await;
        }
    }));
}

/// Spawns the task that removes the messages whose self-destruction has come due. No-op when every
/// group is permanent. Unlike the two schedulers above, this one survives a restart: the messages
/// it acts on are rows, and the tick after the restart finds every one that fell due meanwhile.
pub fn spawn_deletion_worker(
    bot: ThrottledBot,
    repos: Repositories,
    cache: Cache,
    config: AppConfig,
    telegram_backoff: TelegramBackoff,
) {
    let self_destruction = config.self_destruction;
    let bot_admin_ttl = config.caches.bot_admin;
    let cleanup = CleanupPolicy::new(repos.chats.clone(), cache.clone(), config.caches.chat_cleanup);
    if !self_destruction.enabled() {
        tracing::info!("the self-destruction of messages is disabled (set the MSG_SELFDESTRUCT_DELAY_* variables to enable it)");
        return;
    }
    // Published so that a graph of the batch size can be read against the limit it may reach,
    // instead of against a number written into the dashboard.
    metrics::SELF_DESTRUCTION_BATCH_LIMIT.set(i64::from(self_destruction.batch_size));
    let pacer = Pacer::new(self_destruction.requests_per_sec);
    let lease = pacer.lease(self_destruction.batch_size, self_destruction.lease);
    let stretched = lease > self_destruction.lease;
    metrics::SELF_DESTRUCTION_LEASE_STRETCHED.set(i64::from(stretched));
    if stretched {
        tracing::warn!(configured = ?self_destruction.lease, ?lease,
            "the self-destruction lease is too short for a batch at the configured pace and was stretched");
    }
    tracing::info!(poll_interval = ?self_destruction.poll_interval, batch_size = %self_destruction.batch_size,
        concurrency = %self_destruction.concurrency, requests_per_sec = %self_destruction.requests_per_sec,
        ?lease, mode = %self_destruction.mode, "the self-destruction worker has started");
    tokio::spawn(metrics::TASK_SELF_DESTRUCTION.instrument(async move {
        // Only a stalled worker can let a message outlive Telegram's limit, and a restart ends that.
        // Done before the first claim, which would otherwise hand out the dead rows first.
        deletions::expire_stale(&repos, &self_destruction).await;

        let mut ticker = paced(self_destruction.poll_interval);
        loop {
            ticker.tick().await;
            // Set before any work of the tick: one stuck inside claim_due or a request must stop
            // moving this forward.
            metrics::SELF_DESTRUCTION_LAST_TICK_TIMESTAMP.set(chrono::Utc::now().timestamp());
            // The due rows wait for the first tick after the pause.
            if telegram_backoff.is_backing_off() {
                continue
            }

            // A failed tick is logged and forgotten: the rows are still there, and the next tick
            // picks them up. Only the count is skipped, as it comes from the same database.
            resilient(async {
                if let Err(e) = run_pending_deletions(&bot, &pacer, &repos, &cache, &cleanup, &self_destruction, bot_admin_ttl).await {
                    tracing::error!(error = flat!(e), "a self-destruction run failed");
                }
            }).await;
        }
    }));
}

/// Spawns the task that clears the finished rows out of the queue's table. Separate from the worker
/// so that the history of what it did can be kept (and read) for as long as the retention says —
/// zero keeps it for ever, which is what to set while debugging the worker itself.
pub fn spawn_deletion_cleaner(repos: Repositories, config: AppConfig) {
    let retention = config.self_destruction.retention;
    if !config.self_destruction.enabled() {
        return;
    }
    if retention.is_zero() {
        tracing::info!(variable = "MSG_SELFDESTRUCT_TABLE_CLEANING_DELAY",
            "the finished self-destructions are kept for ever");
        return;
    }
    tracing::info!(?retention, "the self-destruction cleaner has started");
    tokio::spawn(metrics::TASK_SELF_DESTRUCTION_CLEANING.instrument(async move {
        // Runs as often as it keeps, so a row lives between one and two retention periods. There's
        // nothing to gain from looking more often: nothing becomes stale in between.
        let mut ticker = paced(retention);
        loop {
            ticker.tick().await;

            resilient(async {
                clean_finished_deletions(&repos, retention).await
                    .unwrap_or_else(|e| tracing::error!(error = flat!(e), "the cleaning of the finished self-destructions failed"));
            }).await;
        }
    }));
}

/// Spawns the task that publishes how deep the two queues are.
///
/// A task of its own rather than a line at the end of each worker's tick: what the workers do and
/// how often a gauge is worth refreshing are different questions, and answering them together tied
/// three table scans to a five-second poll interval — day and night, whether or not either queue had
/// anything in it.
///
/// It runs whatever the features say. Both gauges read tables that exist regardless, a disabled
/// feature simply reports zero, and a gauge that stops being published is indistinguishable from a
/// worker that died — which is what the alerts are watching for.
pub fn spawn_queue_reporter(repos: Repositories, config: AppConfig) {
    tokio::spawn(async move {
        let mut ticker = paced(QUEUE_GAUGE_INTERVAL);
        loop {
            ticker.tick().await;

            resilient(report_queues(&repos, &config)).await;
        }
    });
}

/// A ticker that puts `period` *between* the runs rather than between their start times.
///
/// `tokio`'s default is `Burst`: a tick that overran its period is followed immediately by as many
/// more as were missed, with no pause at all. That is the wrong answer for every loop here — they
/// overrun precisely when the database or Telegram is already struggling, and catching up is the one
/// thing that makes it worse. `Delay` lets a slow run simply push the next one back.
///
/// Nothing is lost by it. None of these loops counts its ticks; each one asks what is due now, so a
/// tick that never happens is a tick with nothing left to do.
fn paced(period: Duration) -> tokio::time::Interval {
    let mut ticker = tokio::time::interval(period);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker
}

/// Runs one tick of a scheduler loop without letting a panic inside it kill the whole task.
///
/// Every scheduler here is a fire-and-forget `tokio::spawn` with no `JoinHandle` kept anywhere, so
/// a panic that unwinds past the loop ends the task for good — silently, since nothing awaits it
/// to notice. The panic itself is already logged and counted by the process-wide hook installed in
/// `observability::install_panic_hook`; this only stops it from unwinding any further, so the loop
/// gets another tick instead of dying with nothing but a stale heartbeat to show for it.
///
/// `AssertUnwindSafe` is what makes this compile: the futures here borrow `Repositories`,
/// `ThrottledBot` and the like across an `.await`, none of which the compiler can prove safe to
/// resume after a panic. Nothing here holds a lock that could be left half-updated by one — the
/// state that matters (the database, Redis) lives outside this process — so asserting it is safe
/// in practice.
async fn resilient<F: Future<Output = ()>>(tick: F) {
    if AssertUnwindSafe(tick).catch_unwind().await.is_err() {
        tracing::warn!("a scheduler tick panicked; the loop continues regardless");
    }
}

/// How long a row rests before the next attempt: the base delay doubled once per failure it already
/// has, up to `max`. A chat that answers slowly is asked less and less often, instead of at a steady
/// beat for as many attempts as it is given.
fn backoff(base: Duration, failures: AttemptsCount, max: Duration) -> Duration {
    let factor = 1u32.checked_shl(failures.value()).unwrap_or(u32::MAX);
    base.saturating_mul(factor).min(max)
}

/// Whether the request failed before reaching Telegram. That says nothing about the request
/// itself, so trying it again costs no attempt.
///
/// Only a failed connection qualifies: a request that timed out may have been carried out, and one
/// that keeps doing so must still run out of attempts.
fn never_reached_telegram(error: &RequestError) -> bool {
    matches!(error, RequestError::Network(e) if e.is_connect())
}

/// Publishes what the alerts read: the depth of both queues, and when the last shrink was.
///
/// Only these, and only because vmalert reads Prometheus and cannot ask the database itself.
/// Everything a human looks at — which chats failed and why, the states over time — is a panel over
/// the queue tables instead, which costs nothing when nobody is looking at it.
///
/// The day of the last shrink is a gauge rather than a counter because it has to survive a restart:
/// a counter incremented once a day reads zero both when nothing happened and when nobody scraped
/// it in time, and there is no telling those apart afterwards.
///
/// A failure here loses one sample of a gauge and nothing else — the queues, the rows and the
/// workers are untouched, and the next tick publishes again — so it is a `warn`. A database that is
/// down has already been reported by the run that failed.
async fn report_queues(repos: &Repositories, config: &AppConfig) {
    match repos.broadcasts.count_pending().await {
        Ok(pending) => metrics::REGULAR_SHRINK_BROADCAST_PENDING.set(pending.saturating_into()),
        Err(e) => tracing::warn!(error = flat!(e), "couldn't count the pending shrink summaries"),
    }
    match repos.shrinks.get_last_shrink_timestamp().await {
        Ok(Some(at)) => {
            let scheduled_at = config.regular_shrink.scheduled_at(at.date_naive());
            metrics::REGULAR_SHRINK_LAST_RUN_TIMESTAMP.set(scheduled_at.timestamp())
        },
        Ok(None) => {},
        Err(e) => tracing::warn!(error = flat!(e), "couldn't read the time of the last shrink"),
    }
    match repos.deletions.count_pending().await {
        Ok(pending) => metrics::SELF_DESTRUCTION_PENDING.set(pending.saturating_into()),
        Err(e) => tracing::warn!(error = flat!(e), "couldn't count the pending self-destructions"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX: Duration = Duration::from_hours(1);

    #[test]
    fn the_back_off_doubles_with_every_failure() {
        let base = Duration::from_mins(1);
        assert_eq!(backoff(base, AttemptsCount::new(0), MAX), Duration::from_mins(1));
        assert_eq!(backoff(base, AttemptsCount::new(1), MAX), Duration::from_mins(2));
        assert_eq!(backoff(base, AttemptsCount::new(2), MAX), Duration::from_mins(4));
        assert_eq!(backoff(base, AttemptsCount::new(3), MAX), Duration::from_mins(8));
    }

    #[test]
    fn the_back_off_never_grows_past_its_cap() {
        let base = Duration::from_mins(1);
        assert_eq!(backoff(base, AttemptsCount::new(30), MAX), MAX);
        // The shift that would overflow must give the cap, not a wrapped-around delay of nothing.
        assert_eq!(backoff(base, AttemptsCount::new(u32::MAX), MAX), MAX);
    }

    #[tokio::test]
    async fn a_refused_connection_never_reached_telegram() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("couldn't bind a port");
        let address = listener.local_addr().expect("couldn't read the address");
        drop(listener);

        let client = reqwest::Client::builder()
            .no_proxy()
            .build().expect("couldn't build the client");

        let error = client.get(format!("http://{address}")).send().await.expect_err("nothing listens there");
        assert!(never_reached_telegram(&RequestError::Network(error.into())));
    }

    /// A request that timed out may have been carried out, so it still counts as an attempt.
    #[tokio::test]
    async fn a_timed_out_request_may_have_reached_telegram() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("couldn't bind a port");
        let address = listener.local_addr().expect("couldn't read the address");
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(100))
            .build().expect("couldn't build the client");

        let error = client.get(format!("http://{address}")).send().await.expect_err("nothing ever answers");
        assert!(!never_reached_telegram(&RequestError::Network(error.into())));
        drop(listener);
    }

    #[test]
    fn an_answer_from_telegram_is_not_a_connection_failure() {
        let api = RequestError::Api(teloxide::ApiError::MessageToDeleteNotFound);
        assert!(!never_reached_telegram(&api));
    }
}
