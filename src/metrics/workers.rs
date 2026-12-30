#[cfg(test)]
#[path = "tests/workers.rs"]
mod tests;

use strum::IntoEnumIterator;
use crate::config::MessageGroup;
use crate::repo::{BroadcastState, DeletionState, MessageKind};
use super::primitives::{Counter, CounterVec};

/// Counts the messages the self-destruction feature took care of, labeled by message group and
/// kind (the lowercase `MessageGroup` and `MessageKind` Display strings) and by outcome. An
/// inline message is never deleted, only replaced, so its `removed` means "the placeholder is up".
pub struct SelfDestructionCounters(CounterVec);

impl SelfDestructionCounters {
    pub fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["group", "kind", "outcome"]);
        for group in MessageGroup::iter() {
            for kind in MessageKind::iter() {
                for state in DeletionState::TERMINAL {
                    vec.counter(&[&group.to_string(), &kind.to_string(), &state.to_string()]);
                }
            }
        }
        Self(vec)
    }

    /// Records how one message ended. Called once per message, with the state its row is left in.
    /// So the sum of all outcomes is the number of messages the worker finished with, and the
    /// share of each outcome means something on its own.
    pub fn record(&self, group: MessageGroup, kind: MessageKind, state: DeletionState) {
        self.record_many(group, kind, state, 1)
    }

    /// `count` messages of one group and kind ended in `state` at once.
    pub fn record_many(&self, group: MessageGroup, kind: MessageKind, state: DeletionState, count: u64) {
        self.0.counter(&[&group.to_string(), &kind.to_string(), &state.to_string()]).inc_by(count)
    }
}

/// The attempts that failed but were worth making again. The outcome above says nothing about
/// them, so they are counted here.
pub struct SelfDestructionRetryCounters(CounterVec);

impl SelfDestructionRetryCounters {
    pub fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["group", "kind"]);
        for group in MessageGroup::iter() {
            for kind in MessageKind::iter() {
                vec.counter(&[&group.to_string(), &kind.to_string()]);
            }
        }
        Self(vec)
    }

    pub fn record(&self, group: MessageGroup, kind: MessageKind) {
        self.0.counter(&[&group.to_string(), &kind.to_string()]).inc()
    }
}

/// Counters of the regular shrink job: the runs, the shrunk dicks, and the summaries the chats are
/// owed. Without them the job is visible in the logs only.
///
/// Whether the scheduler is alive is answered by `regular_shrink_last_run_timestamp_seconds` rather than by
/// any of these: a counter that moves once a day reads zero both when nothing happened and when
/// nobody scraped it before the process restarted, and nothing afterward tells the two apart.
pub struct RegularShrinkCounters {
    runs: CounterVec,
    victims: CounterVec,
    broadcasts: CounterVec,
    retries: Counter,
}

impl RegularShrinkCounters {
    pub fn new() -> Self {
        let runs = CounterVec::new("regular_shrink_run_total",
            "count of regular shrink runs by outcome: succeeded when dicks were shrunk, empty when there was nothing to shrink today, failed when at least one batch of the run errored", &["outcome"]);
        let victims = CounterVec::new("regular_shrink_victims_total",
            "count of dicks shrunk, by how their owners get to hear about it: broadcast when their chat can be messaged, inline_only when it can't and the shrinks command is the only way to see it, unreachable when the bot can't post to their chat anymore", &["delivery"]);
        let broadcasts = CounterVec::new("regular_shrink_broadcast_total",
            "count of per-chat shrink summaries by outcome, one sample per chat and not per victim: sent, unreachable when Telegram rejected it because the bot can't post to that chat at all (which marks the chat), expired when it waited until it stopped being worth sending, failed when every attempt failed, and skipped for chats already marked and never queued", &["outcome"]);
        let retries = Counter::new("regular_shrink_broadcast_retries_total",
            "count of failed attempts to send a summary that were worth another one; not an outcome, so the outcomes above still add up to the number of summaries");
        for outcome in ["succeeded", "empty", "failed"] {
            runs.counter(&[outcome]);
        }
        for delivery in ["broadcast", "inline_only", "unreachable"] {
            victims.counter(&[delivery]);
        }
        // The four terminal states, spelled the way the table spells them, plus the one ending that
        // never reaches the queue at all.
        for state in BroadcastState::TERMINAL {
            broadcasts.counter(&[&state.to_string()]);
        }
        broadcasts.counter(&["skipped"]);
        Self { runs, victims, broadcasts, retries }
    }

    /// A run that shrank at least one dick.
    pub fn run_succeeded(&self) {
        self.runs.counter(&["succeeded"]).inc()
    }

    /// A run that found nothing to shrink. A normal day, not a problem.
    pub fn run_empty(&self) {
        self.runs.counter(&["empty"]).inc()
    }

    /// A run where the SQL statement failed. Nothing was shrunk and nothing was announced.
    pub fn run_failed(&self) {
        self.runs.counter(&["failed"]).inc()
    }

    /// `count` dicks shrunk in chats the bot can post to.
    pub fn victims_to_broadcast(&self, count: u64) {
        self.victims.counter(&["broadcast"]).inc_by(count)
    }

    /// `count` dicks shrunk in inline-only chats. Such chats get no summary message.
    pub fn victims_inline_only(&self, count: u64) {
        self.victims.counter(&["inline_only"]).inc_by(count)
    }

    /// `count` dicks shrunk in chats the bot can't post to anymore. They get no summary message
    /// either, until someone brings the bot back and runs a command there.
    pub fn victims_unreachable(&self, count: u64) {
        self.victims.counter(&["unreachable"]).inc_by(count)
    }

    /// One summary reached a state it never leaves. Counted where the row is written, so the table
    /// and this counter can't say different things.
    pub fn broadcast_finished(&self, state: BroadcastState) {
        self.broadcasts_finished(state, 1)
    }

    /// `count` summaries ended in `state` at once.
    pub fn broadcasts_finished(&self, state: BroadcastState, count: u64) {
        self.broadcasts.counter(&[&state.to_string()]).inc_by(count)
    }

    /// One attempt failed for a reason worth another attempt. Not an ending: the summary is counted
    /// again later, under whatever it does end as.
    pub fn broadcast_retried(&self) {
        self.retries.inc()
    }

    /// `count` chats were never queued: they had already been marked unreachable.
    pub fn broadcast_skipped(&self, count: u64) {
        self.broadcasts.counter(&["skipped"]).inc_by(count)
    }
}
