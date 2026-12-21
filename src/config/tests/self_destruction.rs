use std::collections::BTreeMap;
use std::time::Duration;
use crate::config::self_destruction::*;
use crate::domain::objects::ChatCleanupSettings;
use crate::domain::primitives::DelayMinutes;

fn enabled(config: SelfDestructionConfig) -> SelfDestructionConfig {
    SelfDestructionConfig { mode: DeletionMode::Enabled, ..config }
}

/// A configuration with nothing offered to the chats either, so that `enabled()` answers about
/// the four delays alone.
fn offering_nothing(config: SelfDestructionConfig) -> SelfDestructionConfig {
    SelfDestructionConfig { delay_options: "".parse().expect("an empty list parses"), ..enabled(config) }
}

#[test]
fn zero_delays_are_permanent() {
    let config = enabled(SelfDestructionConfig::default());
    assert_eq!(config.delay_for(MessageGroup::Notice), None);
    assert_eq!(config.delay_for(MessageGroup::Report), None);
    assert_eq!(config.delay_for(MessageGroup::Event), None);
    assert_eq!(config.delay_for(MessageGroup::Application), None);
}

/// The worker is still worth running with every delay at zero, because a chat can pick one of
/// the offered delays for itself. With nothing offered there is nothing left to wait for.
#[test]
fn a_bot_that_offers_a_choice_is_enabled_by_it() {
    assert!(enabled(SelfDestructionConfig::default()).enabled());
    assert!(!offering_nothing(SelfDestructionConfig::default()).enabled());
}

#[test]
fn non_zero_delays_are_returned() {
    let config = enabled(SelfDestructionConfig {
        notice: Duration::from_mins(2),
        report: Duration::from_mins(5),
        event: Duration::from_hours(1),
        application: Duration::from_mins(30),
        ..Default::default()
    });
    assert_eq!(config.delay_for(MessageGroup::Notice), Some(Duration::from_mins(2)));
    assert_eq!(config.delay_for(MessageGroup::Report), Some(Duration::from_mins(5)));
    assert_eq!(config.delay_for(MessageGroup::Event), Some(Duration::from_hours(1)));
    assert_eq!(config.delay_for(MessageGroup::Application), Some(Duration::from_mins(30)));
    assert!(config.enabled());
}

#[test]
fn too_long_delays_are_cut_down() {
    let config = enabled(SelfDestructionConfig {
        application: Duration::from_hours(72),
        ..Default::default()
    });
    assert_eq!(config.delay_for(MessageGroup::Application), Some(MAX_DELAY));
}

#[test]
fn the_disabled_mode_makes_everything_permanent() {
    let config = SelfDestructionConfig {
        notice: Duration::from_mins(2),
        mode: DeletionMode::Disabled,
        ..Default::default()
    };
    assert_eq!(config.delay_for(MessageGroup::Notice), None);
    assert!(!config.enabled());
}

fn chose(group: MessageGroup, minutes: u32) -> ChatCleanupSettings {
    ChatCleanupSettings::new([(group, DelayMinutes::new(minutes))].into(), None)
}

#[test]
fn a_chat_that_chose_nothing_follows_the_bot() {
    let config = enabled(SelfDestructionConfig {
        notice: Duration::from_mins(2),
        ..Default::default()
    });
    let settings = ChatCleanupSettings::default();
    assert_eq!(config.delay_for_chat(MessageGroup::Notice, &settings), Some(Duration::from_mins(2)));
    assert_eq!(config.delay_for_chat(MessageGroup::Report, &settings), None);
}

#[test]
fn a_chosen_delay_wins_over_the_bots_own() {
    let config = enabled(SelfDestructionConfig {
        notice: Duration::from_mins(2),
        ..Default::default()
    });
    let settings = chose(MessageGroup::Notice, 5);
    assert_eq!(config.delay_for_chat(MessageGroup::Notice, &settings), Some(Duration::from_mins(5)));
}

