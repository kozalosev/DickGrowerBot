use std::time::Duration;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use domain_types::literal;
use rust_i18n::t;
use crate::config::{AppConfig, CommandSpamLimit, Commands, RateLimitConfig};
use crate::domain::primitives::{DisplayName, LanguageCode, PromoBonus, PromoCapacity, PromoCode, RateLimit};
use crate::help::HelpContainer;
use crate::repo;
use crate::repo::PromoCodeParams;
use crate::repo::test::{length_of, NAME, UID};
use crate::test_bot::{self, Chat, TestBot, GROUP_ID};

const CODE: &str = "test10";

/// Spam bots fire `/start`s at the bot through guest mode, so a group gets one answer a window.
#[tokio::test]
async fn a_start_is_answered_once_a_window_in_a_group() {
    let bot = TestBot::start(start_limited_to_one()).await;

    let answer = bot.send(test_bot::message(Chat::Group, "/start")).await;
    let help = bot.deps.get::<HelpContainer>();
    let greeting = help.get_start_message(DisplayName::new(NAME.to_owned()), &LanguageCode::default());
    assert_eq!(test_bot::texts(&answer), [greeting]);

    let answer = bot.send(test_bot::message(Chat::Group, "/start")).await;
    assert!(answer.is_empty());
}

/// The bot's own links send a `/start` in private too, and may be pressed again right away.
#[tokio::test]
async fn a_start_in_private_is_always_answered() {
    let bot = TestBot::start(start_limited_to_one()).await;
    for start in ["/start", "/start", "/start pvp-rejected-not_found", "/start pvp-rejected-not_found"] {
        let answer = bot.send(test_bot::message(Chat::Private, start)).await;
        assert_eq!(test_bot::texts(&answer).len(), 1, "{start}");
    }
}

/// A channel's readers activate a code through its link, right after a `/start` or not.
#[tokio::test]
async fn a_promo_link_activates_its_code_after_a_start() {
    let bot = TestBot::start(start_limited_to_one()).await;
    bot.send(test_bot::message(Chat::Group, "/grow")).await;
    repo::Promo::new(bot.db.clone())
        .create_promo_code(PromoCodeParams {
            code: literal!(PromoCode = CODE),
            bonus_length: PromoBonus::new(10),
            capacity: PromoCapacity::new(1),
        })
        .await.expect("couldn't create the promo code");
    bot.send(test_bot::message(Chat::Private, "/start")).await;

    let link = format!("/start promo-{}", URL_SAFE_NO_PAD.encode(CODE));
    let answer = bot.send(test_bot::message(Chat::Private, &link)).await;
    assert_eq!(test_bot::texts(&answer).len(), 1);
    assert_eq!(length_of(&bot.db, UID, GROUP_ID).await, 1 + 10);
}

/// A link edited by hand is answered as a code that can't be one.
#[tokio::test]
async fn a_promo_link_that_doesnt_decode_is_a_malformed_code() {
    let bot = TestBot::start(AppConfig::default()).await;
    let refusal = t!("commands.promo.errors.invalid_format", locale = "en").into_owned();
    // not base64 at all, and the base64 of a byte that isn't UTF-8
    for encoded in ["A", "_w"] {
        let answer = bot.send(test_bot::message(Chat::Private, &format!("/start promo-{encoded}"))).await;
        assert_eq!(test_bot::texts(&answer), [refusal.as_str()], "{encoded}");
    }
}

/// An inline offer that can't be made sends the player to the bot, which says why.
#[tokio::test]
async fn a_refused_inline_offer_is_explained_in_the_private_chat() {
    let bot = TestBot::start(AppConfig::default()).await;

    let answer = bot.send(test_bot::message(Chat::Private, "/start pvp-rejected-same_person")).await;
    let explanation = t!("commands.pvp.inline_refusals.same_person", locale = "en").into_owned();
    assert_eq!(test_bot::texts(&answer), [explanation]);
}

fn start_limited_to_one() -> AppConfig {
    let rate_limit = RateLimitConfig {
        commands: Commands {
            start: CommandSpamLimit { requests: RateLimit::new(1), window: Duration::from_mins(10) },
            ..Default::default()
        },
        ..Default::default()
    };
    AppConfig { rate_limit, ..AppConfig::default() }
}
