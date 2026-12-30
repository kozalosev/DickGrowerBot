use domain_types::literal;
use crate::commands::CommandToggles;
use crate::config::{AppConfig, IncrementorConfig, PerksConfig};
use crate::domain::objects::AuctionLink;
use crate::domain::primitives::{LanguageCode, Ratio, Username};
use crate::handlers::perks;
use crate::handlers::utils::Incrementor;
use crate::help::render_help_messages;
use crate::repo::test::{fresh_db, repos};
use super::{build_context_for_help_messages, HelpLinks};

/// The help mentions what the settings switch on, with the numbers they give it.
#[tokio::test]
async fn the_help_tells_what_the_settings_give() {
    let db = fresh_db().await;
    let perks = PerksConfig { help_pussies_ratio: literal!(Ratio = 0.4), ..PerksConfig::default() };
    let incrementor = IncrementorConfig { growth_range: 2..=7, perks, ..IncrementorConfig::default() };
    let config = AppConfig { incrementor, ..AppConfig::default() };
    let incrementor = Incrementor::new(config.incrementor.clone(), &repos(&db).perk_states, perks::all(&config))
        .await.expect("couldn't set up the perks");
    let auction = AuctionLink::new(literal!(Username = "DickAuctionBot"), None);

    let help = english_help(&incrementor, &toggles(true), Some(&auction));

    for expected in [
        "between <b>2</b> and <b>7</b> cm",
        "on days <b>2, 4, 8, 16, 32</b> of a streak",
        "increased by <b>40.00%</b> of the",
        "auctioned in @DickAuctionBot",
    ] {
        assert!(help.contains(expected), "{expected:?} isn't in the help:\n{help}");
    }
}

/// What is switched off isn't mentioned at all, and each command is mentioned by its own switch.
#[tokio::test]
async fn the_help_leaves_out_what_is_switched_off() {
    let db = fresh_db().await;
    let incrementor = Incrementor::new(IncrementorConfig::default(), &repos(&db).perk_states, vec![])
        .await.expect("couldn't set up the incrementor");

    let help = english_help(&incrementor, &toggles(false), None);
    for absent in ["days in a row", "auctioned", "/support", "/cleanup", "/mentions"] {
        assert!(!help.contains(absent), "{absent:?} is in the help:\n{help}");
    }
    assert!(help.contains("increased by <b>0.00%</b> of the"), "{help}");

    let commands = ["/support", "/cleanup", "/mentions"];
    for command in commands {
        let help = english_help(&incrementor, &only(command), None);
        let mentioned: Vec<_> = commands.into_iter()
            .filter(|other| help.contains(other))
            .collect();
        assert_eq!(mentioned, [command], "with only {command} on");
    }
}

fn english_help(incrementor: &Incrementor, toggles: &CommandToggles, auction: Option<&AuctionLink>) -> String {
    let context = build_context_for_help_messages(incrementor, toggles, auction, links());
    render_help_messages(context)
        .expect("couldn't render the help")
        .get_help_message(&LanguageCode::default())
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

/// Every switch off but the one of `command`.
fn only(command: &str) -> CommandToggles {
    let mut toggles = toggles(false);
    match command {
        "/support" => toggles.support_enabled = true,
        "/cleanup" => toggles.cleanup_enabled = true,
        "/mentions" => toggles.mentions_enabled = true,
        _ => unreachable!("{command} has no switch here"),
    }
    toggles
}

fn links() -> HelpLinks {
    HelpLinks {
        admin_channel_ru: literal!(Username = "some_channel"),
        admin_channel_en: literal!(Username = "some_channel"),
        admin_chat_ru: literal!(Username = "some_chat"),
        admin_chat_en: literal!(Username = "some_chat"),
        git_repo: "https://example.com/repo".to_owned(),
    }
}
