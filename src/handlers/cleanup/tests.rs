use std::collections::BTreeMap;
use std::time::Duration;
use teloxide::types::{InlineKeyboardButtonKind, UserId};
use super::*;
use crate::handlers::utils::callbacks::build_callback_query;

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
    LanguageCode::new("en".to_owned())
}

fn viewer(lang_code: &LanguageCode) -> ButtonBuilder<'_> {
    ButtonBuilder { uid: UserId(1), lang_code }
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

/// The label of a button, whatever action it happens to carry.
fn button_of(kind: ButtonKind, lang_code: &LanguageCode) -> String {
    let keyboard = InlineKeyboardMarkup::new([row![
        viewer(lang_code).of(kind, CleanupAction::Back)]]);
    keyboard.inline_keyboard.concat().remove(0).text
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
