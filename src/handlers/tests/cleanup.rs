use std::collections::BTreeMap;
use std::time::Duration;
use rust_i18n::t;
use serde_json::{json, Value};
use teloxide::types::{InlineKeyboardButtonKind, UserId};
use crate::config::AppConfig;
use crate::handlers::utils::callbacks::build_callback_query;
use crate::repo::test::{OPPONENT_NAME, OPPONENT_UID, UID};
use crate::test_bot::{self, Chat, TestBot, BOT_ID, GROUP_ID};
use super::*;

/// The buttons of every picker already sent carry this exact layout, so it is a contract with
/// the past, not an implementation detail — a `Display` that renders it differently would
/// answer those presses with "invalid data".
#[test]
fn test_callback_data_wire_format() {
    let data = CleanupCallbackData { uid: UserId(12345), action: CleanupAction::Pick(MessageGroup::Notice) };
    assert_eq!(data.to_data_string(), "cleanup:12345:pick:notice");

    let data = CleanupCallbackData {
        uid: UserId(12345),
        action: CleanupAction::Set(MessageGroup::Report, DelayMinutes::new(15)),
    };
    assert_eq!(data.to_data_string(), "cleanup:12345:set:report:15");

    let data = CleanupCallbackData {
        uid: UserId(12345),
        action: CleanupAction::SetConfirmed(MessageGroup::Event, DelayMinutes::new(5)),
    };
    assert_eq!(data.to_data_string(), "cleanup:12345:setc:event:5");

    let data = CleanupCallbackData { uid: UserId(12345), action: CleanupAction::Follow(MessageGroup::Event) };
    assert_eq!(data.to_data_string(), "cleanup:12345:follow:event");

    let data = CleanupCallbackData { uid: UserId(12345), action: CleanupAction::Inline(true) };
    assert_eq!(data.to_data_string(), "cleanup:12345:inline:on");

    let data = CleanupCallbackData { uid: UserId(12345), action: CleanupAction::Reset };
    assert_eq!(data.to_data_string(), "cleanup:12345:reset");
}

/// The first level only opens the delay lists; a chat that decided nothing has nothing to take
/// back, so it isn't offered to.
#[test]
fn test_the_first_level_opens_a_list_per_group() {
    let lang = english();
    let screen = overview(&config(), &ChatCleanupSettings::default(), &viewer(&lang));
    assert_eq!(actions_of(screen.keyboard), vec!["cleanup:1:pick:notice", "cleanup:1:pick:report",
                                          "cleanup:1:pick:event", "cleanup:1:pick:application",
                                          "cleanup:1:inline:on"]);
}

#[test]
fn test_a_chat_that_decided_something_can_take_it_back() {
    let lang = english();
    let screen = overview(&config(), &settings([(MessageGroup::Notice, 0)]), &viewer(&lang));
    assert_eq!(actions_of(screen.keyboard), vec!["cleanup:1:pick:notice", "cleanup:1:pick:report",
                                          "cleanup:1:pick:event", "cleanup:1:pick:application",
                                          "cleanup:1:inline:on", "cleanup:1:reset"]);
}

/// The switch always offers the opposite of what the chat has now, and a chat that only touched
/// it still counts as having decided something.
#[test]
fn test_the_inline_switch_offers_the_opposite() {
    let lang = english();
    let compressing = ChatCleanupSettings::new(BTreeMap::new(), Some(true));
    let screen = overview(&config(), &compressing, &viewer(&lang));
    assert_eq!(actions_of(screen.keyboard).split_off(4),
               vec!["cleanup:1:inline:off", "cleanup:1:reset"]);

    // The bot's own list stands in for a chat that said nothing about inline.
    let config = SelfDestructionConfig {
        inline_groups: "notice".parse().expect("couldn't parse the groups"),
        ..config()
    };
    let screen = overview(&config, &ChatCleanupSettings::default(), &viewer(&lang));
    assert_eq!(actions_of(screen.keyboard).split_off(4), vec!["cleanup:1:inline:off"]);
}

/// The suggested delays, then the two answers that are always on offer — the second of which is
/// what keeps a chat from being trapped by a list that no longer holds what it wants.
#[test]
fn test_the_second_level_offers_the_delays_and_the_two_ways_out() {
    let config = SelfDestructionConfig {
        delay_options: "5,60".parse().expect("couldn't parse the options"),
        ..config()
    };
    let lang = english();
    let screen = delays(&config, MessageGroup::Report, &viewer(&lang));
    // The text and the keyboard come from one call now, so the screen can be checked whole.
    assert!(screen.text.contains("Leaderboards"), "the prompt names the group: {}", screen.text);
    assert_eq!(actions_of(screen.keyboard), vec!["cleanup:1:set:report:5", "cleanup:1:set:report:60",
                                          "cleanup:1:set:report:0", "cleanup:1:follow:report",
                                          "cleanup:1:back"]);
}