#[test]
fn a_group_kept_for_ever_is_permanent_in_that_chat() {
    let config = enabled(SelfDestructionConfig {
        notice: Duration::from_mins(2),
        ..Default::default()
    });
    let settings = chose(MessageGroup::Notice, 0);
    assert_eq!(config.delay_for_chat(MessageGroup::Notice, &settings), None);
}

/// The direction the whole feature exists for: a chat cleaning up what the bot keeps.
#[test]
fn a_delay_can_be_chosen_for_a_group_the_bot_keeps() {
    let config = enabled(SelfDestructionConfig::default());
    let settings = chose(MessageGroup::Event, 5);
    assert_eq!(config.delay_for_chat(MessageGroup::Event, &settings), Some(Duration::from_mins(5)));
}

#[test]
fn a_chat_cant_choose_anything_in_a_disabled_bot() {
    let config = SelfDestructionConfig {
        mode: DeletionMode::Disabled,
        ..Default::default()
    };
    let settings = chose(MessageGroup::Event, 5);
    assert_eq!(config.delay_for_chat(MessageGroup::Event, &settings), None);
    assert!(!config.configurable());
    assert!(!config.enabled());
}

/// Nothing stops a stored value from outliving the list it was picked from, so the cap has to
/// hold on the way out as well.
#[test]
fn a_chosen_delay_is_cut_down_too() {
    let config = enabled(SelfDestructionConfig::default());
    let settings = chose(MessageGroup::Event, 72 * 60);
    assert_eq!(config.delay_for_chat(MessageGroup::Event, &settings), Some(MAX_DELAY));
}

/// A chat that said nothing about inline messages gets the operator's list, with its own delay
/// applied inside it.
#[test]
fn inline_follows_the_bots_list_until_the_chat_says_otherwise() {
    let config = enabled(SelfDestructionConfig {
        notice: Duration::from_mins(2),
        report: Duration::from_mins(2),
        inline_groups: "notice".parse().expect("couldn't parse the groups"),
        ..Default::default()
    });
    let untouched = ChatCleanupSettings::default();
    assert_eq!(config.inline_delay_for_chat(MessageGroup::Notice, &untouched),
               Some(Duration::from_mins(2)));
    assert_eq!(config.inline_delay_for_chat(MessageGroup::Report, &untouched), None);

    let chose = chose(MessageGroup::Notice, 5);
    assert_eq!(config.inline_delay_for_chat(MessageGroup::Notice, &chose),
               Some(Duration::from_mins(5)));
}

/// A message the bot can delete leaves no placeholder behind, so neither the bot's list nor the
/// chat's switch holds it back.
#[test]
fn a_deletable_inline_message_follows_the_ordinary_delays() {
    let config = enabled(SelfDestructionConfig {
        report: Duration::from_mins(2),
        inline_groups: InlineGroups::default(),
        ..Default::default()
    });
    let untouched = ChatCleanupSettings::default();
    let deleted = config.inline_delay(MessageGroup::Report, &untouched, InlineRemoval::Delete);
    assert_eq!(deleted, Some(Duration::from_mins(2)));
    let shrunk = config.inline_delay(MessageGroup::Report, &untouched, InlineRemoval::Shrink);
    assert_eq!(shrunk, None);

    let kept = ChatCleanupSettings::new(Default::default(), Some(false));
    let deleted = config.inline_delay(MessageGroup::Report, &kept, InlineRemoval::Delete);
    assert_eq!(deleted, Some(Duration::from_mins(2)));
    let shrunk = config.inline_delay(MessageGroup::Report, &kept, InlineRemoval::Shrink);
    assert_eq!(shrunk, None);
}

