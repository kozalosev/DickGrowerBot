use std::time::Duration;
use crate::domain::primitives::RateLimit;
use super::TelegramBackoff;

#[tokio::test]
async fn the_threshold_starts_a_pause_that_runs_out() {
    let backoff = TelegramBackoff::new(RateLimit::new(3), Duration::from_millis(200));

    backoff.record_refusal();
    backoff.record_refusal();
    assert!(!backoff.is_backing_off(), "under the threshold");

    backoff.record_refusal();
    assert!(backoff.is_backing_off(), "at the threshold");

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!backoff.is_backing_off(), "the pause must run out");
}

#[tokio::test]
async fn a_zero_threshold_never_pauses() {
    let backoff = TelegramBackoff::default();

    for _ in 0..100 {
        backoff.record_refusal();
    }
    assert!(!backoff.is_backing_off());
}
