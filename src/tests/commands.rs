use std::collections::BTreeMap;
use crate::handlers::{CleanupCommands, InfoCommands, LanguageCommands, MentionsCommands, SupportCommands};
use itertools::Itertools;
use serde_json::json;
use crate::fake_telegram::FakeApi;
use super::{set_my_commands, CommandToggles, PublishedCommands};
use super::MenuScope::{Admins, Group, Private};

const NOTHING: [&str; 0] = [];

#[test]
fn switched_commands_follow_their_toggles() {
    let on = toggles(true);
    assert_eq!(names(MentionsCommands::published_commands(Private, &on)), ["/mentions"]);
    assert_eq!(names(SupportCommands::published_commands(Private, &on)), ["/support"]);
    assert_eq!(names(CleanupCommands::published_commands(Admins, &on)), ["/cleanup"]);
    assert_eq!(names(LanguageCommands::published_commands(Private, &on)), ["/language"]);
    assert_eq!(names(InfoCommands::published_commands(Private, &on)), ["/buy", "/donate"]);

    let off = toggles(false);
    assert_eq!(names(MentionsCommands::published_commands(Private, &off)), NOTHING);
    assert_eq!(names(SupportCommands::published_commands(Private, &off)), NOTHING);
    assert_eq!(names(CleanupCommands::published_commands(Admins, &off)), NOTHING);
    assert_eq!(names(LanguageCommands::published_commands(Private, &off)), NOTHING);
    assert_eq!(names(LanguageCommands::published_commands(Admins, &off)), ["/language"]);
    assert_eq!(names(InfoCommands::published_commands(Private, &off)), NOTHING);
}

#[test]
fn info_commands_are_published_where_they_make_sense() {
    let on = toggles(true);
    let private = names(InfoCommands::published_commands(Private, &on));
    let group = names(InfoCommands::published_commands(Group, &on));
    let admins = names(InfoCommands::published_commands(Admins, &on));
    assert_eq!(private, ["/buy", "/donate"]);
    assert_eq!(group, ["/voucher", "/buy", "/donate"]);
    assert_eq!(admins, ["/reset"]);
}

/// Each scope gets one menu in the language asked for, with every description translated, and the
/// admins get the group's menu with their own commands after it. Which commands a scope offers is
/// up to the commands themselves, above. A regional variant is left out, since Telegram takes only
/// a two-letter code, and a refusal of any menu is the call's error.
#[tokio::test]
async fn every_scope_gets_its_menu_in_the_language() {
    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    set_my_commands(&api.bot, "en", &toggles(true))
        .await.expect("couldn't publish the menus");
    let menus: BTreeMap<String, Vec<String>> = api.calls().into_iter()
        .map(|(_, body)| {
            assert_eq!(body["language_code"], "en");
            let scope = body["scope"]["type"].as_str().expect("a scope").to_owned();
            let commands = body["commands"].as_array().expect("the commands").iter()
                .map(|cmd| {
                    let description = cmd["description"].as_str().expect("a description");
                    assert!(!description.is_empty() && !description.contains("commands."), "{scope}: {cmd}");
                    cmd["command"].as_str().expect("a command").to_owned()
                })
                .collect::<Vec<_>>();
            assert!(commands.iter().all_unique(), "{scope}: {commands:?}");
            (scope, commands)
        })
        .collect();
    assert_eq!(menus.keys().collect::<Vec<_>>(), ["all_chat_administrators", "all_group_chats", "all_private_chats"]);
    let (group, admins) = (&menus["all_group_chats"], &menus["all_chat_administrators"]);
    assert!(admins.starts_with(group) && admins.len() > group.len(), "{admins:?}");
    assert!(!menus["all_private_chats"].is_empty());

    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    set_my_commands(&api.bot, "zh-TW", &toggles(true))
        .await.expect("a regional variant isn't an error");
    assert!(api.calls().is_empty());

    let api = FakeApi::start(|_| json!({ "ok": false, "error_code": 400, "description": "Bad Request: invalid command" })).await;
    let published = set_my_commands(&api.bot, "en", &toggles(true)).await;
    assert!(published.is_err());
}

fn toggles(enabled: bool) -> CommandToggles {
    CommandToggles {
        env: Default::default(),
        personal_language_enabled: enabled,
        support_enabled: enabled,
        cleanup_enabled: enabled,
        mentions_enabled: enabled,
        auction_enabled: enabled,
        donate_enabled: enabled,
    }
}

/// The commands as the menu shows them: `set_commands` drops the undescribed aliases.
fn names(commands: Vec<teloxide::types::BotCommand>) -> Vec<String> {
    commands.into_iter()
        .filter(|cmd| !cmd.description.is_empty())
        .map(|cmd| cmd.command)
        .collect()
}