#[test]
fn a_chat_that_asked_for_inline_gets_every_group_it_cleans_up() {
    let config = enabled(SelfDestructionConfig {
        notice: Duration::from_mins(2),
        inline_groups: InlineGroups::default(),   // the bot itself opens nothing
        ..Default::default()
    });
    let compressing = ChatCleanupSettings::new(
        [(MessageGroup::Report, DelayMinutes::new(5))].into(), Some(true));

    // Not in the bot's list, and yet cleaned up: the chat asked for it.
    assert_eq!(config.inline_delay_for_chat(MessageGroup::Report, &compressing),
               Some(Duration::from_mins(5)));
    // The flag says whether inline messages are touched at all, not how soon: a group the chat
    // chose nothing for still runs on the bot's delay.
    assert_eq!(config.inline_delay_for_chat(MessageGroup::Notice, &compressing),
               Some(Duration::from_mins(2)));
    // And a group nobody gave a delay to stays for good, flag or no flag.
    assert_eq!(config.inline_delay_for_chat(MessageGroup::Event, &compressing), None);
}

#[test]
fn a_chat_that_refused_inline_keeps_them_whatever_the_bot_says() {
    let config = enabled(SelfDestructionConfig {
        notice: Duration::from_mins(2),
        inline_groups: "notice".parse().expect("couldn't parse the groups"),
        ..Default::default()
    });
    let refusing = ChatCleanupSettings::new(BTreeMap::new(), Some(false));
    assert_eq!(config.inline_delay_for_chat(MessageGroup::Notice, &refusing), None);
}

#[test]
fn delay_options_are_parsed_sorted_and_deduped() {
    let options: DelayOptions = "60, 5,15,5".parse().expect("couldn't parse the options");
    assert_eq!(options.iter().collect::<Vec<_>>(),
               [5, 15, 60].map(DelayMinutes::new));
    assert_eq!(options.to_string(), "5,15,60");
    assert!(!options.is_empty());
}

/// A zero says nothing the picker doesn't offer anyway, and a delay past the cap could never
/// be honored — both are dropped rather than turning the whole variable down.
#[test]
fn unusable_delay_options_are_dropped() {
    let options: DelayOptions = "0,5,,4000".parse().expect("couldn't parse the options");
    assert_eq!(options.iter().collect::<Vec<_>>(), [DelayMinutes::new(5)]);
}

#[test]
fn an_empty_list_of_delay_options_leaves_nothing_to_choose() {
    let options: DelayOptions = "".parse().expect("couldn't parse the options");
    assert!(options.is_empty());
    assert_eq!(options.to_string(), "");
}

#[test]
fn a_delay_option_that_is_not_a_number_is_an_error() {
    assert!("5,soon".parse::<DelayOptions>().is_err());
}

#[test]
fn the_mode_governs_the_command() {
    let mode = |mode| SelfDestructionConfig { mode, ..Default::default() };
    assert!(!mode(DeletionMode::WithoutCommand).deletes_commands());
    assert!(!mode(DeletionMode::WithoutCommand).requires_command());
    assert!(mode(DeletionMode::Enabled).deletes_commands());
    assert!(!mode(DeletionMode::Enabled).requires_command());
    assert!(mode(DeletionMode::OnlyWithCommand).deletes_commands());
    assert!(mode(DeletionMode::OnlyWithCommand).requires_command());
}

#[test]
fn inline_groups_are_parsed_from_a_list() {
    let groups: InlineGroups = "notice, REPORT".parse().expect("couldn't parse the groups");
    assert!(groups.contains(MessageGroup::Notice));
    assert!(groups.contains(MessageGroup::Report));
    assert!(!groups.contains(MessageGroup::Event));
    assert!(!groups.is_empty());
    assert_eq!(groups.to_string(), "notice,report");
}

#[test]
fn an_empty_list_of_inline_groups_is_empty() {
    let groups: InlineGroups = "".parse().expect("couldn't parse the groups");
    assert!(groups.is_empty());
    assert!(!groups.contains(MessageGroup::Notice));
}

#[test]
fn an_unknown_inline_group_is_an_error() {
    assert!("notice,dickpic".parse::<InlineGroups>().is_err());
}
