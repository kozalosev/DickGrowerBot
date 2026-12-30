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
