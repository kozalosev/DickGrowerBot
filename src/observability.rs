use std::error::Error;
use opentelemetry::global;
use opentelemetry::trace::TracerProvider;
use opentelemetry_appender_tracing::layer::{OpenTelemetryTracingBridge, TracingSpanAttributes};
use opentelemetry_sdk::Resource;
use opentelemetry_otlp::{Compression, LogExporter, SpanExporter, WithExportConfig, WithHttpConfig, WithTonicConfig};
use opentelemetry_sdk::logs::{SdkLogger, SdkLoggerProvider};
use opentelemetry_sdk::trace::{BatchConfigBuilder, BatchSpanProcessor, Sampler, SdkTracerProvider};
use tracing::{Event, Level, Subscriber};
use tracing::field::{Field, Visit};
use tracing_subscriber::filter::{filter_fn, FilterExt, Targets};
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{Layer, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};
use crate::config::{ObservabilityConfig, SpanBatchConfig, LOGS_ENDPOINT_VAR, TRACES_ENDPOINT_VAR};
use crate::domain::primitives::{Coefficient, Ratio};

pub const SERVICE_NAME: &str = env!("CARGO_PKG_NAME");

/// Records of these crates are never exported. The exporter logs while it sends, and those records
/// would be sent again — a loop that feeds itself. They still go to the console.
const NEVER_EXPORTED_TARGETS: [&str; 5] = ["opentelemetry", "hyper", "h2", "tower", "reqwest"];

/// The level sqlx reports every acquire of a pool connection at, under [`POOL_ACQUIRE_TARGET`].
/// Below what any console is set to, so only [`pool_acquire_layer`] reads it.
pub const POOL_ACQUIRE_LEVEL: log::LevelFilter = log::LevelFilter::Trace;
const POOL_ACQUIRE_TARGET: &str = "sqlx::pool::acquire";
const POOL_ACQUIRE_FIELD: &str = "acquired_after_secs";

/// The providers to shut down before the process exits, so the last batch reaches the collector.
pub struct Telemetry {
    tracer_provider: Option<SdkTracerProvider>,
    logger_provider: Option<SdkLoggerProvider>,
}

impl Telemetry {
    pub fn shutdown(&self) -> Result<(), Box<dyn Error>> {
        if let Some(tracer_provider) = &self.tracer_provider {
            tracer_provider.shutdown()?;
        }
        if let Some(logger_provider) = &self.logger_provider {
            logger_provider.shutdown()?;
        }
        Ok(())
    }
}

/// Initializes the tracing subscriber: the console output, and the OpenTelemetry export of spans
/// and log records when the infrastructure is configured.
///
/// The console layer is always on. It is the fallback: `docker logs` and journald keep working, and
/// it is what remains when the collector can't be reached.
///
/// The `log::*` records of the libraries (teloxide, sqlx, reqwest) are bridged into the tracing
/// pipeline by `tracing_subscriber`'s built-in `tracing-log` feature, installed inside `try_init`,
/// so they end up in the same output as our own events.
///
/// `RUST_LOG` sets the verbosity of the console and of the exported records; the rest is
/// [`ObservabilityConfig`]. The spans have a verbosity of their own because the two answer different questions: `RUST_LOG`
/// is what a human reads, and the filter is how much of the program's shape is worth keeping.
///
/// The two signals need two endpoints because they usually live in different places and speak
/// different protocols. Trace and span ids are attached to the exported records by the SDK itself,
/// which is why the console lines carry no ids: without the infrastructure there is nothing to
/// match them against anyway.
///
/// An exported record also carries the fields of every span it was written inside, from the root
/// down, so a value a log message keeps out of its text is searchable all the same. The nearer
/// span wins where two of them name the same field.
pub fn init_tracing(config: &ObservabilityConfig) -> Result<Telemetry, Box<dyn Error>> {
    let tracer_provider = build_tracer_provider(config)?;
    let spans_exported = tracer_provider.is_some();
    if let Some(provider) = &tracer_provider {
        global::set_tracer_provider(provider.clone());
    }
    global::set_text_map_propagator(opentelemetry_sdk::propagation::TraceContextPropagator::new());

    // The span layer has a verbosity of its own: RUST_LOG governs what a human reads, and this
    // governs how much of it becomes a span at all.
    let telemetry_layer = tracer_provider.as_ref().map(|provider| {
        let filter = EnvFilter::new(&config.span_filter);
        tracing_opentelemetry::layer()
            .with_tracer(provider.tracer(SERVICE_NAME))
            // A span's thread and source location are five attributes apiece that nothing here
            // queries by, and tracked inactivity is two clock reads per enter and exit.
            .with_threads(false)
            .with_location(false)
            .with_tracked_inactivity(false)
            .with_filter(filter)
    });

    let logger_provider = config.logs_endpoint.clone()
        .map(build_logger_provider)
        .transpose()?;
    let logs_layer = logger_provider.as_ref().map(|provider| {
        let filter = EnvFilter::from_default_env()
            .and(filter_fn(|metadata| !NEVER_EXPORTED_TARGETS.iter()
                .any(|target| metadata.target().starts_with(target))));
        build_logs_bridge(provider).with_filter(filter)
    });
    let logs_exported = logs_layer.is_some();

    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_target(true)
        .with_line_number(true)
        .with_filter(EnvFilter::from_default_env());

    tracing_subscriber::registry()
        .with(telemetry_layer)
        .with(logs_layer)
        .with(fmt_layer)
        .with(pool_acquire_layer())
        .try_init()?;

    // Only now is there a subscriber to write them to.
    tracing::info!(service_name = SERVICE_NAME, "tracing initialized");
    if spans_exported {
        tracing::info!(variable = TRACES_ENDPOINT_VAR, "the spans are exported");
    } else {
        tracing::warn!(variable = TRACES_ENDPOINT_VAR, "the variable is not set, the spans are not exported");
    }
    if logs_exported {
        tracing::info!(variable = LOGS_ENDPOINT_VAR, "the log records are exported");
    } else {
        tracing::warn!(variable = LOGS_ENDPOINT_VAR, "the variable is not set, the logs go to the console only");
    }
    Ok(Telemetry { tracer_provider, logger_provider })
}

