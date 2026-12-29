use teloxide::types::{CallbackQuery, Message};
use domain_types::literal;
use crate::domain::primitives::Username;
use crate::domain::objects::BotNames;
use crate::domain::primitives::chat::{ChatIdKind, TelegramChatId, TopicId};
use std::time::Duration;
use chrono::{DateTime, TimeDelta, Utc};
use super::{callback_topic, is_gated_by_topic, is_our_command, is_stale};

#[test]
fn test_our_command_in_a_forum_is_gated() {
    assert!(is_gated_by_topic(message("/grow", true, Some(42)), names()));
    // the General topic carries no thread id of its own
    assert!(is_gated_by_topic(message("/grow", true, None), names()));
    assert!(is_gated_by_topic(message("/grow@DickGrowerBot arg", true, Some(42)), names()));
    // Telegram's menu is not consistent about the case of the username it appends
    assert!(is_gated_by_topic(message("/grow@dickgrowerbot", true, Some(42)), names()));
    assert!(is_gated_by_topic(message("/grow@DickGrowerGame", true, Some(42)), names()));
}

/// A group usually holds several bots. Answering for a command aimed at one of them would
/// be noise from a bot that was just told to be quieter, so the addressee is checked.
#[test]
fn test_another_bots_command_is_not_gated() {
    assert!(!is_gated_by_topic(message("/grow@SomeOtherBot", true, Some(42)), names()));
    assert!(!is_gated_by_topic(message("/start@SomeOtherBot", true, Some(42)), names()));
}

/// Same reasoning for a bare command we simply don't have: it belongs to someone else.
#[test]
fn test_a_command_we_dont_have_is_not_gated() {
    assert!(!is_gated_by_topic(message("/roll 2d6", true, Some(42)), names()));
    assert!(!is_gated_by_topic(message("/", true, Some(42)), names()));
}

/// Every message of a forbidden topic would otherwise get a notice, which is noisier than
/// the bot the setting was meant to quiet.
#[test]
fn test_an_ordinary_message_is_not_gated() {
    assert!(!is_gated_by_topic(message("hello", true, Some(42)), names()));
    assert!(!is_gated_by_topic(message("not a /grow", true, Some(42)), names()));
}

/// A supergroup linked to a channel puts a thread id on discussion-thread messages too,
/// and those aren't topics.
#[test]
fn test_a_non_forum_is_never_gated() {
    assert!(!is_gated_by_topic(message("/grow", false, Some(42)), names()));
    assert!(!is_gated_by_topic(message("/grow", false, None), names()));
}

/// `/topics` is not exempted here: it is a branch of its own above this gate, so a
/// `/topics` message never reaches the predicate at all. This pins that down — if the
/// branch is ever moved below the gate, the reminder is right here.
#[test]
fn test_the_topics_command_is_exempted_by_the_branch_order_only() {
    assert!(is_gated_by_topic(message("/topics", true, Some(42)), names()));
}

/// The rate limiter counts the commands in every chat, a forum or not.
#[test]
fn test_our_commands_are_recognized_outside_forums_too() {
    assert!(is_our_command(&message("/help", false, None), &names()));
    assert!(is_our_command(&message("/help@DickGrowerBot", false, None), &names()));
    assert!(is_our_command(&message("/help@dickgrowergame", false, None), &names()));
    assert!(!is_our_command(&message("/help@SomeOtherBot", false, None), &names()));
    assert!(!is_our_command(&message("help me", false, None), &names()));
}

#[test]
fn test_a_button_in_a_forum_is_judged_by_its_topic() {
    let query = callback("pvp:1:2", Some(message("/pvp", true, Some(42))));
    let topic = callback_topic(&query);
    assert_eq!(topic, Some((ChatIdKind::ID(TelegramChatId::new(-1001847508954)), TopicId::new(42))));

    // the General topic carries no thread id of its own
    let query = callback("pvp:1:2", Some(message("/pvp", true, None)));
    let topic = callback_topic(&query).map(|(_, topic)| topic);
    assert_eq!(topic, Some(TopicId::GENERAL));
}

/// The picker's buttons are the way back out of a restriction, so they are never judged
/// by it — pressing one inside a forbidden topic has to keep working.
#[test]
fn test_the_pickers_own_buttons_are_never_judged() {
    let query = callback("topics:1:0:all", Some(message("/topics", true, Some(42))));
    assert_eq!(callback_topic(&query), None);
}

#[test]
fn test_a_button_outside_a_forum_is_never_judged() {
    let query = callback("pvp:1:2", Some(message("/pvp", false, Some(42))));
    assert_eq!(callback_topic(&query), None);
}

/// An inline message, or one too old for Telegram to attach, leaves nothing to judge by —
/// no chat kind and no topic — so the gate has to let it through rather than guess.
#[test]
fn test_a_button_without_a_message_is_never_judged() {
    let query = callback("pvp:1:2", None);
    assert_eq!(callback_topic(&query), None);
}

#[test]
fn a_command_older_than_the_limit_is_stale() {
    let now = Utc::now();
    let max_age = Duration::from_mins(10);
    assert!(is_stale(now - TimeDelta::minutes(11), max_age, now));
    assert!(!is_stale(now - TimeDelta::minutes(9), max_age, now));
}

#[test]
fn a_zero_limit_keeps_every_command() {
    let now = Utc::now();
    assert!(!is_stale(DateTime::UNIX_EPOCH, Duration::ZERO, now));
}

/// A clock behind Telegram's makes a fresh message look as if it came from the future.
#[test]
fn a_message_from_the_future_is_not_stale() {
    let now = Utc::now();
    assert!(!is_stale(now + TimeDelta::minutes(30), Duration::from_mins(10), now));
}

/// A message of the given text, in a supergroup that either is a forum or isn't. Built
/// from JSON because a `Message` has far more fields than a test wants to name.
fn message(text: &str, is_forum: bool, thread_id: Option<i32>) -> Message {
    let thread = thread_id
        .map(|id| format!(r#""message_thread_id":{id},"is_topic_message":true,"#))
        .unwrap_or_default();
    let json = format!(r#"{{
                "chat": {{"id":-1001847508954,"is_forum":{is_forum},"title":"chat","type":"supergroup"}},
                "date": 1675229140,
                "from": {{"first_name":"tester","id":1253681278,"is_bot":false}},
                {thread}"message_id": 5,
                "text": "{text}"
            }}"#);
    serde_json::from_str(&json).expect("couldn't build the message")
}

/// The bot the commands are addressed to in the tests below.
fn names() -> BotNames {
    BotNames::new(literal!(Username = "DickGrowerBot"), [literal!(Username = "DickGrowerGame")])
}

fn callback(data: &str, message: Option<Message>) -> CallbackQuery {
    let message = message
        .map(|msg| serde_json::to_string(&msg).expect("couldn't serialize the message"))
        .unwrap_or_else(|| "null".to_owned());
    let json = format!(r#"{{
                "id": "1",
                "from": {{"first_name":"tester","id":1253681278,"is_bot":false}},
                "chat_instance": "1",
                "data": "{data}",
                "message": {message}
            }}"#);
    serde_json::from_str(&json).expect("couldn't build the callback query")
}
