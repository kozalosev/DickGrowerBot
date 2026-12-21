use std::time::Duration;
use teloxide::observer::{RequestBody, RequestObserver};
use teloxide::{ApiError, RequestError};
use crate::metrics::render_metrics;
use crate::telegram_backoff::TelegramBackoff;
use crate::telegram_observer::TelegramObserver;

#[test]
fn records_the_duration_of_a_successful_request() {
    let guard = TelegramObserver(TelegramBackoff::default()).on_request("GetMe", RequestBody::Json(b"{}"));
    guard.on_response(Duration::from_millis(120), Ok(()));

    assert_samples("GetMe", "ok", 1);
}

#[test]
fn records_a_failed_request_under_its_own_outcome() {
    let err = RequestError::Api(ApiError::MessageCantBeEdited);
    let before = errors_of("api");

    let guard = TelegramObserver(TelegramBackoff::default()).on_request("SendDice", RequestBody::Json(b"{}"));
    guard.on_response(Duration::from_millis(50), Err(&err));

    assert_samples("SendDice", "api", 1);
    // The same classification feeds both, which is the point of counting the errors here: the
    // schedulers never reach a dispatcher, so nothing else would count theirs.
    assert!(errors_of("api") > before, "the failed request wasn't counted as an error");
}

/// A request that went through must leave the error counter alone, or every graph of the error
/// rate would follow the traffic instead of the failures.
#[test]
fn a_successful_request_is_not_counted_as_an_error() {
    let before = errors_of("network");

    let guard = TelegramObserver(TelegramBackoff::default()).on_request("GetChat", RequestBody::Json(b"{}"));
    guard.on_response(Duration::from_millis(10), Ok(()));

    assert_samples("GetChat", "ok", 1);
    assert_eq!(errors_of("network"), before);
}

/// A multipart request has no body to log, but it must still be measured.
#[test]
fn measures_a_multipart_request_too() {
    let guard = TelegramObserver(TelegramBackoff::default()).on_request("SendPhoto", RequestBody::Multipart);
    guard.on_response(Duration::from_secs(2), Ok(()));

    assert_samples("SendPhoto", "ok", 1);
}

/// The payload of a rejected request is logged; the record itself goes to the subscriber, so
/// what is checked here is that the path runs and the request is still measured.
#[test]
fn handles_a_rejected_payload() {
    let err = RequestError::Api(ApiError::Unknown("Bad Request: can't parse entities".to_owned()));

    let guard = TelegramObserver(TelegramBackoff::default()).on_request("SendMessage", RequestBody::Json(br#"{"text":"<b>"}"#));
    guard.on_response(Duration::from_millis(30), Err(&err));

    assert_samples("SendMessage", "api", 1);
}

#[test]
fn counts_a_chat_that_muted_the_bot_apart_from_the_other_api_errors() {
    let text = "Bad Request: not enough rights to send text messages to the chat";
    let err = RequestError::Api(ApiError::Unknown(text.to_owned()));
    let before = errors_of("unreachable");

    let guard = TelegramObserver(TelegramBackoff::default()).on_request("SendContact", RequestBody::Json(b"{}"));
    guard.on_response(Duration::from_millis(20), Err(&err));

    assert_samples("SendContact", "unreachable", 1);
    assert!(errors_of("unreachable") > before, "the muted chat wasn't counted as unreachable");
}

#[test]
fn counts_an_over_long_text_apart_from_the_other_api_errors() {
    let err = RequestError::Api(ApiError::MessageIsTooLong);
    let before = errors_of("too_long");

    let guard = TelegramObserver(TelegramBackoff::default()).on_request("SendVenue", RequestBody::Json(b"{}"));
    guard.on_response(Duration::from_millis(20), Err(&err));

    assert_samples("SendVenue", "too_long", 1);
    assert!(errors_of("too_long") > before, "the over-long text wasn't counted as too_long");
}

/// Asserts that the histogram holds exactly `count` samples for these labels. Every test uses
/// a method name of its own, so the series don't collide when the tests run in parallel.
fn assert_samples(method: &str, outcome: &str, count: u64) {
    let series = format!(
        "telegram_request_duration_seconds_count{{method=\"{method}\",outcome=\"{outcome}\"}} {count}");
    let rendered = render_metrics();
    assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
}

/// `telegram_request_errors_total` carries only a `kind`, so unlike the histogram there is no
/// per-test label to hide behind while the tests run in parallel. The delta is what can be
/// asserted; the absolute value belongs to whatever else ran at the same time.
fn errors_of(kind: &str) -> u64 {
    let series = format!("telegram_request_errors_total{{kind=\"{kind}\"}} ");
    render_metrics().lines()
                    .find_map(|line| line.strip_prefix(&series))
                    .and_then(|count| count.trim().parse().ok())
                    .unwrap_or(0)
}
