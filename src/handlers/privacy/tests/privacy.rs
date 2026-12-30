use chrono::Utc;
use serde_json::json;
use crate::config::AppConfig;
use crate::repo::test::NAME;
use crate::test_bot::{message, message_json, texts, update, Chat, TestBot};
use super::{EN_POLICY, RU_POLICY};

/// The policy is sent in the sender's language, in a private chat and a group alike.
#[tokio::test]
async fn the_policy_is_sent_in_the_language_of_its_reader() {
    let bot = TestBot::start(AppConfig::default()).await;
    let answer = bot.send(message(Chat::Private, "/privacy")).await;
    assert_eq!(texts(&answer), [EN_POLICY]);

    let mut russian = message_json(Chat::Group, "/privacy", Utc::now(), NAME);
    russian["from"]["language_code"] = json!("ru");
    let answer = bot.send(update(json!({ "message": russian }))).await;
    assert_eq!(texts(&answer), [RU_POLICY]);
}
