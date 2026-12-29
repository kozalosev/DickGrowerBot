use std::sync::LazyLock;
use serde_json::json;
use teloxide::dispatching::WorkerBacklog;
use teloxide::types::{ChatId, Update, UserId};
use crate::metrics::{render_metrics, DISPATCHER_BACKLOGGED_QUEUES, DISPATCHER_BACKLOGS};
use super::{queue_of, report_backlog, UpdateQueue};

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

/// A backlog counts once and stays in the gauge until its queue clears, whichever kind it is.
#[test]
fn a_backlog_is_counted_and_stays_in_the_gauge_until_it_clears() {
    let (backlogs, backlogged) = backlog_metrics();
    let queues = [UpdateQueue::Chat(ChatId(GROUP)), UpdateQueue::Presses(UserId(42))];

    for queue in &queues {
        report_backlog(queue, WorkerBacklog::Reached(30));
    }
    assert_eq!(backlog_metrics(), (backlogs + 2, backlogged + 2));

    for queue in &queues {
        report_backlog(queue, WorkerBacklog::Cleared);
    }
    assert_eq!(backlog_metrics(), (backlogs + 2, backlogged));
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

/// The backlogs counted so far and the queues backlogged now.
fn backlog_metrics() -> (u64, i64) {
    LazyLock::force(&DISPATCHER_BACKLOGS);
    LazyLock::force(&DISPATCHER_BACKLOGGED_QUEUES);
    let rendered = render_metrics();
    let value = |name: &str| rendered.lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
        .unwrap_or_else(|| panic!("{name} isn't exported"))
        .to_owned();
    let backlogs = value("dispatcher_backlogs_total").parse().expect("not a count");
    let backlogged = value("dispatcher_backlogged_queues").parse().expect("not a number");
    (backlogs, backlogged)
}
