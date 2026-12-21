use crate::handlers::{CleanupCommands, InfoCommands, LanguageCommands, MentionsCommands, SupportCommands};
use super::{CommandToggles, PublishedCommands};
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
