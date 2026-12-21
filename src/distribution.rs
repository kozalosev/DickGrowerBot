//! Which updates are handled one after another. The dispatcher gives each key a queue of its own:
//! updates under one key are handled one at a time and in order, different keys concurrently.
//! An update with no key is handled at once, alongside everything else.

#[cfg(test)]
#[path = "tests/distribution.rs"]
mod tests;

use teloxide::dispatching::WorkerBacklog;
use teloxide::types::{ChatId, Update, UpdateKind, UserId};
use crate::metrics;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum UpdateQueue {
    /// A chat's messages, and the presses in a private chat: dialogues live there, and a dialogue's
    /// next step must find the state the previous one left.
    Chat(ChatId),
    /// A user's presses in groups and on inline messages: two quick taps on a toggle must not both
    /// start from the same value.
    Presses(UserId),
    /// The bot's membership in a chat: the rights remembered must be the latest ones.
    Membership(ChatId),
}

pub fn queue_of(update: &Update) -> Option<UpdateQueue> {
    match &update.kind {
        UpdateKind::CallbackQuery(query) => match update.chat() {
            Some(chat) if chat.is_private() => Some(UpdateQueue::Chat(chat.id)),
            _ => Some(UpdateQueue::Presses(query.from.id)),
        },
        UpdateKind::MyChatMember(member) => Some(UpdateQueue::Membership(member.chat.id)),
        _ => update.chat().map(|chat| UpdateQueue::Chat(chat.id)),
    }
}

/// Runs while the queue is locked, so it only counts and logs.
pub fn report_backlog(queue: &UpdateQueue, event: WorkerBacklog) {
    let (chat_id, uid) = match queue {
        UpdateQueue::Chat(chat) | UpdateQueue::Membership(chat) => (Some(chat.0), None),
        UpdateQueue::Presses(user) => (None, Some(user.0)),
    };
    match event {
        WorkerBacklog::Reached(pending) => {
            metrics::DISPATCHER_BACKLOGS.inc();
            metrics::DISPATCHER_BACKLOGGED_QUEUES.inc();
            tracing::warn!(queue = ?queue, chat_id, uid, pending, "a queue of updates is backlogged");
        },
        WorkerBacklog::Cleared => {
            metrics::DISPATCHER_BACKLOGGED_QUEUES.dec();
            tracing::info!(queue = ?queue, chat_id, uid, "a backlogged queue of updates is clear again");
        },
    }
}
