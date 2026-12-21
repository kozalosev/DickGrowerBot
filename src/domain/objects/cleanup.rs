#[cfg(test)]
#[path = "tests/cleanup.rs"]
mod tests;

use std::collections::BTreeMap;
use derive_more::Constructor;
use crate::domain::enums::MessageGroup;
use crate::domain::primitives::DelayMinutes;

/// What a chat decided about the bot's own messages in it: how long each kind lives, and whether
/// the inline ones are shrunk to a placeholder at all.
///
/// A group that isn't in the map follows the bot's own configuration, and a group set to zero
/// minutes is kept for ever. The three states are all distinct: "keep these" and "you decide" lead
/// to the same message staying, but only the first of them survives the operator changing his mind.
/// The inline flag is a tri-state for the same reason.
///
/// All-empty is the default: a chat that never touched the setting has no `cleanup` key at all.
#[derive(Debug, Default, Clone, PartialEq, Eq, Constructor, serde::Serialize, serde::Deserialize)]
pub struct ChatCleanupSettings {
    delays: BTreeMap<MessageGroup, DelayMinutes>,
    /// Whether an inline message is replaced with the placeholder when its time is up. `None`
    /// leaves that to [`crate::config::SelfDestructionConfig::inline_groups`] — an inline message
    /// can't be deleted, only rewritten, so the bot's own list is the more careful default.
    inline: Option<bool>,
}

impl ChatCleanupSettings {
    /// How long the chat wants this group to live, or `None` when it left the choice to the bot.
    pub fn get(&self, group: MessageGroup) -> Option<DelayMinutes> {
        self.delays.get(&group).copied()
    }

    /// Whether the chat wants its inline messages shrunk, or `None` when it said nothing about them.
    pub fn compresses_inline(&self) -> Option<bool> {
        self.inline
    }

    /// Whether the chat follows the bot's configuration in everything.
    pub fn is_default(&self) -> bool {
        self.delays.is_empty() && self.inline.is_none()
    }
}
