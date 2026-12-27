use std::time::Duration;
use chrono::Utc;
use rust_i18n::t;
use sqlx::{Pool, Postgres};
use teloxide::types::{Me, Update};
use crate::config::{AppConfig, ThrottledBot};
use crate::domain::primitives::chat::{ChatIdKind, ChatIdPartiality, TelegramChatId, TopicId};
use crate::domain::primitives::{Limit, RateLimit};
use crate::handlers::BAN_DATE_FORMAT;
use crate::handlers::utils::inline_message_id_of;
use crate::repo::test::{create_user, NAME, UID};
use crate::test_bot::{alerts, chosen_inline_result, inline_query, message, message_at, message_from, methods, press, texts};
use crate::test_bot::{Chat, TestBot, FORUM_TOPIC, GROUP_ID};
use super::*;

/// Every handler in the tree finds what it asks for, as the dispatcher checks when it is built.
#[tokio::test]
async fn every_handler_finds_what_it_asks_for() {
    let bot = TestBot::start(AppConfig::default()).await;
    dptree::type_check(
        schema().sig(),
        &bot.deps,
        &[dptree::Type::of::<ThrottledBot>(), dptree::Type::of::<Update>(), dptree::Type::of::<Me>()],
    );
}

/// A banned user's command or press is answered with the end of the ban and leaves their row as it
/// was, while what writes nothing, above the gate, still answers them.
#[tokio::test]
async fn a_banned_user_reaches_only_what_writes_nothing() {
    let bot = TestBot::start(AppConfig::default()).await;
    create_user(&bot.db).await;
    sqlx::query!("SELECT ban_user($1, 7)", UID)
        .execute(&bot.db)
        .await.expect("couldn't ban the user");
    let banned_until = sqlx::query_scalar!(r#"SELECT banned_until AS "until!" FROM Users WHERE uid = $1"#, UID)
        .fetch_one(&bot.db)
        .await.expect("couldn't read the ban");
    bot.services.ban_list.refresh().await;

    let answer = bot.send(message_from(Chat::Private, "/start", "renamed")).await;
    let ban = t!("errors.banned", locale = "en", date = banned_until.format(BAN_DATE_FORMAT).to_string());
    assert_eq!(texts(&answer), [ban.to_string()]);
    let name = sqlx::query_scalar!("SELECT name FROM Users WHERE uid = $1", UID)
        .fetch_one(&bot.db)
        .await.expect("couldn't read the user");
    assert_eq!(name, NAME, "the banned user's row was written");

    let answer = bot.send(press(Chat::Group, "top:page:1")).await;
    assert_eq!(alerts(&answer), [ban.to_string()]);

    let answer = bot.send(message(Chat::Private, "/help")).await;
    assert_eq!(texts(&answer).len(), 1);
    assert_ne!(texts(&answer), [ban.to_string()], "/help is refused to a banned user");
}

/// A command or a press in a topic the chat keeps the bot out of is refused before it does
/// anything, while the command that sets the topics still works there.
#[tokio::test]
async fn a_forbidden_topic_refuses_every_command_but_the_one_that_sets_it() {
    let bot = TestBot::start(AppConfig::default()).await;
    let chat = ChatIdPartiality::Specific(ChatIdKind::ID(TelegramChatId::new(GROUP_ID)));
    bot.services.topic_policy.allow_topic(&chat, TopicId::new(FORUM_TOPIC + 1))
        .await.expect("couldn't allow the topic");

    let answer = bot.send(message(Chat::Forum, "/grow")).await;
    assert_eq!(texts(&answer), [t!("errors.forbidden_topic", locale = "en").to_string()]);
    assert_eq!(dicks(&bot.db).await, 0, "the command was carried out");

    let answer = bot.send(press(Chat::Forum, "top:page:1")).await;
    assert_eq!(alerts(&answer), [t!("errors.forbidden_topic_callback", locale = "en").to_string()]);
    assert_eq!(answer.len(), 1, "the press did more than refuse: {answer:?}");

    let answer = bot.send(message(Chat::Forum, "/topics")).await;
    let texts = texts(&answer);
    assert_eq!(texts.len(), 1);
    assert_ne!(texts[0], t!("errors.forbidden_topic", locale = "en"), "/topics is refused in its own topic");
}

/// A game command grows a dick in a group and is turned away in a private chat.
#[tokio::test]
async fn a_game_command_works_in_a_group_only() {
    let bot = TestBot::start(AppConfig::default()).await;

    let answer = bot.send(message(Chat::Private, "/grow")).await;
    assert_eq!(texts(&answer), [t!("errors.not_group_chat", locale = "en").to_string()]);
    assert_eq!(dicks(&bot.db).await, 0);

    let answer = bot.send(message(Chat::Group, "/grow")).await;
    assert_eq!(texts(&answer).len(), 1);
    assert_eq!(dicks(&bot.db).await, 1);
}

/// An inline query in a group is answered with the commands, and remembers who asked, username
/// included.
#[tokio::test]
async fn an_inline_query_lists_the_commands_and_remembers_the_player() {
    let bot = TestBot::start(AppConfig::default()).await;

    let answer = bot.send(inline_query()).await;
    let [(method, body)] = answer.as_slice() else {
        panic!("not a single answer: {answer:?}")
    };
    assert!(method.ends_with("AnswerInlineQuery"), "{method}");
    let results = body["results"].as_array().expect("the answer has no results");
    assert!(!results.is_empty());
    let username = sqlx::query_scalar!("SELECT username FROM Users WHERE uid = $1", UID)
        .fetch_one(&bot.db)
        .await.expect("couldn't read the user");
    assert_eq!(username.as_deref(), Some("some_player"));
}

/// A chosen result is carried out in the chat its message is in, and the message shows the answer.
#[tokio::test]
async fn a_chosen_inline_result_grows_in_the_chat_of_its_message() {
    let bot = TestBot::start(AppConfig::default()).await;
    sqlx::query!("INSERT INTO Chats (chat_id, chat_instance) VALUES ($1, 'some-instance')", GROUP_ID)
        .execute(&bot.db)
        .await.expect("couldn't create the chat");

    let answer = bot.send(chosen_inline_result("grow")).await;
    assert_eq!(methods(&answer), ["EditMessageText"]);
    assert_eq!(answer[0].1["inline_message_id"], inline_message_id_of(GROUP_ID));
    let dicks_in_chat = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM Dicks d JOIN Chats c ON c.id = d.chat_id WHERE c.chat_id = $1"#,
            GROUP_ID)
        .fetch_one(&bot.db)
        .await.expect("couldn't count the dicks");
    assert_eq!(dicks_in_chat, 1);
}

/// A command that arrived too late is dropped without a word, and one over the limit is told so
/// without being carried out.
#[tokio::test]
async fn a_late_or_excessive_command_is_not_carried_out() {
    let mut config = AppConfig {
        command_max_age: Duration::from_mins(10),
        ..AppConfig::default()
    };
    config.rate_limit.user = RateLimit::new(1);
    config.rate_limit.window = Duration::from_mins(1);
    config.rate_limit.warnings = Limit::new(1);
    let bot = TestBot::start(config).await;

    let late = message_at(Chat::Group, "/grow", Utc::now() - chrono::Duration::hours(1));
    assert!(bot.send(late).await.is_empty());
    assert_eq!(dicks(&bot.db).await, 0, "the late command was carried out");

    bot.send(message(Chat::Group, "/grow")).await;
    let answer = bot.send(message(Chat::Group, "/top")).await;
    assert_eq!(texts(&answer), [t!("errors.rate_limited", locale = "en").to_string()]);
}

async fn dicks(db: &Pool<Postgres>) -> i64 {
    sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM Dicks"#)
        .fetch_one(db)
        .await.expect("couldn't count the dicks")
}