/// Installs a process-wide panic hook that routes every panic through the tracing pipeline
/// instead of Rust's default, which writes straight to stderr — bypassing the console formatting,
/// the OTLP log export, and `panics_total`. Must be called after [`init_tracing`], since it logs
/// through the subscriber that installs.
///
/// A hook covers every panic in the process, including one inside a fire-and-forget background
/// task ([`crate::scheduler`] spawns each worker without keeping its `JoinHandle`), which is the
/// case a per-call-site `catch_unwind` would miss unless it were added everywhere by hand. Such a
/// panic otherwise kills that task for good with nothing to say why — only the task's own
/// heartbeat going stale, minutes to hours later, in the way that was diagnosed the hard way
/// before this existed.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let location = info.location().map_or_else(|| "unknown".to_owned(), ToString::to_string);
        let payload = info.payload();
        let message = payload.downcast_ref::<&str>().copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("<non-string panic payload>");
        let thread = std::thread::current().name().unwrap_or("<unnamed>").to_owned();
        let backtrace = std::backtrace::Backtrace::capture();

        crate::metrics::PANICS_TOTAL.inc(&[&location]);
        tracing::error!(%location, message, %thread, %backtrace, "a panic was caught");
    }));
}

/// The provider, or nothing when there is nowhere to send spans. Nothing means the layer is left
/// off the subscriber entirely, so a bot without a collector doesn't pay to build spans that only
/// get dropped.
fn build_tracer_provider(config: &ObservabilityConfig) -> Result<Option<SdkTracerProvider>, Box<dyn Error>> {
    let Some(endpoint) = config.traces_endpoint.clone() else {
        return Ok(None);
    };

    let otlp_exporter = SpanExporter::builder()
        .with_tonic()
        .with_endpoint(endpoint)
        .with_compression(Compression::Gzip)
        .build()?;
    let SpanBatchConfig { queue_size, batch_size, delay } = config.span_batch;
    let batch = BatchConfigBuilder::default()
        .with_max_queue_size(queue_size.value().into())
        .with_max_export_batch_size(batch_size.value().into())
        .with_scheduled_delay(delay)
        .build();
    let processor = BatchSpanProcessor::builder(otlp_exporter)
        .with_batch_config(batch)
        .build();
    Ok(Some(SdkTracerProvider::builder()
        .with_span_processor(processor)
        .with_sampler(sampler(config.sample_ratio))
        .with_resource(resource())
        .build()))
}

