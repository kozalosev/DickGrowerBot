use std::sync::LazyLock;
use strum::IntoEnumIterator;
use crate::config::MessageGroup;
use crate::metrics::{render_metrics, REGULAR_SHRINK, SELF_DESTRUCTION, SELF_DESTRUCTION_BATCH_SIZE,
    SELF_DESTRUCTION_RETRIES};
use crate::repo::{DeletionState, MessageKind};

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
