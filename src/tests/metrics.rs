use std::sync::LazyLock;
use regex::Regex;
use strum::IntoEnumIterator;
use crate::config::MessageGroup;
use crate::domain::objects::CompetitorBotKind;
use crate::handlers::ActivationOutcome;
use crate::repo::{ChatMigrationOutcome, DeletionState, MessageKind};
use super::{CHAT_MIGRATION, REGULAR_SHRINK, DB_POOL_CONNECTIONS_OPENED, DB_POOL_IDLE_SECONDS,
    BROADCAST_LANGUAGE, CMD_IMPORT, import_source_label, DB_POOL_CONNECTION_AGE_SECONDS, SELF_DESTRUCTION,
    SELF_DESTRUCTION_BATCH_SIZE, SELF_DESTRUCTION_RETRIES, TASK_REGULAR_SHRINK, force_registration, language_label,
    render_metrics, PROMO_ATTEMPTS, PROMO_ATTEMPT_USERS, RATE_LIMIT_CHAT_WINDOWS, RATE_LIMIT_USER_WINDOWS,
    ThresholdCurve, RejectionCounter, RejectionReason, CMD_GROW_REJECTED, CMD_TOP_REJECTED, CMD_LOAN_REJECTED,
    CMD_DOD_REJECTED, CMD_PVP_REJECTED, CMD_PROMO_REJECTED, CMD_LANGUAGE_REJECTED, CMD_TOPICS_REJECTED,
    CMD_CLEANUP_REJECTED, CMD_MENTIONS_REJECTED, CMD_KEEP_REJECTED, CMD_SUPPORT_REJECTED};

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

/// `state` holds the phases only; a refusal is a reason of the rejection counter. A series that
/// can never move is not exported.
#[test]
fn import_counters_export_only_the_possible_combinations() {
    LazyLock::force(&CMD_IMPORT);
    let rendered = render_metrics();
    let reasons = &CMD_IMPORT.reasons;
    let every_reason: Vec<_> = [reasons.any_source, reasons.without_source, reasons.with_source].concat();
    for bot in CompetitorBotKind::iter().map(Some).chain([None]) {
        let label = import_source_label(bot);
        for (state, possible) in [("invoked", true), ("finished", bot.is_some())] {
            let series = format!("command_import_usage_total{{bot=\"{label}\",state=\"{state}\"}}");
            assert_eq!(rendered.contains(&series), possible, "{series} in:\n{rendered}");
        }
        for &reason in &every_reason {
            let possible = reasons.possible(bot).any(|r| r == reason);
            let series = format!("command_import_rejected_total{{bot=\"{label}\",reason=\"{reason}\"}}");
            assert_eq!(rendered.contains(&series), possible, "{series} in:\n{rendered}");
        }
    }
    assert!(!rendered.contains("state=\"rejected\""), "a rejection is still a state:\n{rendered}");
    assert!(!rendered.contains("state=\"failed\""), "a failure is still a state:\n{rendered}");
}

/// An alert's `increase()` needs a series before its first sample, so every reason is exported
/// at zero from the start.
#[test]
fn every_rejection_reason_is_exported() {
    assert_exported(&CMD_GROW_REJECTED);
    assert_exported(&CMD_TOP_REJECTED);
    assert_exported(&CMD_LOAN_REJECTED);
    assert_exported(&CMD_DOD_REJECTED);
    assert_exported(&CMD_PVP_REJECTED);
    assert_exported(&CMD_PROMO_REJECTED);
    assert_exported(&CMD_LANGUAGE_REJECTED);
    assert_exported(&CMD_TOPICS_REJECTED);
    assert_exported(&CMD_CLEANUP_REJECTED);
    assert_exported(&CMD_MENTIONS_REJECTED);
    assert_exported(&CMD_KEEP_REJECTED);
    assert_exported(&CMD_SUPPORT_REJECTED);
}

#[test]
fn a_reason_is_written_in_snake_case() {
    assert_eq!(RejectionReason::PayoutRatioChanged.to_string(), "payout_ratio_changed");
    assert_eq!(RejectionReason::BotNotAdmin.to_string(), "bot_not_admin");
    assert_eq!(RejectionReason::NotAForum.to_string(), "not_a_forum");
}

/// The dashboard watches the failure rate here, and a ratio needs all of its series from the
/// start. If the `failed` one appeared only with the first refused deletion, there would be
/// nothing to compare it against before that.
///
/// The outcomes are the terminal states, so this also keeps the two metrics on the same words:
/// what `self_destruction_finished` shows as a current number, this one counts as a rate.
#[test]
fn every_self_destruction_series_is_exported() {
    LazyLock::force(&SELF_DESTRUCTION);
    LazyLock::force(&SELF_DESTRUCTION_RETRIES);
    let rendered = render_metrics();

    for group in MessageGroup::iter() {
        for kind in MessageKind::iter() {
            for state in DeletionState::TERMINAL {
                let series = format!("self_destruction_total{{group=\"{group}\",kind=\"{kind}\",outcome=\"{state}\"}}");
                assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
            }
            let series = format!("self_destruction_retries_total{{group=\"{group}\",kind=\"{kind}\"}}");
            assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
        }
    }
}

