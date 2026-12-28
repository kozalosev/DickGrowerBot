use domain_types::literal;
use rust_i18n::t;
use crate::config::AppConfig;
use crate::domain::objects::AuctionLink;
use crate::domain::primitives::{DaysCount, Ratio, Username};
use crate::repo::test::UID;
use crate::test_bot::{self, TestBot, GROUP_ID};

/// The query offers each command there is something to answer with, and the PvP offer last.
#[tokio::test]
async fn the_query_offers_only_the_commands_that_can_answer() {
    let cases = [
        ("by default", AppConfig::default(), vec!["grow", "top", "dick_of_day", "loan", "stats", "voucher", "pvp"]),
        ("with everything on", everything_on(),
            vec!["grow", "top", "dick_of_day", "loan", "stats", "shrinks", "voucher", "buy", "donate", "pvp"]),
    ];
    for (case, config, expected) in cases {
        let bot = TestBot::start(config).await;
        let answer = bot.send(test_bot::inline_query()).await;
        let ids: Vec<&str> = answer[0].1["results"].as_array()
            .expect("the answer has no results")
            .iter()
            .map(|result| result["id"].as_str().expect("a result without an id"))
            .collect();
        assert_eq!(ids, expected, "{case}");
    }
}

/// Every command chosen from the list answers in the message it was posted as.
#[tokio::test]
async fn every_chosen_command_answers_in_its_message() {
    let bot = TestBot::start(everything_on()).await;
    sqlx::query!("INSERT INTO Chats (chat_id, chat_instance) VALUES ($1, $2)", GROUP_ID, test_bot::CHAT_INSTANCE)
        .execute(&bot.db)
        .await.expect("couldn't create the chat");

    for command in ["grow", "top", "dick_of_day", "loan", "stats", "shrinks", "voucher", "buy", "donate"] {
        let answer = bot.send(test_bot::chosen_inline_result(command)).await;
        assert_eq!(test_bot::methods(&answer), ["EditMessageText"], "{command}");
        let text = answer[0].1["text"].as_str().expect("an edit without text");
        assert!(!text.is_empty(), "{command}");
    }
}

/// A press under an inline message carries out the command for the one who posted it, and tells
/// anyone else why it won't.
#[tokio::test]
async fn a_press_under_an_inline_message_is_for_its_poster_only() {
    let bot = TestBot::start(AppConfig::default()).await;

    let answer = bot.send(test_bot::inline_press(&format!("{UID}:grow"))).await;
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);

    let cases = [
        ("someone else's", "1:grow".to_owned(), "another_user"),
        ("nobody's", "grow".to_owned(), "invalid_data"),
        ("an unknown command", format!("{UID}:nothing"), "unknown_data"),
    ];
    for (case, data, key) in cases {
        let answer = bot.send(test_bot::inline_press(&data)).await;
        let key = format!("inline.callback.errors.{key}");
        let expected = t!(&key, locale = "en").into_owned();
        assert_eq!(test_bot::alerts(&answer), [expected], "{case}");
    }
}

/// The regular shrink, the auction and the donations on, so every command is offered.
fn everything_on() -> AppConfig {
    let mut config = AppConfig {
        auction: Some(AuctionLink::new(literal!(Username = "DickAuctionBot"), None)),
        donate_url: Some("https://example.com/donate".parse().expect("a valid URL")),
        ..AppConfig::default()
    };
    config.regular_shrink.ratio = literal!(Ratio = 0.1);
    config.regular_shrink.inactivity_days = DaysCount::new(7);
    config
}
