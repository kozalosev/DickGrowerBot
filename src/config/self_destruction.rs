#[cfg(test)]
#[path = "tests/self_destruction.rs"]
mod tests;

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use crate::config::env::{list_items, parse_sorted_numbers};
use crate::domain::objects::ChatCleanupSettings;
use crate::domain::primitives::{AttemptsCount, DelayMinutes, Limit, RateLimit};

pub use crate::domain::enums::MessageGroup;

/// The latest a message may be scheduled for. Telegram refuses to let a bot delete anything older
/// than 48 hours, and the hour of headroom is for everything that happens between the moment a
/// message falls due and the moment the request goes out: the poll interval, the lease, the
/// warning's grace period and the waits between failed attempts. Scheduled at the full 48, a
/// message would be past the limit before it was ever tried.
pub const MAX_DELAY: Duration = Duration::from_hours(47);

/// What the bot does with the command behind a self-destructing answer. The default takes both
/// away: a chat that asked for the answers to go wants no half-dialogues left behind, and the
/// command is only touched where the bot may delete messages anyway.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, strum_macros::Display, strum_macros::EnumString)]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum DeletionMode {
    /// Nothing self-destructs, whatever the delays say.
    Disabled,
    /// The answer always goes; the command goes too when the bot is allowed to remove it.
    #[default]
    Enabled,
    /// The answer goes only together with its command — all or nothing.
    OnlyWithCommand,
    /// The answer goes, the command is never touched and Telegram is never asked about the rights.
    WithoutCommand,
}

/// The groups whose inline messages are replaced with a placeholder, as a set that stays `Copy`.
/// Parsed from a comma-separated list of group names; an empty list disables the inline half.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct InlineGroups(u8);

impl InlineGroups {
    fn bit(group: MessageGroup) -> u8 {
        1 << (group as u8)
    }

    pub fn contains(&self, group: MessageGroup) -> bool {
        self.0 & Self::bit(group) != 0
    }

    pub fn is_empty(&self) -> bool {
        self.0 == 0
    }
}

impl FromStr for InlineGroups {
    type Err = strum::ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        list_items(s)
            .try_fold(0, |acc, name| MessageGroup::from_str(&name.to_lowercase())
                .map(|group| acc | Self::bit(group)))
            .map(Self)
    }
}

impl std::fmt::Display for InlineGroups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use strum::IntoEnumIterator;
        let names = MessageGroup::iter()
            .filter(|group| self.contains(*group))
            .map(|group| group.to_string())
            .collect::<Vec<_>>();
        f.write_str(&names.join(","))
    }
}

/// What becomes of an inline message when its time comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineRemoval {
    /// The bot may delete it, and nothing is left behind.
    Delete,
    /// The bot can only rewrite it into the placeholder.
    Shrink,
}

impl InlineRemoval {
    pub fn via_deletion(self) -> bool {
        matches!(self, Self::Delete)
    }
}

/// The delays `/cleanup` offers a chat to choose from, in minutes, sorted and without repetitions.
///
/// Only real delays are held here: "keep for ever" and "as the bot does" are added by the picker
/// itself, so no list can leave a chat with a choice it can't take back. A zero and anything past
/// [`MAX_DELAY`] are dropped when the variable is read — the first says nothing the picker doesn't
/// already offer, and the second is a delay the bot could never honour.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DelayOptions(Arc<[DelayMinutes]>);

/// A minute for the impatient, an hour for the tolerant, and three steps in between. Unset means
/// this rather than nothing, because a bot that offers no delays offers no choice worth the
/// command; a list emptied on purpose still says "keep things only".
impl Default for DelayOptions {
    fn default() -> Self {
        Self([1, 5, 15, 60, 180].map(DelayMinutes::new).into())
    }
}