#[test]
fn test_a_bot_that_suggests_nothing_can_still_be_told_to_keep_things() {
    let config = SelfDestructionConfig {
        delay_options: "".parse().expect("couldn't parse the options"),
        ..config()
    };
    let lang = english();
    let screen = delays(&config, MessageGroup::Report, &viewer(&lang));
    assert_eq!(actions_of(screen.keyboard), vec!["cleanup:1:set:report:0", "cleanup:1:follow:report",
                                          "cleanup:1:back"]);
}

/// Long lists wrap instead of running off the side of the screen.
#[test]
fn test_the_delays_are_laid_out_three_to_a_row() {
    let config = SelfDestructionConfig {
        delay_options: "1,5,15,60,180".parse().expect("couldn't parse the options"),
        ..config()
    };
    let lang = english();
    let screen = delays(&config, MessageGroup::Report, &viewer(&lang));
    let widths = screen.keyboard.inline_keyboard.iter().map(Vec::len).collect::<Vec<_>>();
    assert_eq!(widths, vec![3, 2, 1, 1, 1]);
}

/// Every label the picker asks for exists. A key that doesn't resolve isn't an error anywhere:
/// rust-i18n hands back the key itself, and it goes onto the button as `…buttons.inline_off`.
/// Which is what happened when `ButtonKind` spelled its two-word variants without the
/// underscore the locale files have.
#[test]
fn test_every_button_and_group_has_a_label() {
    let lang = english();
    for kind in ButtonKind::iter() {
        let label = button_of(kind, &lang);
        assert!(!label.contains("commands.cleanup"), "{kind} has no label: {label}");
    }
    for group in MessageGroup::iter() {
        let name = group_name(group, &lang);
        assert!(!name.contains("commands.cleanup"), "{group} has no name: {name}");
    }
}

/// An hour reads as an hour rather than as sixty minutes, and anything that doesn't divide
/// stays in minutes.
#[test]
fn test_a_delay_is_shown_in_the_larger_unit_that_fits() {
    let minutes = |count: u64| format_delay(Duration::from_mins(count), &english());
    assert_eq!(minutes(5), "5 min");
    assert_eq!(minutes(60), "1 h");
    assert_eq!(minutes(180), "3 h");
    assert_eq!(minutes(90), "90 min");
}

#[test]
fn test_callback_data_round_trip() {
    use CleanupAction::*;
    use MessageGroup::*;

    for action in [
            Pick(Notice),
            Set(Application, DelayMinutes::new(60)),
            Set(Notice, DelayMinutes::new(0)),
            SetConfirmed(Report, DelayMinutes::new(5)),
            Follow(Event),
            Inline(true),
            Inline(false),
            Reset,
            Back
    ] {
        let parsed = round_trip(action);
        assert_eq!(parsed.uid, UserId(12345));
        assert_eq!(parsed.action, action);
    }
}

/// Where the bot may not delete the members' commands, a delay is set only once the admin has
/// confirmed it, since the answers would go while the commands stayed.
#[tokio::test]
async fn a_delay_the_commands_cant_follow_is_set_only_when_confirmed() {
    let app_config = AppConfig { self_destruction: config(), ..AppConfig::default() };
    let bot = TestBot::answering(app_config, |method, body| match method {
        "GetChatMember" if body["user_id"] == BOT_ID => json!({ "ok": true, "result": {
            "status": "member",
            "user": { "id": BOT_ID, "is_bot": true, "first_name": "Bot" },
        }}),
        _ => test_bot::default_answer(method, body),
    }).await;
    let press = |action| {
        let data = CleanupCallbackData { uid: UserId(UID.try_into().expect("a positive id")), action };
        test_bot::press(Chat::Group, &data.to_data_string())
    };
    let five = DelayMinutes::new(5);

    let answer = bot.send(press(CleanupAction::Set(MessageGroup::Report, five))).await;
    let warning = t!("commands.cleanup.warning.no_rights", locale = "en",
        group = group_name(MessageGroup::Report, &english()));
    assert_eq!(test_bot::methods(&answer), ["GetChatMember", "EditMessageText", "AnswerCallbackQuery"]);
    assert_eq!(answer[1].1["text"], warning.as_ref());
    assert_eq!(stored_report_delay(&bot).await, None, "the delay was set before it was confirmed");

    bot.send(press(CleanupAction::SetConfirmed(MessageGroup::Report, five))).await;
    assert_eq!(stored_report_delay(&bot).await, Some(5));
}

/// The picker needs the self-destruction on and an administrator to ask for it.
#[tokio::test]
async fn only_an_admin_gets_the_picker_and_only_while_messages_self_destruct() {
    let disabled = SelfDestructionConfig { mode: DeletionMode::Disabled, ..config() };
    let bot = TestBot::start(AppConfig { self_destruction: disabled, ..AppConfig::default() }).await;
    let answer = bot.send(test_bot::message(Chat::Group, "/cleanup")).await;
    assert_eq!(test_bot::texts(&answer), [t!("errors.feature_disabled", locale = "en")]);

    let no_admins = |method: &str, body: &Value| match method {
        "GetChatAdministrators" => json!({ "ok": true, "result": [] }),
        _ => test_bot::default_answer(method, body),
    };
    let app_config = AppConfig { self_destruction: config(), ..AppConfig::default() };
    let bot = TestBot::answering(app_config.clone(), no_admins).await;
    let answer = bot.send(test_bot::message(Chat::Group, "/cleanup")).await;
    assert_eq!(test_bot::texts(&answer), [t!("commands.cleanup.errors.admins_only", locale = "en")]);

    let bot = TestBot::start(app_config).await;
    let answer = bot.send(test_bot::message(Chat::Group, "/cleanup")).await;
    let [text] = test_bot::texts(&answer).try_into().expect("one answer");
    let header = t!("commands.cleanup.state.header", locale = "en");
    assert!(text.starts_with(header.as_ref()), "{text} isn't the overview");
}

