#[cfg(test)]
#[path = "tests/commands.rs"]
mod tests;

use strum::IntoEnumIterator;
use std::sync::LazyLock;
use crate::domain::objects::CompetitorBotKind;
use crate::domain::primitives::Username;
use super::macros::counter_set;
use super::primitives::{Counter, CounterVec};

static COMMAND_REJECTIONS: LazyLock<CounterVec> = LazyLock::new(||
    CounterVec::new("command_rejected_total", "count of command invocations answered with why nothing was done, by command and reason",
        &["command", "reason"]));

counter_set! {
    pub struct ComplexCommandCounters by "state" {
        invoked => "invoked",
        finished => "finished",
    }
}

counter_set! {
    /// Inline queries, and the results chosen from their answers.
    pub struct InlineCounters by "state" {
        invoked => "query",
        finished => "chosen",
    }
}

pub struct BothModesCounters {
    pub chat: Counter,
    pub inline: Counter,
}

pub struct BothModesComplexCommandCounters {
    pub invoked: BothModesCounters,
    pub finished: Counter,
}

pub struct DeepLinkedCommandsCounters {
    pub invoked_by_command: Counter,
    pub invoked_by_deeplink: Counter,
    pub finished: Counter,
}

pub struct LanguageCommandCounters {
    personal: CommandProgress,
    chat: CommandProgress,
}

pub struct CommandProgress {
    invoked: Counter,
    finished: Counter,
}

/// Phases of `/import` by the bot it imports from, and its rejections by the same.
pub struct ImportCommandCounters {
    usage: CounterVec,
    rejected: CounterVec,
    reasons: ImportReasons,
}

/// The reasons of `/import`, by whether the source bot can be known when they are given.
pub struct ImportReasons {
    pub any_source: &'static [RejectionReason],
    pub without_source: &'static [RejectionReason],
    pub with_source: &'static [RejectionReason],
}

/// The rejections of one command by reason: the user was told what to change, and nothing was done.
/// Every command counts into the same `command_rejected_total`, under its own `command` label.
pub struct RejectionCounter {
    command: &'static str,
    reasons: &'static [RejectionReason],
}

/// An outcome of a command that may be a refusal.
pub trait RejectableOutcome {
    fn rejection(&self) -> Option<RejectionReason>;
}

/// Why a command was refused. The values of the `reason` label of the rejection counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, strum_macros::Display, strum_macros::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum RejectionReason {
    FeatureDisabled,
    AdminsOnly,
    AnotherUser,
    Banned,
    NotPlaying,
    MissingArgument,
    InvalidArgument,
    DoneToday,
    NoCandidates,
    Debt,
    PositiveLength,
    PayoutRatioChanged,
    SamePerson,
    NotEnoughInitiator,
    NotEnoughAcceptor,
    AlreadyInProgress,
    NotFound,
    NotStarted,
    Expired,
    Exhausted,
    AlreadyActivated,
    NotRegistered,
    NotAForum,
    GroupHint,
    TooOften,
    BotNotAdmin,
    NotReply,
    TooLate,
    LegacyGroup,
    TooManyMembers,
    NothingFound,
    AmbiguousNames,
    InvalidLines,
    /// The offer was called off before the press.
    Withdrawn,
}

impl BothModesCounters {
    pub fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["mode"]);
        Self {
            chat: vec.counter(&["chat"]),
            inline: vec.counter(&["inline"]),
        }
    }
}

impl BothModesComplexCommandCounters {
    pub fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["state", "mode"]);
        Self {
            invoked: BothModesCounters {
                chat: vec.counter(&["invoked", "chat"]),
                inline: vec.counter(&["invoked", "inline"]),
            },
            finished: vec.counter(&["finished", "unknown"]),
        }
    }
}

impl DeepLinkedCommandsCounters {
    pub fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["state"]);
        Self {
            invoked_by_command: vec.counter(&["invoked_by_command"]),
            invoked_by_deeplink: vec.counter(&["invoked_by_deeplink"]),
            finished: vec.counter(&["finished"]),
        }
    }
}

impl LanguageCommandCounters {
    pub fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["scope", "state"]);
        let progress = |scope: &str| CommandProgress {
            invoked: vec.counter(&[scope, "invoked"]),
            finished: vec.counter(&[scope, "finished"]),
        };
        Self {
            personal: progress("personal"),
            chat: progress("chat"),
        }
    }

    /// Counters for the personal `/language` (a private chat).
    pub fn personal(&self) -> &CommandProgress {
        &self.personal
    }

    /// Counters for the chat-wide `/language` (a group chat).
    pub fn chat(&self) -> &CommandProgress {
        &self.chat
    }
}

impl CommandProgress {
    pub fn invoked(&self) {
        self.invoked.inc()
    }

    pub fn finished(&self) {
        self.finished.inc()
    }
}

impl ImportCommandCounters {
    pub fn new(reasons: ImportReasons) -> Self {
        let usage = CounterVec::new(
            "command_import_usage_total",
            "count of /import invocations and the imports that finished, by source bot",
            &["state", "bot"],
        );
        let rejected = CounterVec::new(
            "command_import_rejected_total",
            "count of /import invocations answered with what the user has to change, by reason and source bot",
            &["reason", "bot"],
        );
        for bot in CompetitorBotKind::iter().map(Some).chain([None]) {
            let label = import_source_label(bot);
            usage.counter(&["invoked", &label]);
            if bot.is_some() {
                usage.counter(&["finished", &label]);
            }
            for reason in reasons.possible(bot) {
                rejected.counter(&[<&str>::from(reason), &label]);
            }
        }
        Self { usage, rejected, reasons }
    }

    pub fn invoked(&self, bot: Option<CompetitorBotKind>) {
        self.usage.inc(&["invoked", &import_source_label(bot)])
    }

    pub fn finished(&self, bot: Option<CompetitorBotKind>) {
        debug_assert!(bot.is_some(), "an import finished without a source bot");
        self.usage.inc(&["finished", &import_source_label(bot)])
    }

    pub fn rejected(&self, reason: RejectionReason, bot: Option<CompetitorBotKind>) {
        debug_assert!(self.reasons.possible(bot).any(|r| r == reason), "{reason} is not a reason of /import here");
        self.rejected.inc(&[<&str>::from(reason), &import_source_label(bot)])
    }
}

impl ImportReasons {
    fn possible(&self, bot: Option<CompetitorBotKind>) -> impl Iterator<Item = RejectionReason> + '_ {
        let by_source = if bot.is_some() { self.with_source } else { self.without_source };
        self.any_source.iter().chain(by_source).copied()
    }
}

impl RejectionCounter {
    pub fn new(command: &'static str, reasons: &'static [RejectionReason]) -> Self {
        for reason in reasons {
            COMMAND_REJECTIONS.counter(&[command, <&str>::from(*reason)]);
        }
        Self { command, reasons }
    }

    pub fn rejected(&self, reason: RejectionReason) {
        debug_assert!(self.reasons.contains(&reason), "{reason} is not a reason of /{}", self.command);
        COMMAND_REJECTIONS.inc(&[self.command, reason.into()])
    }

    /// Counts the outcome if it is a refusal.
    pub fn count(&self, outcome: &impl RejectableOutcome) {
        if let Some(reason) = outcome.rejection() {
            self.rejected(reason);
        }
    }
}

fn import_source_label(bot: Option<CompetitorBotKind>) -> String {
    bot.map_or_else(|| "none".to_owned(), |kind| Username::from(kind).into())
}
