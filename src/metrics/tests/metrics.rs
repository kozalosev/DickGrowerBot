use std::sync::LazyLock;
use strum::IntoEnumIterator;
use crate::handlers::ActivationOutcome;
use crate::repo::ChatMigrationOutcome;
use super::{force_registration, render_metrics, BROADCAST_LANGUAGE, CHAT_MIGRATION, PROMO_ATTEMPTS};

/// The outcomes worth alerting on are the ones that should never be incremented, so they have
/// to be exported at zero rather than spring into existence the first time a chat is lost.
#[test]
fn every_chat_migration_outcome_is_exported() {
    LazyLock::force(&CHAT_MIGRATION);
    let rendered = render_metrics();

    for outcome in ChatMigrationOutcome::iter() {
        let series = format!("chat_migration_total{{outcome=\"{outcome}\"}}");
        assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
    }
}

/// Each outcome is exported at zero from startup, so an `increase()` sees its first attempt.
#[test]
fn every_promo_attempt_outcome_is_exported() {
    LazyLock::force(&PROMO_ATTEMPTS);
    let rendered = render_metrics();

    for outcome in ActivationOutcome::iter() {
        let series = format!("promo_activation_attempts_total{{outcome=\"{outcome}\"}}");
        assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
    }
}

/// The reading is the ratio between the three, and a share that is missing entirely looks the
/// same as one that is zero — which is exactly the answer worth seeing for the tally.
#[test]
fn every_source_of_a_broadcast_language_is_exported() {
    LazyLock::force(&BROADCAST_LANGUAGE);
    let rendered = render_metrics();

    for source in ["chat", "tally", "default"] {
        let series = format!("broadcast_language_total{{source=\"{source}\"}}");
        assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
    }
}

/// A heartbeat exported at zero would fire its alert in a process whose worker is off.
#[test]
fn the_heartbeats_are_not_exported_from_the_start() {
    force_registration();
    let rendered = render_metrics();

    assert!(rendered.contains("# TYPE command_start_usage_total "), "nothing is registered:\n{rendered}");
    for heartbeat in [
        "self_destruction_last_tick_timestamp_seconds",
        "regular_shrink_broadcast_last_tick_timestamp_seconds",
        "regular_shrink_last_run_timestamp_seconds",
    ] {
        assert!(!rendered.contains(&format!("# TYPE {heartbeat} ")), "{heartbeat} is exported from the start");
    }
}
