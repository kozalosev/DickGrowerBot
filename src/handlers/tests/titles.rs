use serde_json::json;
use teloxide::dptree;
use teloxide::dptree::description::Unspecified;
use teloxide::types::Message;
use domain_types::literal;
use crate::domain::primitives::Username;
use crate::domain::objects::BotNames;
use crate::domain::primitives::chat::{ChatTitle, TelegramChatId};
use super::title_to_remember;

const CHAT_ID: i64 = -1001847508954;

#[test]
fn our_command_in_a_group_gives_the_title() {
    let title = title_to_remember(group_message("text", "/grow"), names());
    assert_eq!(title, Some(expected("chat")));

    let title = title_to_remember(group_message("text", "/top@DickGrowerBot"), names());
    assert_eq!(title, Some(expected("chat")));
}

#[test]
fn a_rename_gives_the_new_title() {
    let title = title_to_remember(group_message("new_chat_title", "chat"), names());
    assert_eq!(title, Some(expected("chat")));
}

#[test]
fn other_messages_give_nothing() {
    assert_eq!(title_to_remember(group_message("text", "hello"), names()), None);
    assert_eq!(title_to_remember(group_message("text", "/grow@SomeOtherBot"), names()), None);
    assert_eq!(title_to_remember(group_message("text", "/roll 2d6"), names()), None);
}

/// The branch in `main.rs` has no endpoint of its own, and the command still has to reach the
/// branch that answers it.
#[tokio::test]
async fn a_branch_without_an_endpoint_lets_the_update_through() {
    let tree = dptree::entry::<&str, Unspecified>()
        .branch(dptree::filter_map(Some::<i32>).inspect(|_: i32| {}))
        .branch(dptree::endpoint(|| async { "answered" }));
    let result = tree.dispatch(dptree::deps![1_i32]).await;
    assert_eq!(result, std::ops::ControlFlow::Break("answered"));
}

#[test]
fn a_private_chat_gives_nothing() {
    let msg: Message = serde_json::from_value(json!({
        "chat": {"id": 1253681278, "first_name": "tester", "type": "private"},
        "date": 1675229140,
        "from": {"first_name": "tester", "id": 1253681278, "is_bot": false},
        "message_id": 5,
        "text": "/grow",
    })).expect("couldn't build the message");
    assert_eq!(title_to_remember(msg, names()), None);
}

fn expected(title: &str) -> (TelegramChatId, ChatTitle) {
    (TelegramChatId::new(CHAT_ID), ChatTitle::new(title.to_owned()))
}

/// A message of a supergroup titled "chat", with one more field for its content.
fn group_message(field: &str, value: &str) -> Message {
    let mut json = json!({
        "chat": {"id": CHAT_ID, "title": "chat", "type": "supergroup"},
        "date": 1675229140,
        "from": {"first_name": "tester", "id": 1253681278, "is_bot": false},
        "message_id": 5,
    });
    json[field] = json!(value);
    serde_json::from_value(json).expect("couldn't build the message")
}

fn names() -> BotNames {
    BotNames::new(literal!(Username = "DickGrowerBot"), [])
}
