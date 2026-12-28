use rust_i18n::t;
use serde_json::{json, Value};
use teloxide::types::{InlineKeyboardButtonKind, UserId};
use crate::config::AppConfig;
use crate::domain::objects::AllowedTopics;
use crate::domain::primitives::LanguageCode;
use crate::domain::primitives::chat::{ChatIdKind, ChatIdPartiality, TelegramChatId, TopicId};
use crate::handlers::topics::{build_keyboard, TopicsAction, TopicsCallbackData};
use crate::handlers::utils::callbacks::{build_callback_query, CallbackDataWithPrefix};
use crate::repo::test::{OPPONENT_NAME, OPPONENT_UID, UID};
use crate::test_bot::{alerts, default_answer, message, other_user, press, press_by, texts, Chat, TestBot};
use crate::test_bot::{FORUM_TOPIC, GROUP_ID};

/// The buttons of every picker already sent carry this exact layout, so it is a contract with
/// the past, not an implementation detail — a `Display` that renders it differently would
/// answer those presses with "invalid data".
#[test]
fn test_callback_data_wire_format() {
    let data = TopicsCallbackData {
        uid: UserId(12345),
        current: TopicId::new(7),
        action: TopicsAction::Allow(TopicId::new(42)),
    };
    assert_eq!(data.to_data_string(), "topics:12345:7:a:42");

    let data = TopicsCallbackData {
        uid: UserId(12345),
        current: TopicId::GENERAL,
        action: TopicsAction::AllowAll,
    };
    assert_eq!(data.to_data_string(), "topics:12345:0:all");
}

/// Lifting a restriction is only on offer when there is one to lift.
#[test]
fn test_the_unrestricted_chat_is_only_offered_to_narrow_down() {
    let actions = keyboard_actions(&AllowedTopics::default(), TopicId::new(7));
    assert_eq!(actions, vec!["topics:1:7:a:7"]);
}

#[test]
fn test_a_restricted_chat_can_always_lift_the_restriction() {
    // standing in an allowed topic: forbid it, or drop the restriction
    let actions = keyboard_actions(&allowed_topics(&[7, 42]), TopicId::new(7));
    assert_eq!(actions, vec!["topics:1:7:f:7", "topics:1:7:all"]);

    // standing in a forbidden one: allow it, or drop the restriction
    let actions = keyboard_actions(&allowed_topics(&[42]), TopicId::new(7));
    assert_eq!(actions, vec!["topics:1:7:a:7", "topics:1:7:all"]);
}

#[test]
fn test_callback_data_round_trip() {
    for action in [TopicsAction::Allow(TopicId::new(42)),
                   TopicsAction::Forbid(TopicId::GENERAL),
                   TopicsAction::AllowAll] {
        let parsed = round_trip(action);
        assert_eq!(parsed.uid, UserId(12345));
        assert_eq!(parsed.current, TopicId::new(7));
        assert_eq!(parsed.action, action);
    }
}

/// The picker is only for a forum, and only an administrator gets it.
#[tokio::test]
async fn only_a_forum_admin_gets_the_picker() {
    let bot = TestBot::start(AppConfig::default()).await;
    let answer = bot.send(message(Chat::Group, "/topics")).await;
    assert_eq!(texts(&answer), [t!("commands.topics.errors.not_a_forum", locale = "en")]);

    let answer = bot.send(message(Chat::Forum, "/topics")).await;
    assert_eq!(texts(&answer), [t!("commands.topics.state.unrestricted", locale = "en")]);
    let (_, reply) = answer.iter()
        .find(|(path, _)| path.ends_with("SendMessage"))
        .expect("no reply");
    let button = &reply["reply_markup"]["inline_keyboard"][0][0]["callback_data"];
    assert_eq!(button, &format!("topics:{UID}:{FORUM_TOPIC}:a:{FORUM_TOPIC}"));

    let no_admins = |method: &str, body: &Value| match method {
        "GetChatAdministrators" => json!({ "ok": true, "result": [] }),
        _ => default_answer(method, body),
    };
    let bot = TestBot::answering(AppConfig::default(), no_admins).await;
    let answer = bot.send(message(Chat::Forum, "/topics")).await;
    assert_eq!(texts(&answer), [t!("commands.topics.errors.admins_only", locale = "en")]);
}

/// The buttons confine the bot to the topic, forbid it there and lift the restriction, and the
/// picker shows each new state. Only the administrator who opened it may press.
#[tokio::test]
async fn the_picker_confines_forbids_and_lifts() {
    let bot = TestBot::start(AppConfig::default()).await;
    let topics = &bot.services.topic_policy;
    let chat = ChatIdKind::ID(TelegramChatId::new(GROUP_ID));
    let here = TopicId::new(FORUM_TOPIC);

    let answer = bot.send(press(Chat::Forum, &format!("topics:{UID}:{FORUM_TOPIC}:a:{FORUM_TOPIC}"))).await;
    assert_eq!(edited_text(&answer), t!("commands.topics.state.allowed_here", locale = "en", count = 1));
    let allowed = topics.allowed(&chat).await;
    assert!(allowed.allows(here) && allowed.count() == 1);

    topics.allow_topic(&ChatIdPartiality::Specific(chat.clone()), TopicId::new(5))
        .await.expect("couldn't allow another topic");
    let answer = bot.send(press(Chat::Forum, &format!("topics:{UID}:{FORUM_TOPIC}:f:{FORUM_TOPIC}"))).await;
    assert_eq!(edited_text(&answer), t!("commands.topics.state.forbidden_here", locale = "en", count = 1));
    assert!(!topics.allowed(&chat).await.allows(here));

    let stranger = other_user(OPPONENT_UID, OPPONENT_NAME);
    let answer = bot.send(press_by(Chat::Forum, 1, &format!("topics:{UID}:{FORUM_TOPIC}:all"), stranger)).await;
    assert_eq!(alerts(&answer), [t!("inline.callback.errors.another_user", locale = "en")]);
    assert!(!topics.allowed(&chat).await.is_unrestricted());

    let answer = bot.send(press(Chat::Forum, &format!("topics:{UID}:{FORUM_TOPIC}:all"))).await;
    assert_eq!(edited_text(&answer), t!("commands.topics.state.unrestricted", locale = "en"));
    assert!(topics.allowed(&chat).await.is_unrestricted());
}

fn round_trip(action: TopicsAction) -> TopicsCallbackData {
    let data = TopicsCallbackData {
        uid: UserId(12345),
        current: TopicId::new(7),
        action,
    };
    let query = build_callback_query(data.to_data_string());
    TopicsCallbackData::parse(&query).expect("couldn't parse the callback data")
}

/// The payloads the picker offers, in order. Language-independent, unlike the labels.
fn keyboard_actions(allowed: &AllowedTopics, current: TopicId) -> Vec<String> {
    build_keyboard(allowed, current, UserId(1), &LanguageCode::default())
        .inline_keyboard
        .into_iter()
        .flatten()
        .filter_map(|button| match button.kind {
            InlineKeyboardButtonKind::CallbackData(data) => Some(data),
            _ => None,
        })
        .collect()
}

fn allowed_topics(ids: &[u32]) -> AllowedTopics {
    AllowedTopics::new(ids.iter().map(|id| TopicId::new(*id)).collect())
}

fn edited_text(answer: &[(String, Value)]) -> String {
    let (_, body) = answer.iter()
        .find(|(path, _)| path.ends_with("EditMessageText"))
        .expect("the picker wasn't edited");
    body["text"].as_str().expect("an edit without text").to_owned()
}
