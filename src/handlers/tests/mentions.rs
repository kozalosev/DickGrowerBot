use rust_i18n::t;
use crate::config::AppConfig;
use crate::handlers::utils::callbacks::{build_callback_query, CallbackDataWithPrefix};
use crate::repo::test::{repos, user_id, UID};
use crate::test_bot::{self, methods, press, texts, Chat, TestBot};
use super::MentionsCallbackData;

#[test]
fn test_callback_data_wire_format() {
    assert_eq!(MentionsCallbackData::Set(true).to_data_string(), "mentions:on");
    assert_eq!(MentionsCallbackData::Set(false).to_data_string(), "mentions:off");
    assert_eq!(MentionsCallbackData::ToggleHere.to_data_string(), "mentions:here");
}

#[test]
fn test_callback_data_round_trip() {
    for data in [MentionsCallbackData::Set(true), MentionsCallbackData::Set(false), MentionsCallbackData::ToggleHere] {
        let query = build_callback_query(data.to_data_string());
        let parsed = MentionsCallbackData::parse(&query)
            .expect("couldn't parse the callback data");
        assert_eq!(parsed, data);
    }
}

/// In a private chat, `/mentions` shows the setting with the button that flips it, and the press
/// stores the new value and shows it on the same message.
#[tokio::test]
async fn the_setting_is_shown_and_flipped_in_the_private_chat() {
    let bot = TestBot::start(AppConfig::default()).await;

    let answer = bot.send(test_bot::message(Chat::Private, "/mentions")).await;
    assert_eq!(texts(&answer), [t!("commands.mentions.enabled", locale = "en").to_string()]);
    let button = &answer[0].1["reply_markup"]["inline_keyboard"][0][0];
    assert_eq!(button["text"], t!("commands.mentions.buttons.disable", locale = "en").as_ref());
    assert_eq!(button["callback_data"], "mentions:off");

    let answer = bot.send(press(Chat::Private, "mentions:off")).await;
    let mut methods = methods(&answer);
    methods.sort_unstable();
    assert_eq!(methods, ["AnswerCallbackQuery", "EditMessageText"]);
    let edit = bot.api.body_of("EditMessageText").expect("the message wasn't edited");
    assert_eq!(edit["text"], t!("commands.mentions.disabled", locale = "en").as_ref());
    let button = &edit["reply_markup"]["inline_keyboard"][0][0];
    assert_eq!(button["callback_data"], "mentions:on");
    let enabled = repos(&bot.db).users.get_shrink_mentions_enabled(user_id(UID))
        .await.expect("couldn't read the setting");
    assert!(!enabled, "the setting wasn't stored");
}
