use std::time::Duration;
use chrono::Utc;
use rust_i18n::t;
use serde_json::{json, Value};
use teloxide::types::{Me, Update};
use crate::config::{AppConfig, FeatureToggles, ThrottledBot};
use crate::domain::primitives::chat::{ChatIdKind, ChatIdPartiality, TelegramChatId, TopicId};
use crate::domain::primitives::{LanguageCode, Limit, RateLimit};
use crate::handlers::BAN_DATE_FORMAT;
use crate::handlers::utils::inline_message_id_of;
use crate::help::HelpContainer;
use crate::repo::test::{ban, count_dicks, create_user, NAME, UID};
use crate::test_bot::{alerts, body_of, chosen_inline_result, inline_press, inline_query, message, message_at, message_from};
use crate::test_bot::{message_json, methods, press, texts, update};
use crate::test_bot::{Chat, TestBot, CHAT_INSTANCE, FORUM_TOPIC, GROUP_ID};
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
    ban(&bot.db, 7).await;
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

    let answer = bot.send(inline_query()).await;
    let title = t!("errors.banned_inline_title", locale = "en");
    assert_eq!(inline_articles(&answer), [(title.to_string(), ban.to_string())]);

    let answer = bot.send(message(Chat::Private, "/help")).await;
    let help = bot.deps.get::<HelpContainer>().get_help_message(&LanguageCode::default());
    assert_eq!(texts(&answer), [help], "/help is refused to a banned user");
}

/// A button whose data can't be read is a failure, not somebody else's button, which is how the last
/// branch would read it.
#[tokio::test]
async fn an_unreadable_button_is_reported_as_a_failure() {
    let features = FeatureToggles { top_unlimited: true, ..Default::default() };
    let bot = TestBot::start(AppConfig { features, ..AppConfig::default() }).await;
    let failure = t!("errors.internal", locale = "en").to_string();

    for data in ["loan:oops", "top:page:oops"] {
        let answer = bot.send(inline_press(data)).await;
        assert_eq!(alerts(&answer), [failure.as_str()], "{data}");
    }
}

/// A message sent on behalf of a chat, by an anonymous admin or a channel, is refused a game.
#[tokio::test]
async fn a_group_account_cant_play() {
    let bot = TestBot::start(AppConfig::default()).await;
    let mut message = message_json(Chat::Group, "/grow", Utc::now(), NAME);
    message["from"] = json!({ "id": 1087968824, "is_bot": true, "first_name": "Group", "username": "GroupAnonymousBot" });
    message["sender_chat"] = json!({ "id": GROUP_ID, "type": "supergroup", "title": "Test" });

    let answer = bot.send(update(json!({ "message": message }))).await;
    assert_eq!(texts(&answer), [t!("errors.group_account", locale = "en").to_string()]);
    assert_eq!(count_dicks(&bot.db).await, 0, "the group account got a dick");
}

/// Outside a group an inline query has no chat to play in, so it gets no commands.
#[tokio::test]
async fn an_inline_query_outside_a_group_lists_nothing() {
    let bot = TestBot::start(AppConfig::default()).await;
    let query = update(json!({ "inline_query": {
        "id": "1", "from": { "id": UID, "is_bot": false, "first_name": NAME }, "query": "", "offset": "",
        "chat_type": "sender",
    }}));

    let answer = bot.send(query).await;
    assert_eq!(inline_articles(&answer), []);
    assert_eq!(methods(&answer), ["AnswerInlineQuery"]);
}

/// A message that is no command reaches no branch in a group, so the bot keeps quiet there.
#[tokio::test]
async fn a_plain_message_in_a_group_gets_no_answer() {
    let bot = TestBot::start(AppConfig::default()).await;
    let answer = bot.send_untaken(message(Chat::Group, "hello")).await;
    assert!(answer.is_empty(), "{answer:?}");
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
    assert_eq!(count_dicks(&bot.db).await, 0, "the command was carried out");

    let answer = bot.send(press(Chat::Forum, "top:page:1")).await;
    assert_eq!(alerts(&answer), [t!("errors.forbidden_topic_callback", locale = "en").to_string()]);
    assert_eq!(answer.len(), 1, "the press did more than refuse: {answer:?}");

    let answer = bot.send(message(Chat::Forum, "/topics")).await;
    let picker = t!("commands.topics.state.forbidden_here", locale = "en", count = 1);
    assert_eq!(texts(&answer), [picker.to_string()], "/topics is refused in its own topic");
}

/// A game command grows a dick in a group and is turned away in a private chat.
#[tokio::test]
async fn a_game_command_works_in_a_group_only() {
    let bot = TestBot::start(AppConfig::default()).await;

    let answer = bot.send(message(Chat::Private, "/grow")).await;
    assert_eq!(texts(&answer), [t!("errors.not_group_chat", locale = "en").to_string()]);
    assert_eq!(count_dicks(&bot.db).await, 0);

    let answer = bot.send(message(Chat::Group, "/grow")).await;
    assert_eq!(texts(&answer).len(), 1);
    assert_eq!(count_dicks(&bot.db).await, 1);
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
    assert_eq!(username.as_deref(), Some("test_player"));
}

/// A chosen result is carried out in the chat its message is in, and the message shows the answer.
#[tokio::test]
async fn a_chosen_inline_result_grows_in_the_chat_of_its_message() {
    let bot = TestBot::start(AppConfig::default()).await;
    sqlx::query!("INSERT INTO Chats (chat_id, chat_instance) VALUES ($1, $2)", GROUP_ID, CHAT_INSTANCE)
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
    config.rate_limit.warnings = Limit::new(3);
    let bot = TestBot::start(config).await;

    let late = message_at(Chat::Group, "/grow", Utc::now() - chrono::Duration::hours(1));
    assert!(bot.send(late).await.is_empty());
    assert_eq!(count_dicks(&bot.db).await, 0, "the late command was carried out");

    bot.send(message(Chat::Group, "/grow")).await;
    let limited = t!("errors.rate_limited", locale = "en").to_string();
    let answer = bot.send(message(Chat::Group, "/top")).await;
    assert_eq!(texts(&answer), [limited.as_str()]);
    let answer = bot.send(press(Chat::Group, "top:page:1")).await;
    assert_eq!(alerts(&answer), [limited.as_str()]);
    let answer = bot.send(inline_query()).await;
    let title = t!("errors.rate_limited_inline_title", locale = "en").to_string();
    assert_eq!(inline_articles(&answer), [(title, limited)]);

    let answer = bot.send(message(Chat::Group, "/top")).await;
    assert!(answer.is_empty(), "a request past the warnings was answered: {answer:?}");
}

/// The title and the text of every article an inline answer offers.
fn inline_articles(answer: &[(String, Value)]) -> Vec<(String, String)> {
    let body = body_of(answer, "AnswerInlineQuery")
        .expect("the inline query wasn't answered");
    body["results"].as_array()
        .expect("the answer has no results")
        .iter()
        .map(|article| {
            let text = &article["input_message_content"]["message_text"];
            (article["title"].as_str().unwrap_or_default().to_owned(), text.as_str().unwrap_or_default().to_owned())
        })
        .collect()
}
