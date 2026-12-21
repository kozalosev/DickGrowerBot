use teloxide::types::{InlineKeyboardButtonKind, UserId};
use crate::domain::objects::AllowedTopics;
use crate::domain::primitives::LanguageCode;
use crate::domain::primitives::chat::TopicId;
use crate::handlers::topics::{build_keyboard, TopicsAction, TopicsCallbackData};
use crate::handlers::utils::callbacks::{build_callback_query, CallbackDataWithPrefix};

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
    build_keyboard(allowed, current, UserId(1), &LanguageCode::new("en".to_owned()))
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