impl DelayOptions {
    pub fn iter(&self) -> impl Iterator<Item = DelayMinutes> + '_ {
        self.0.iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl FromStr for DelayOptions {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let minutes = parse_sorted_numbers(s)?
            .into_iter()
            .filter(|value| {
                let acceptable = *value > 0 && u64::from(*value) * 60 <= MAX_DELAY.as_secs();
                if !acceptable {
                    tracing::warn!(minutes = %value, "a suggested delay is dropped: it is either zero or past the limit");
                }
                acceptable
            })
            .map(DelayMinutes::new)
            .collect();
        Ok(Self(minutes))
    }
}

impl std::fmt::Display for DelayOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let values = self.iter()
            .map(|minutes| minutes.to_string())
            .collect::<Vec<_>>();
        f.write_str(&values.join(","))
    }
}

/// Per-group self-destruction delays and tuning. A zero group delay means messages of
/// that group are permanent. The default (all-zero) disables the feature entirely, so it
/// ships dark.
#[derive(Clone, Default)]
pub struct SelfDestructionConfig {
    pub notice: Duration,
    pub report: Duration,
    pub event: Duration,
    pub application: Duration,
    /// The delays a chat may choose from with `/cleanup`. An empty list leaves it nothing to pick,
    /// so its administrators can only keep messages that the bot would otherwise take away.
    pub delay_options: DelayOptions,
    /// Visible characters an average reader gets through per minute; the base delay of a
    /// long message is stretched to at least its estimated reading time. A value of 0
    /// disables the reading-time adjustment.
    pub reading_speed_cpm: u64,
    /// Grace period during which the message is replaced with a "will be deleted" warning
    /// before it is actually removed. Zero deletes the message without any warning.
    pub warning: Duration,
    pub mode: DeletionMode,
    /// How often the worker looks for the messages whose time has come.
    pub poll_interval: Duration,
    /// How many messages one run of the worker takes on.
    pub batch_size: Limit,
    /// How many messages past Telegram's limit one statement of the startup cleanup finishes as
    /// expired. It bounds the rows that statement locks and the time it may spend inside
    /// `statement_timeout`, not how much gets cleared: the cleanup repeats until nothing is left.
    pub expiry_batch_size: Limit,
    /// How many of them it acts on at once. What one run gets through is this many messages per
    /// round trip to Telegram, so this is the knob for throughput and `batch_size` only bounds how
    /// much a run claims.
    pub concurrency: Limit,
    /// How many requests to Telegram the whole worker may make in a second; the ones over it wait.
    /// Zero leaves the worker unpaced.
    pub requests_per_sec: RateLimit,
    /// How long a claimed batch stays out of every other worker's reach.
    pub lease: Duration,
    pub inline_groups: InlineGroups,
    /// How long a message rests after a failure that is worth another attempt.
    pub retry_delay: Duration,
    /// The longest a message may rest between two attempts, however many have failed.
    pub max_retry_delay: Duration,
    /// How many attempts a message gets before the row is marked `failed` and left alone.
    pub max_attempts: AttemptsCount,
    /// How long a finished row (expired or failed) is kept before the cleaning process removes it.
    /// Zero keeps them for ever, which is what makes the queue's own history readable.
    pub retention: Duration,
    /// How many of Telegram's rate-limit refusals in a minute stop the worker for a while. Zero
    /// never stops it.
    pub pause_threshold: RateLimit,
    /// How long the worker rests once they do.
    pub pause_for: Duration,
}

impl SelfDestructionConfig {
    /// The configured delay for a group, or `None` if the group is permanent (a zero delay, or
    /// the whole feature switched off). Delays longer than [`MAX_DELAY`] are cut down to it.
    pub fn delay_for(&self, group: MessageGroup) -> Option<Duration> {
        if let DeletionMode::Disabled = self.mode {
            return None
        }
        self.capped(self.base_delay(group))
    }

