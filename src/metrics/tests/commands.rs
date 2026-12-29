use std::sync::LazyLock;
use strum::IntoEnumIterator;
use crate::domain::objects::CompetitorBotKind;
use crate::metrics::{render_metrics, CMD_CLEANUP_REJECTED, CMD_DOD_REJECTED, CMD_GROW_REJECTED, CMD_IMPORT,
    CMD_KEEP_REJECTED, CMD_LANGUAGE_REJECTED, CMD_LOAN_REJECTED, CMD_MENTIONS_REJECTED, CMD_PROMO_REJECTED,
    CMD_PVP_REJECTED, CMD_SUPPORT_REJECTED, CMD_TOPICS_REJECTED, CMD_TOP_REJECTED};
use super::{import_source_label, RejectionCounter, RejectionReason};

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