/// A retry is an attempt, not an ending, so it must not land in the same counter: a message
/// retried twice and then removed is one `removed` plus two retries.
#[test]
fn a_retry_is_counted_apart_from_the_outcomes() {
    LazyLock::force(&SELF_DESTRUCTION);
    LazyLock::force(&SELF_DESTRUCTION_RETRIES);
    let group = MessageGroup::Notice;
    let kind = MessageKind::Reply;

    SELF_DESTRUCTION_RETRIES.record(group, kind);
    SELF_DESTRUCTION_RETRIES.record(group, kind);
    SELF_DESTRUCTION.record(group, kind, DeletionState::Removed);
    let rendered = render_metrics();

    assert!(rendered.contains("self_destruction_retries_total{group=\"notice\",kind=\"reply\"} 2"),
        "the retries are miscounted in:\n{rendered}");
    assert!(rendered.contains("self_destruction_total{group=\"notice\",kind=\"reply\",outcome=\"removed\"} 1"),
        "the outcome is miscounted in:\n{rendered}");
}

/// The buckets have to cover every batch size the setting allows, not only the default one.
/// A run that lands in `+Inf` says nothing about how full the batch was.
#[test]
fn the_batch_size_is_bucketed_around_its_limit() {
    LazyLock::force(&SELF_DESTRUCTION_BATCH_SIZE);
    let rendered = render_metrics();

    for le in ["0", "1", "5", "10", "25", "50", "100", "250", "500", "+Inf"] {
        let series = format!("self_destruction_batch_size_bucket{{le=\"{le}\"}}");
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
        assert!(rendered.contains(&series), "{series} is missing from:
{rendered}");
    }
}

/// We alert on counters that stop growing, so every series must exist from the start.
/// A `failed` series that appears only after the first failure gives no data at all
/// before it, and an alert can't tell that from a healthy day.
#[test]
fn every_regular_shrink_series_is_exported() {
    LazyLock::force(&REGULAR_SHRINK);
    let rendered = render_metrics();

    let expected = [
        ("regular_shrink_run_total", "outcome", ["succeeded", "empty", "failed"].as_slice()),
        ("regular_shrink_victims_total", "delivery", ["broadcast", "inline_only", "unreachable"].as_slice()),
        ("regular_shrink_broadcast_total", "outcome", ["sent", "unreachable", "expired", "failed", "skipped"].as_slice()),
    ];
    for (metric, label, values) in expected {
        for value in values {
            let series = format!("{metric}{{{label}=\"{value}\"}}");
            assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
        }
    }
}

/// The sqlx pool hook metrics and the tokio task monitors are both registered lazily; this
/// just confirms they actually make it into the `/metrics` output once forced, same as every
/// other metric in this file.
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

#[test]
fn language_label_normalization() {
    assert_eq!(language_label(Some("ru")), "ru");
    assert_eq!(language_label(Some("zh-TW")), "zh-tw");
    assert_eq!(language_label(Some("EN-us")), "en-us");
    assert_eq!(language_label(Some("pt-BR")), "pt-br");
    assert_eq!(language_label(Some("es-419")), "es-419");
    assert_eq!(language_label(Some("  ")), "unknown");
    assert_eq!(language_label(Some("")), "unknown");
    assert_eq!(language_label(Some("x")), "unknown");
    assert_eq!(language_label(Some("123")), "unknown");
    assert_eq!(language_label(None), "unknown");
}

/// A subject's count that is already known is reported straight to the curve, and the counts
/// between two thresholds are not counted.
#[test]
fn a_curve_counts_the_thresholds_a_count_passes_through() {
    let curve = ThresholdCurve::new("test_curve_observed_total", "test", &[1, 3]);

    for count in 1..=4 {
        curve.observe(count);
    }

    let rendered = render_metrics();
    assert!(rendered.contains("test_curve_observed_total{reached=\"1\"} 1"));
    assert!(rendered.contains("test_curve_observed_total{reached=\"3\"} 1"));
}

#[test]
fn every_threshold_is_exported_at_zero() {
    let curves = [
        ("promo_attempt_users_total", &*PROMO_ATTEMPT_USERS),
        ("rate_limit_user_windows_total", &*RATE_LIMIT_USER_WINDOWS),
        ("rate_limit_chat_windows_total", &*RATE_LIMIT_CHAT_WINDOWS),
    ];
    let rendered = render_metrics();
    for (name, curve) in curves {
        for threshold in curve.thresholds {
            let series = format!("{name}{{reached=\"{threshold}\"}}");
            assert!(rendered.contains(&series), "{series} is not exported");
        }
    }
}

/// The statics that `force_registration` leaves to their first use, as its comment explains, and the
/// ones that hold no series of their own.
const LAZY: [&str; 15] = [
    "REGISTRY", "COMMAND_REJECTIONS", "PANICS_TOTAL", "STARTUP_VERIFICATION_ERROR",
    "SELF_DESTRUCTION_PENDING", "SELF_DESTRUCTION_BATCH_SIZE", "SELF_DESTRUCTION_BATCH_LIMIT",
    "SELF_DESTRUCTION_LAST_TICK_TIMESTAMP",
    "REGULAR_SHRINK_LAST_RUN_TIMESTAMP", "REGULAR_SHRINK_PERIOD", "REGULAR_SHRINK_BROADCAST_PENDING",
    "REGULAR_SHRINK_BROADCAST_LAST_TICK_TIMESTAMP", "REGULAR_SHRINK_BROADCAST_BATCH_SIZE",
    "REGULAR_SHRINK_BROADCAST_BATCH_LIMIT", "TASK_COLLECTOR_REGISTERED",
];

/// The families whose series are made by the label values they are first used with.
const LABELED_ON_USE: [&str; 3] = ["USED_LANGUAGE", "TELEGRAM_REQUEST_DURATION", "TELEGRAM_THROTTLE_WAIT"];

/// The statics that name their families inside their constructors, out of the pattern's sight, so
/// each has a test of its own above.
const NAMED_INSIDE: [&str; 2] = ["CMD_IMPORT", "REGULAR_SHRINK"];

/// A metric is registered when its static is first used, so one that `force_registration` leaves
/// out is missing from `/metrics` until it is incremented, and a panel or an alert over it sees no
/// data. The `TASK_*` monitors register themselves when their task is spawned.
#[test]
fn every_declared_metric_is_exported_from_the_start() {
    let source = include_str!("../metrics.rs");
    let declared: Vec<_> = Regex::new(r"(?m)^(?:pub )?static (\w+): LazyLock<").expect("a valid pattern")
        .captures_iter(source)
        .map(|captures| captures[1].to_owned())
        .filter(|name| !name.starts_with("TASK_") || name == "TASK_COLLECTOR_REGISTERED")
        .collect();
    let (_, registration) = source.split_once("fn force_registration() {").expect("no force_registration");
    let (registration, _) = registration.split_once("\n}").expect("force_registration doesn't end");
    let forced: Vec<_> = Regex::new(r"LazyLock::force\(&(\w+)\)").expect("a valid pattern")
        .captures_iter(registration)
        .map(|captures| captures[1].to_owned())
        .collect();
    let unforced: Vec<_> = declared.iter()
        .filter(|name| !forced.contains(name) && !LAZY.contains(&name.as_str()))
        .collect();
    assert!(unforced.is_empty(), "not forced by force_registration: {unforced:?}");
    let stale: Vec<_> = LAZY.iter().chain(&LABELED_ON_USE).chain(&NAMED_INSIDE)
        .filter(|name| !declared.iter().any(|declared| declared == *name))
        .collect();
    assert!(stale.is_empty(), "listed above but declared nowhere: {stale:?}");

    force_registration();
    let rendered = render_metrics();
    let pattern = r#"(?m)^(?:pub )?static (\w+): LazyLock<[^=]+= LazyLock::new\(\|\|\s*(\w+)::new\(\s*"(\w+)""#;
    let constructed: Vec<_> = Regex::new(pattern).expect("a valid pattern")
        .captures_iter(source)
        .collect();
    let unread: Vec<_> = declared.iter()
        .filter(|name| !LAZY.contains(&name.as_str()) && !NAMED_INSIDE.contains(&name.as_str()))
        .filter(|name| !constructed.iter().any(|captures| &captures[1] == name.as_str()))
        .collect();
    assert!(unread.is_empty(), "built in a way the pattern doesn't read: {unread:?}");
    let missing: Vec<_> = constructed.iter()
        .filter(|captures| !LAZY.contains(&&captures[1]) && !LABELED_ON_USE.contains(&&captures[1]))
        .filter(|captures| &captures[2] != "RejectionCounter")
        .map(|captures| captures[3].to_owned())
        .filter(|name| !rendered.contains(&format!("# TYPE {name} ")))
        .collect();
    assert!(missing.is_empty(), "declared but not exported: {missing:?}");
}

fn assert_exported(counter: &LazyLock<RejectionCounter>) {
    let rendered = {
        LazyLock::force(counter);
        render_metrics()
    };
    for reason in counter.reasons {
        let command = counter.command;
        let series = format!("command_rejected_total{{command=\"{command}\",reason=\"{reason}\"}}");
        assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
    }
}
