use crate::metrics::{render_metrics, PROMO_ATTEMPT_USERS, RATE_LIMIT_CHAT_WINDOWS, RATE_LIMIT_USER_WINDOWS};
use super::{LabeledCounter, ThresholdCurve};

#[test]
fn a_labeled_counter_counts_each_value_apart() {
    let counter = LabeledCounter::new("test_labeled_total", "test", "side", ["left", "right"]);

    counter.record("left");

    let rendered = render_metrics();
    assert!(rendered.contains("test_labeled_total{side=\"left\"} 1"), "not counted in:\n{rendered}");
    assert!(rendered.contains("test_labeled_total{side=\"right\"} 0"), "not exported at zero in:\n{rendered}");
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