/// The buttons that need no rights: opening a list stores nothing, and keeping a group, the inline
/// switch and the reset each store what they say. Another member's press changes nothing.
#[tokio::test]
async fn the_picker_buttons_store_what_they_say() {
    let bot = TestBot::start(AppConfig { self_destruction: config(), ..AppConfig::default() }).await;
    let uid = UserId(UID.try_into().expect("a positive id"));
    let data = |action| CleanupCallbackData { uid, action }.to_data_string();
    let press = |action| test_bot::press(Chat::Group, &data(action));
    let five = DelayMinutes::new(5);

    let answer = bot.send(press(CleanupAction::Pick(MessageGroup::Report))).await;
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);
    assert_eq!(stored_report_delay(&bot).await, None);

    bot.send(press(CleanupAction::SetConfirmed(MessageGroup::Report, five))).await;
    bot.send(press(CleanupAction::Follow(MessageGroup::Report))).await;
    assert_eq!(stored_report_delay(&bot).await, None, "the group isn't left to the bot");

    bot.send(press(CleanupAction::Inline(true))).await;
    assert_eq!(stored_inline(&bot).await, Some(true));

    let stranger = test_bot::other_user(OPPONENT_UID, OPPONENT_NAME);
    let answer = bot.send(test_bot::press_by(Chat::Group, 1, &data(CleanupAction::Reset), stranger)).await;
    assert_eq!(test_bot::alerts(&answer), [t!("inline.callback.errors.another_user", locale = "en")]);
    assert_eq!(stored_inline(&bot).await, Some(true), "another member reset the settings");

    bot.send(press(CleanupAction::Reset)).await;
    assert_eq!(stored_inline(&bot).await, None);
    let answer = bot.send(press(CleanupAction::Back)).await;
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);
}

/// Whether the group chose to shrink its inline messages, if it chose at all.
async fn stored_inline(bot: &TestBot) -> Option<bool> {
    sqlx::query_scalar!(
            r#"SELECT (settings -> 'cleanup' ->> 'inline')::bool AS "inline" FROM Chats WHERE chat_id = $1"#,
            GROUP_ID)
        .fetch_optional(&bot.db)
        .await.expect("couldn't read the settings")
        .flatten()
}

/// The minutes the group chose for its reports, if it chose any.
async fn stored_report_delay(bot: &TestBot) -> Option<i64> {
    sqlx::query_scalar!(
            r#"SELECT (settings -> 'cleanup' ->> 'report')::int8 AS "minutes" FROM Chats WHERE chat_id = $1"#,
            GROUP_ID)
        .fetch_optional(&bot.db)
        .await.expect("couldn't read the settings")
        .flatten()
}

/// The payloads a keyboard offers, in order. Language-independent, unlike the labels.
fn actions_of(keyboard: InlineKeyboardMarkup) -> Vec<String> {
    keyboard.inline_keyboard
        .into_iter()
        .flatten()
        .filter_map(|button| match button.kind {
            InlineKeyboardButtonKind::CallbackData(data) => Some(data),
            _ => None,
        })
        .collect()
}

fn english() -> LanguageCode {
    LanguageCode::default()
}

fn viewer(lang_code: &LanguageCode) -> ButtonBuilder<'_> {
    ButtonBuilder { uid: UserId(1), lang_code }
}

/// The label of a button, whatever action it happens to carry.
fn button_of(kind: ButtonKind, lang_code: &LanguageCode) -> String {
    let keyboard = InlineKeyboardMarkup::new([row![
        viewer(lang_code).of(kind, CleanupAction::Back)]]);
    keyboard.inline_keyboard.concat().remove(0).text
}

fn config() -> SelfDestructionConfig {
    SelfDestructionConfig {
        notice: Duration::from_mins(2),
        mode: DeletionMode::Enabled,
        ..Default::default()
    }
}

fn settings(choices: [(MessageGroup, u32); 1]) -> ChatCleanupSettings {
    ChatCleanupSettings::new(BTreeMap::from(choices.map(|(group, minutes)|
        (group, DelayMinutes::new(minutes)))), None)
}

fn round_trip(action: CleanupAction) -> CleanupCallbackData {
    let data = CleanupCallbackData { uid: UserId(12345), action };
    let query = build_callback_query(data.to_data_string());
    CleanupCallbackData::parse(&query).expect("couldn't parse the callback data")
}
