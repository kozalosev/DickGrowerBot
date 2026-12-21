//! Which updates are handled one after another. The dispatcher gives each key a queue of its own:
//! updates under one key are handled one at a time and in order, different keys concurrently.
//! An update with no key is handled at once, alongside everything else.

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

#[cfg(test)]
mod tests {
    use serde_json::json;
    use teloxide::types::{ChatId, Update, UserId};
    use super::{queue_of, UpdateQueue};

    const GROUP: i64 = -1001234567890;
    const OTHER_GROUP: i64 = -1009876543210;

    #[test]
    fn messages_queue_by_chat() {
        let queue = queue_of(&message(GROUP, 42));
        assert_eq!(queue, Some(UpdateQueue::Chat(ChatId(GROUP))));
    }

    #[test]
    fn presses_queue_by_user_whatever_the_chat() {
        let here = queue_of(&press(Some(GROUP), 42));
        let there = queue_of(&press(Some(OTHER_GROUP), 42));
        let inline = queue_of(&press(None, 42));
        let someone_else = queue_of(&press(Some(GROUP), 43));

        assert_eq!(here, Some(UpdateQueue::Presses(UserId(42))));
        assert_eq!(there, here);
        assert_eq!(inline, here);
        assert_eq!(someone_else, Some(UpdateQueue::Presses(UserId(43))));
    }

    #[test]
    fn presses_in_a_private_chat_share_its_queue() {
        let message = queue_of(&message(42, 42));
        let press = queue_of(&press(Some(42), 42));

        assert_eq!(message, Some(UpdateQueue::Chat(ChatId(42))));
        assert_eq!(press, message);
    }

    #[test]
    fn presses_and_membership_queue_apart_from_messages() {
        let messages = queue_of(&message(GROUP, 42));
        let presses = queue_of(&press(Some(GROUP), 42));
        let membership = queue_of(&membership(GROUP));

        assert_eq!(membership, Some(UpdateQueue::Membership(ChatId(GROUP))));
        assert_ne!(presses, messages);
        assert_ne!(membership, messages);
    }

    #[test]
    fn inline_queries_have_no_queue() {
        assert_eq!(queue_of(&inline_query(42)), None);
    }

    fn message(chat_id: i64, uid: u64) -> Update {
        parse(json!({
            "update_id": 1,
            "message": {
                "message_id": 1,
                "date": 0,
                "chat": chat(chat_id),
                "from": user(uid),
                "text": "/grow"
            }
        }))
    }

    fn press(chat_id: Option<i64>, uid: u64) -> Update {
        let mut query = json!({
            "id": "7",
            "from": user(uid),
            "chat_instance": "1",
            "data": "page:2"
        });
        match chat_id {
            Some(chat_id) => query["message"] = json!({
                "message_id": 1,
                "date": 0,
                "chat": chat(chat_id),
                "text": "top"
            }),
            None => query["inline_message_id"] = json!("AAAAAA"),
        }
        parse(json!({ "update_id": 1, "callback_query": query }))
    }

    fn membership(chat_id: i64) -> Update {
        let bot = json!({ "id": 1, "is_bot": true, "first_name": "Bot" });
        parse(json!({
            "update_id": 1,
            "my_chat_member": {
                "chat": chat(chat_id),
                "from": user(42),
                "date": 0,
                "old_chat_member": { "user": bot, "status": "member" },
                "new_chat_member": { "user": bot, "status": "left" }
            }
        }))
    }

    fn inline_query(uid: u64) -> Update {
        parse(json!({
            "update_id": 1,
            "inline_query": { "id": "1", "from": user(uid), "query": "", "offset": "" }
        }))
    }

    fn chat(chat_id: i64) -> serde_json::Value {
        if chat_id > 0 {
            json!({ "id": chat_id, "type": "private", "first_name": "Tester" })
        } else {
            json!({ "id": chat_id, "type": "supergroup", "title": "Test" })
        }
    }

    fn user(uid: u64) -> serde_json::Value {
        json!({ "id": uid, "is_bot": false, "first_name": "Tester" })
    }

    fn parse(json: serde_json::Value) -> Update {
        let update: Update = serde_json::from_str(&json.to_string()).expect("couldn't build the update");
        assert!(!matches!(update.kind, teloxide::types::UpdateKind::Error(_)), "{:?}", update.kind);
        update
    }
}