/// How large a share of the traces is kept.
///
/// Parent-based, so a decision taken at the root holds for every span beneath it and a trace never
/// arrives with holes in it. That also means the unit being sampled is a whole trace: for the
/// schedulers, whose root span is one tick of the loop, it is the tick that is kept or dropped.
///
fn sampler(ratio: Ratio) -> Sampler {
    Sampler::ParentBased(Box::new(Sampler::TraceIdRatioBased(ratio.as_f64())))
}

/// The endpoint is always passed explicitly: left to itself, the exporter would fall back to
/// `OTEL_EXPORTER_OTLP_ENDPOINT` and send the log records to the tracing backend.
///
/// `VL-Stream-Fields` is read by VictoriaLogs and tells it which fields identify a log stream. Left
/// alone, it takes every resource attribute, and the SDK puts the name of the event — which is the
/// file and the line it was written at — among them. That would make a stream per log statement,
/// and a new set of them after every edit of the source.
///
/// `VL-Msg-Field` names the fields to take the message from, the first non-empty one winning. Not
/// every event has a message: sqlx logs a finished query as fields only, with the statement in
/// `summary`, and such a record would be stored as "missing _msg field" otherwise.
///
/// Other backends ignore both headers.
fn build_logger_provider(endpoint: String) -> Result<SdkLoggerProvider, Box<dyn Error>> {
    #[allow(clippy::disallowed_types, reason = "the exporter takes a std map")]
    let headers = std::collections::HashMap::from([
        ("VL-Stream-Fields".to_owned(), "service.name".to_owned()),
        ("VL-Msg-Field".to_owned(), "_msg,summary".to_owned()),
    ]);
    let otlp_exporter = LogExporter::builder()
        .with_http()
        .with_endpoint(endpoint)
        .with_headers(headers)
        .build()?;
    Ok(SdkLoggerProvider::builder()
        .with_batch_exporter(otlp_exporter)
        .with_resource(resource())
        .build())
}

/// Turns the tracing events into OTLP log records, each carrying the fields of the spans it was
/// written inside.
///
/// Every field is taken rather than a named few: what a span carries is already chosen by hand at
/// each `#[tracing::instrument]`, and a list here would be a second one to keep in step with it.
fn build_logs_bridge(
    provider: &SdkLoggerProvider,
) -> OpenTelemetryTracingBridge<SdkLoggerProvider, SdkLogger> {
    OpenTelemetryTracingBridge::builder(provider)
        .with_tracing_span_attributes(TracingSpanAttributes::all())
        .build()
}

/// Identifies this service in both signals, so a trace and a log record can be told apart from
/// those of the other bots sharing the same collector.
fn resource() -> Resource {
    Resource::builder()
        .with_service_name(SERVICE_NAME.to_owned())
        .build()
}

/// Feeds `db_pool_acquire_seconds` from the event sqlx writes after each acquire of a pool
/// connection: the pool has no other way to say how long a caller waited.
fn pool_acquire_layer<S>() -> impl Layer<S>
where S: Subscriber + for<'span> LookupSpan<'span> {
    PoolAcquireTimes.with_filter(Targets::new().with_target(POOL_ACQUIRE_TARGET, Level::TRACE))
}

struct PoolAcquireTimes;

impl<S: Subscriber> Layer<S> for PoolAcquireTimes {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut waited = AcquiredAfter(None);
        event.record(&mut waited);
        if let Some(seconds) = waited.0 {
            crate::metrics::DB_POOL_ACQUIRE_SECONDS.observe(seconds)
        }
    }
}

struct AcquiredAfter(Option<f64>);

impl Visit for AcquiredAfter {
    fn record_f64(&mut self, field: &Field, value: f64) {
        if field.name() == POOL_ACQUIRE_FIELD {
            self.0 = Some(value)
        }
    }

    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}

#[cfg(test)]
mod tests {
    use std::time::Duration;
    use opentelemetry::trace::{TraceContextExt, TracerProvider};
    use tracing_opentelemetry::OpenTelemetrySpanExt;
    use tracing_subscriber::layer::SubscriberExt;
    use crate::repo::test::fresh_db;
    use super::*;
    use crate::test_containers::SharedContainer;

    const VICTORIA_LOGS_PORT: u16 = 9428;
    const INGESTION_PATH: &str = "/insert/opentelemetry/v1/logs";

    static CONTAINER: SharedContainer = SharedContainer::new(
        "victoria-logs", "victoriametrics/victoria-logs", "latest", VICTORIA_LOGS_PORT, &[])
        .with_settle_millis(500);

