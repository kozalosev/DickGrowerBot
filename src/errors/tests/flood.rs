use std::time::Duration;
use anyhow::Context;
use teloxide::types::Seconds;
use teloxide::RequestError;
use super::{find, fit_alert};

#[test]
fn a_flood_wait_is_found_under_a_context() {
    let error = Err::<(), _>(RequestError::RetryAfter(Seconds::from_seconds(7)))
        .context("couldn't edit the message")
        .expect_err("must fail");
    assert_eq!(find(error.as_ref()), Some(Duration::from_secs(7)));
}

#[test]
fn another_refusal_is_no_flood_wait() {
    let error = RequestError::Api(teloxide::ApiError::MessageCantBeEdited);
    assert_eq!(find(&error), None);
}

#[test]
fn a_short_text_fits_an_alert_as_it_is() {
    assert_eq!(fit_alert("🏆 tester won 5 cm"), "🏆 tester won 5 cm");
}

/// An emoji takes two UTF-16 units, which is how Telegram counts an alert's length.
#[test]
fn a_long_text_is_cut_to_the_alert_limit() {
    let text = "🏆".repeat(150);
    let alert = fit_alert(&text);
    assert!(alert.encode_utf16().count() <= 200, "{alert}");
    assert!(alert.ends_with('…'), "{alert}");
}