    /// The same for a chat that chose for itself: the delay it picked, zero minutes meaning it
    /// wants the group kept for ever. A chat that chose nothing gets [`Self::delay_for`].
    ///
    /// A value that is no longer among [`Self::delay_options`] still applies: the list is a
    /// suggestion for the next press, not a rule about what may already be stored.
    pub fn delay_for_chat(&self, group: MessageGroup, settings: &ChatCleanupSettings) -> Option<Duration> {
        if let DeletionMode::Disabled = self.mode {
            return None
        }
        match settings.get(group) {
            Some(minutes) => self.capped(Duration::from_mins(u64::from(minutes.value()))),
            None => self.delay_for(group),
        }
    }

    /// How long an inline message lives, given how it goes. A deleted message leaves nothing
    /// behind, so it follows the chat's delays like any other; one that can only be shrunk follows
    /// [`Self::inline_delay_for_chat`].
    pub fn inline_delay(
        &self,
        group: MessageGroup,
        settings: &ChatCleanupSettings,
        removal: InlineRemoval,
    ) -> Option<Duration> {
        match removal {
            InlineRemoval::Delete => self.delay_for_chat(group, settings),
            InlineRemoval::Shrink => self.inline_delay_for_chat(group, settings),
        }
    }

    /// How long an inline message of this group lives in a chat when it can only be rewritten into
    /// the placeholder, or `None` when it is left alone.
    ///
    /// The placeholder stays in the chat for good, so a chat that said nothing about them follows
    /// [`Self::inline_groups`] — the operator's list of what may be touched at all. A chat that did
    /// say something decides for itself, and the delay is its own either way.
    pub fn inline_delay_for_chat(
        &self,
        group: MessageGroup,
        settings: &ChatCleanupSettings,
    ) -> Option<Duration> {
        let allowed = settings.compresses_inline()
            .unwrap_or_else(|| self.inline_groups.contains(group));
        allowed.then(|| self.delay_for_chat(group, settings)).flatten()
    }

    /// Whether this chat's inline messages are shrunk at all — the position the picker's switch
    /// shows. A chat that said nothing is summed up by whether the bot opened any group for inline
    /// at all, because a switch has no room for "some of them".
    pub fn compresses_inline_for_chat(&self, settings: &ChatCleanupSettings) -> bool {
        settings.compresses_inline()
            .unwrap_or_else(|| !self.inline_groups.is_empty())
    }

    /// Whether anything at all may self-destruct — used to decide if the worker is worth spawning.
    ///
    /// A chat may pick a delay for a group the bot itself keeps for ever, so the offered list
    /// counts as much as the four delays do. With nothing offered, a chat can only keep messages.
    pub fn enabled(&self) -> bool {
        use strum::IntoEnumIterator;
        MessageGroup::iter().any(|group| self.delay_for(group).is_some())
            || (self.configurable() && !self.delay_options.is_empty())
    }

    /// Whether a chat may be offered the setting at all. `DISABLED` is the operator's kill switch:
    /// there is nothing to configure under it.
    pub fn configurable(&self) -> bool {
        !matches!(self.mode, DeletionMode::Disabled)
    }

    fn base_delay(&self, group: MessageGroup) -> Duration {
        match group {
            MessageGroup::Notice => self.notice,
            MessageGroup::Report => self.report,
            MessageGroup::Event => self.event,
            MessageGroup::Application => self.application,
        }
    }

    /// A delay as it is actually used: cut down to [`MAX_DELAY`], and `None` when it means
    /// "permanent".
    fn capped(&self, delay: Duration) -> Option<Duration> {
        (!delay.is_zero()).then(|| delay.min(MAX_DELAY))
    }

    /// Whether the command behind an answer is scheduled together with it.
    pub fn deletes_commands(&self) -> bool {
        matches!(self.mode, DeletionMode::Enabled | DeletionMode::OnlyWithCommand)
    }

    /// Whether an answer whose command can't be deleted is left alone as well.
    pub fn requires_command(&self) -> bool {
        matches!(self.mode, DeletionMode::OnlyWithCommand)
    }
}