    /// The record must carry the ids of the span it was written in, put there by the SDK, and the
    /// fields of that span. Everything here is the real pipeline: the tracing bridge, the OTLP/HTTP
    /// exporter, and the same log database the server runs. The fields must survive as fields, not
    /// as text inside the message.
    ///
    /// `chat_id` is set on the span and never on an event, so nothing but the span can be carrying
    /// it when the assertion finds it.
    #[tokio::test]
    async fn an_exported_record_carries_the_trace_id_and_the_fields() {
        let base_url = victoria_logs().await;
        let logger_provider = build_logger_provider(format!("{base_url}{INGESTION_PATH}"))
            .expect("couldn't build the logger provider");

        // No exporter: the spans are needed for their ids only, not for what they are.
        let tracer_provider = SdkTracerProvider::builder().build();
        let subscriber = tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(tracer_provider.tracer("test")))
            .with(build_logs_bridge(&logger_provider));

        // The container outlives the run, so a fixed id could be matched in an earlier run's
        // records and the assertion would hold whether or not this run's fields arrived.
        let chat_id = -i64::from(std::process::id());

        let trace_id = tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!("a_handler", chat_id);
            let _entered = span.enter();
            tracing::info!("a message from the test");
            // The shape sqlx logs a finished query in: fields only, no message.
            tracing::info!(summary = "SELECT Dicks …", rows_returned = 1);
            span.context().span().span_context().trace_id().to_string()
        });
        logger_provider.force_flush()
            .expect("couldn't flush the log records");

        let logs = query_logs(&base_url, &trace_id).await;
        assert!(logs.contains("a message from the test"), "the record is missing from:\n{logs}");
        assert!(logs.contains(&trace_id), "the trace id {trace_id} is missing from:\n{logs}");
        assert!(logs.contains(&chat_id.to_string()), "the chat_id of the span is missing from:\n{logs}");
        assert!(logs.contains(r#""severity_text":"INFO""#), "the level is missing from:\n{logs}");
        // A record without a message takes it from `summary`; see `build_logger_provider`.
        assert!(logs.contains(r#""_msg":"SELECT Dicks …""#), "the fallback message is missing from:\n{logs}");
        // The service alone identifies the stream; see `build_logger_provider`.
        assert!(logs.contains(r#""_stream":"{service.name=\"dick-grower-bot\"}""#),
            "unexpected stream fields in:\n{logs}");
    }

    /// The histogram is fed by the name sqlx gives an event and one of its fields, which only this
    /// test holds it to.
    #[tokio::test]
    async fn an_acquire_from_the_pool_is_measured() {
        let db = fresh_db().await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .acquire_time_level(POOL_ACQUIRE_LEVEL)
            .connect_with((*db.connect_options()).clone())
            .await.expect("couldn't connect to the database");
        let _subscriber = tracing::subscriber::set_default(
            tracing_subscriber::registry().with(pool_acquire_layer()));

        let before = crate::metrics::DB_POOL_ACQUIRE_SECONDS.sample_count();
        let connection = pool.acquire().await.expect("couldn't acquire a connection");
        drop(connection);
        let after = crate::metrics::DB_POOL_ACQUIRE_SECONDS.sample_count();
        assert!(after > before, "the acquire wasn't measured");
    }

    /// Where to reach it, once it answers.
    async fn victoria_logs() -> String {
        let base_url = format!("http://localhost:{}", CONTAINER.port().await);

        // The container is up before the HTTP server inside it is.
        let client = reqwest::Client::new();
        for _ in 0..50 {
            let response = client.get(format!("{base_url}/health")).send().await;
            if response.is_ok_and(|r| r.status().is_success()) {
                return base_url;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        panic!("VictoriaLogs didn't become healthy in time");
    }

    /// Everything stored, as JSON lines, once `awaited` is among it.
    ///
    /// Ingestion is asynchronous, hence the retries — and the wait is for that needle rather than
    /// for any answer at all, because the container outlives the run: a non-empty answer may be
    /// entirely the previous run's records.
    async fn query_logs(base_url: &str, awaited: &str) -> String {
        let client = reqwest::Client::new();
        for _ in 0..50 {
            let body = client.get(format!("{base_url}/select/logsql/query?query=*"))
                .send().await.expect("couldn't query VictoriaLogs")
                .text().await.expect("couldn't read the answer of VictoriaLogs");
            if body.contains(awaited) {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        panic!("{awaited} didn't reach VictoriaLogs in time");
    }
}
