use std::sync::LazyLock;
use crate::metrics::{render_metrics, DB_POOL_CONNECTIONS_OPENED, DB_POOL_CONNECTION_AGE_SECONDS, DB_POOL_IDLE_SECONDS, TASK_REGULAR_SHRINK};

/// The sqlx pool hook metrics and the tokio task monitors are both registered lazily; this
/// just confirms they actually make it into the `/metrics` output once forced.
#[test]
fn sqlx_and_tokio_task_metrics_are_exported() {
    LazyLock::force(&DB_POOL_CONNECTIONS_OPENED);
    LazyLock::force(&DB_POOL_IDLE_SECONDS);
    LazyLock::force(&DB_POOL_CONNECTION_AGE_SECONDS);
    LazyLock::force(&TASK_REGULAR_SHRINK);
    let rendered = render_metrics();

    for series in [
        "db_pool_connections_opened_total",
        "db_pool_connection_idle_seconds_bucket",
        "db_pool_connection_age_seconds_bucket",
        "tokio_task_instrumented_count{task=\"regular_shrink\"}",
    ] {
        assert!(rendered.contains(series), "{series} is missing from:\n{rendered}");
    }
}

/// A task monitor belongs to `/metrics` only when its task runs in this process. The dashboards
/// would otherwise show flat lines for the half of the pair that is never used: the polling
/// dispatcher under a webhook, or the webhook server while polling.
#[test]
fn a_task_that_was_never_spawned_is_not_exported() {
    LazyLock::force(&TASK_REGULAR_SHRINK);
    let rendered = render_metrics();

    assert!(rendered.contains("task=\"regular_shrink\""), "the collector is not registered at all:\n{rendered}");
    assert!(!rendered.contains("task=\"polling_dispatcher\""), "an unused task is exported:\n{rendered}");
}
