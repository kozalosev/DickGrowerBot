#[cfg(test)]
#[path = "tests/runtime.rs"]
mod tests;

use std::sync::LazyLock;
use tokio_metrics_collector::TaskMonitor;
use domain_types::traits::SaturatingInto;
use super::primitives::REGISTRY;

static TASK_COLLECTOR_REGISTERED: LazyLock<()> = LazyLock::new(|| {
    REGISTRY.register(Box::new(tokio_metrics_collector::default_task_collector()))
        .unwrap_or_else(|e| panic!("unable to register the tokio task collector: {e}"));
});

/// Registers the live sqlx pool gauges (`db_pool_size`, `db_pool_idle_connections`), read directly
/// from `pool` at scrape time rather than polled on an interval. Call once `db_conn` is available.
pub fn register_db_pool_collector(pool: sqlx::Pool<sqlx::Postgres>) {
    REGISTRY.register(Box::new(DbPoolCollector::new(pool)))
        .unwrap_or_else(|e| panic!("unable to register the db pool collector: {e}"));
}

pub fn task_monitor(label: &'static str) -> TaskMonitor {
    LazyLock::force(&TASK_COLLECTOR_REGISTERED);
    let monitor = TaskMonitor::new();
    tokio_metrics_collector::default_task_collector()
        .add(label, monitor.clone())
        .unwrap_or_else(|e| panic!("unable to register the {label} task monitor: {e}"));
    monitor
}

/// Reads `pool.size()`/`pool.num_idle()` live at scrape time — no persistent metric state of its
/// own, so its `Desc`s are built once and its `MetricFamily`s are rebuilt on every `collect()`.
struct DbPoolCollector {
    pool: sqlx::Pool<sqlx::Postgres>,
    size_desc: prometheus::core::Desc,
    idle_desc: prometheus::core::Desc,
}

impl DbPoolCollector {
    #[allow(clippy::disallowed_types, reason = "prometheus takes a std map")]
    fn new(pool: sqlx::Pool<sqlx::Postgres>) -> Self {
        let size_desc = prometheus::core::Desc::new(
            "db_pool_size".to_owned(),
            "current number of connections in the sqlx pool (in use + idle)".to_owned(),
            vec![], std::collections::HashMap::new())
            .expect("invalid db_pool_size desc");
        let idle_desc = prometheus::core::Desc::new(
            "db_pool_idle_connections".to_owned(),
            "current number of idle connections in the sqlx pool".to_owned(),
            vec![], std::collections::HashMap::new())
            .expect("invalid db_pool_idle_connections desc");
        Self { pool, size_desc, idle_desc }
    }
}

impl prometheus::core::Collector for DbPoolCollector {
    fn desc(&self) -> Vec<&prometheus::core::Desc> {
        vec![&self.size_desc, &self.idle_desc]
    }

    fn collect(&self) -> Vec<prometheus::proto::MetricFamily> {
        let size = prometheus::IntGauge::new("db_pool_size", "current number of connections in the sqlx pool (in use + idle)")
            .expect("invalid db_pool_size gauge");
        size.set(i64::from(self.pool.size()));
        let idle = prometheus::IntGauge::new("db_pool_idle_connections", "current number of idle connections in the sqlx pool")
            .expect("invalid db_pool_idle_connections gauge");
        idle.set(self.pool.num_idle().saturating_into());

        let mut out = size.collect();
        out.extend(idle.collect());
        out
    }
}
