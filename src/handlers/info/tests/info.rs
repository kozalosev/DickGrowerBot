use rust_i18n::t;
use serde_json::{json, Value};
use teloxide::types::InlineKeyboardButtonKind;
use crate::domain::objects::AuctionLink;
use crate::domain::primitives::{LanguageCode, StartParameter, Username};
use domain_types::literal;
use reqwest::Url;
use crate::config::AppConfig;
use crate::handlers::HandlerImplResult;
use crate::test_bot::{default_answer, message, texts, Chat, TestBot};
use super::{build, InfoCommands, RESET, VOUCHER};

const LANGUAGES: [&str; 6] = ["en", "ru", "it", "fa", "zh", "zh-TW"];

#[test]
fn aliases_share_their_main_command() {
    let pairs = [
        (InfoCommands::Send, "voucher"),
        (InfoCommands::Transfer, "voucher"),
        (InfoCommands::Giveaway, "voucher"),
        (InfoCommands::Auctions, "buy"),
    ];
    for (alias, key) in pairs {
        assert_eq!(alias.key(), key, "{alias:?}");
    }
}

#[test]
fn only_the_leaderboard_commands_are_for_groups() {
    let for_groups = [
        InfoCommands::Voucher,
        InfoCommands::Send,
        InfoCommands::Transfer,
        InfoCommands::Giveaway,
        InfoCommands::Reset,
    ];
    let anywhere = [InfoCommands::Buy, InfoCommands::Auctions, InfoCommands::Donate];
    for cmd in for_groups {
        assert!(cmd.is_for_groups(), "{cmd:?}");
    }
    for cmd in anywhere {
        assert!(!cmd.is_for_groups(), "{cmd:?}");
    }
}

#[test]
fn embedded_texts_exist_in_every_language() {
    for lang in LANGUAGES {
        let lang_code = language(lang);
        assert!(!VOUCHER.get(&lang_code).trim().is_empty(), "voucher, {lang}");
        assert!(!RESET.get(&lang_code).trim().is_empty(), "reset, {lang}");
    }
}

#[test]
fn translations_exist_in_every_language() {
    let keys = [
        "commands.voucher.description",
        "commands.reset.description",
        "commands.reset.errors.admins_only",
        "commands.buy.description",
        "commands.buy.text",
        "commands.buy.button",
        "commands.donate.description",
        "commands.donate.text",
        "commands.donate.button",
    ];
    for lang in LANGUAGES {
        for key in keys {
            let translated = t!(key, locale = lang);
            assert_ne!(translated, key, "{lang}");
        }
    }
}

#[test]
fn buy_links_to_the_auction_bot_when_there_is_one() {
    let lang_code = language("en");

    let tagged = AppConfig {
        auction: Some(AuctionLink::new(
            literal!(Username = "DickAuctionBot"),
            Some(literal!(StartParameter = "utm-dgb")),
        )),
        ..AppConfig::default()
    };
    let with = build(InfoCommands::Auctions, &tagged, &lang_code);
    let text = with.text();
    assert!(text.contains("@DickAuctionBot"), "{text}");
    let url = button_url(&with);
    assert_eq!(url.as_deref(), Some("https://t.me/DickAuctionBot?start=utm-dgb"));

    let bare = AppConfig {
        auction: Some(AuctionLink::new(literal!(Username = "DickAuctionBot"), None)),
        ..tagged
    };
    let untagged = build(InfoCommands::Buy, &bare, &lang_code);
    let url = button_url(&untagged);
    assert_eq!(url.as_deref(), Some("https://t.me/DickAuctionBot"));

    let without = build(InfoCommands::Buy, &AppConfig::default(), &lang_code);
    assert!(without.keyboard().is_none());
    let text = without.text();
    assert!(!text.contains("DickAuctionBot"), "{text}");
}

#[test]
fn donate_links_to_the_donation_page_when_there_is_one() {
    let donate_url = Url::parse("https://example.org/donate?utm_source=test")
        .expect("couldn't parse the test URL");
    let config = AppConfig { donate_url: Some(donate_url), ..AppConfig::default() };
    for lang in LANGUAGES {
        let response = build(InfoCommands::Donate, &config, &language(lang));
        let url = button_url(&response);
        assert_eq!(url.as_deref(), Some("https://example.org/donate?utm_source=test"), "{lang}");
    }

    let without = build(InfoCommands::Donate, &AppConfig::default(), &language("en"));
    assert!(without.keyboard().is_none());
}

/// A command about the leaderboard is answered in a group only, and `/reset` to an administrator
/// only.
#[tokio::test]
async fn the_leaderboard_commands_answer_in_a_group_and_reset_only_to_admins() {
    let bot = TestBot::start(AppConfig::default()).await;
    let not_group_chat = t!("errors.not_group_chat", locale = "en");
    for command in ["/voucher", "/reset"] {
        let answer = bot.send(message(Chat::Private, command)).await;
        assert_eq!(texts(&answer), [not_group_chat.as_ref()], "{command} answered in private");
    }

    let english = LanguageCode::default();
    let answer = bot.send(message(Chat::Group, "/voucher")).await;
    assert_eq!(texts(&answer), [VOUCHER.get(&english)]);
    let answer = bot.send(message(Chat::Group, "/reset")).await;
    assert_eq!(texts(&answer), [RESET.get(&english)]);

    let no_admins = |method: &str, body: &Value| match method {
        "GetChatAdministrators" => json!({ "ok": true, "result": [] }),
        _ => default_answer(method, body),
    };
    let bot = TestBot::answering(AppConfig::default(), no_admins).await;
    let answer = bot.send(message(Chat::Group, "/reset")).await;
    assert_eq!(texts(&answer), [t!("commands.reset.errors.admins_only", locale = "en")]);
}

fn language(lang: &str) -> LanguageCode {
    LanguageCode::new(lang.to_owned())
}

fn button_url(response: &HandlerImplResult) -> Option<String> {
    response.keyboard()
        .and_then(|keyboard| keyboard.inline_keyboard.into_iter().flatten().next())
        .and_then(|button| match button.kind {
            InlineKeyboardButtonKind::Url(url) => Some(url.to_string()),
            _ => None,
        })
}
