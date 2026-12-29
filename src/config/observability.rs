use std::time::Duration;
use domain_types::literal;
use crate::config::env::{get_env_value_or_default, get_optional_env_string};
use crate::config::{env_duration, env_value, secs};
use crate::domain::primitives::{Limit, Ratio};

pub const TRACES_ENDPOINT_VAR: &str = "OTEL_EXPORTER_OTLP_ENDPOINT";
pub const LOGS_ENDPOINT_VAR: &str = "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT";

/// How much of what is written ever becomes a span, before the sampler is even asked.
///
/// `sqlx` is off because it logs every finished query, and a query is the leaf of nearly every span
/// here: at `trace` one broadcast tick alone turns a few hundred sends into tens of thousands of
/// events. The bot's own per-item spans sit at `debug` for the same reason, so raising this to
/// `debug` is what brings them back while a scheduler is being looked into.
const DEFAULT_SPAN_FILTER: &str = "info,h2=off,hyper=off,tower=off,teloxide=info,reqwest=info,sqlx=off";

/// Where the spans and the log records are exported, and how much of them. The console and the
/// verbosity of the records follow `RUST_LOG`, which `tracing_subscriber` reads itself.
pub struct ObservabilityConfig {
    /// Where the spans go, over gRPC. Nothing means they are not exported.
    pub traces_endpoint: Option<String>,
    /// Where the log records go, over HTTP: the full URL, e.g.
    /// `http://victoria-logs:9428/insert/opentelemetry/v1/logs`. Nothing means the console only.
    pub logs_endpoint: Option<String>,
    /// The verbosity of the spans, which `RUST_LOG` does not reach. See [`DEFAULT_SPAN_FILTER`].
    pub span_filter: String,
    /// The share of traces kept. The default keeps everything, so setting nothing changes nothing.
    pub sample_ratio: Ratio,
    pub span_batch: SpanBatchConfig,
}

/// How the spans wait to be sent. The SDK's stock queue of 2048 is smaller than a single broadcast
/// tick, so the spans of a busy minute were dropped before the exporter thread woke up.
pub struct SpanBatchConfig {
    pub queue_size: Limit,
    pub batch_size: Limit,
    pub delay: Duration,
}

impl ObservabilityConfig {
    pub fn from_env() -> Self {
        Self {
            traces_endpoint: get_optional_env_string(TRACES_ENDPOINT_VAR),
            logs_endpoint: get_optional_env_string(LOGS_ENDPOINT_VAR),
            span_filter: get_env_value_or_default("OTEL_SPAN_FILTER", DEFAULT_SPAN_FILTER.to_owned()),
            sample_ratio: get_env_value_or_default("OTEL_TRACES_SAMPLE_RATIO", literal!(Ratio = 1.0)),
            span_batch: SpanBatchConfig {
                queue_size: env_value!("OTEL_BSP_QUEUE_SIZE": Limit, or = 8192, at_least = 1),
                batch_size: env_value!("OTEL_BSP_BATCH_SIZE": Limit, or = 2048, at_least = 1),
                delay: env_duration!("OTEL_BSP_DELAY", or = secs(2), at_least = secs(1)),
            },
        }
    }
}
