use chrono::Utc;
use rust_i18n::t;
use serde_json::{json, Value};
use teloxide::types::Update;
use crate::config::AppConfig;
use crate::repo::test::NAME;
use crate::test_bot::{self, Chat, TestBot, BOT_ID, LEGACY_GROUP_ID};

/// Added to a legacy group, the bot asks for the tap that anchors it, and asks again at every
/// command until somebody taps. The tap stores both of the group's ids, and the commands work.
#[tokio::test]
async fn a_legacy_group_plays_once_it_is_anchored() {
    let bot = TestBot::start(AppConfig::default()).await;
    let setup = t!("setup.text", locale = "en").into_owned();

    let answer = bot.send(added_to_the_group()).await;
    assert_eq!(test_bot::texts(&answer), std::slice::from_ref(&setup));
    let button = &answer[0].1["reply_markup"]["inline_keyboard"][0][0];
    assert_eq!(button["callback_data"], "setup:activate");

    let answer = bot.send(test_bot::message(Chat::LegacyGroup, "/grow")).await;
    assert_eq!(test_bot::texts(&answer), [setup]);
    assert_eq!(dicks(&bot).await, 0, "a command grew in a group that isn't anchored");

    let answer = bot.send(test_bot::press(Chat::LegacyGroup, "setup:activate")).await;
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);
    assert_eq!(answer[0].1["text"], t!("setup.activated", locale = "en").as_ref());
    let instance = sqlx::query_scalar!("SELECT chat_instance FROM Chats WHERE chat_id = $1", LEGACY_GROUP_ID)
        .fetch_one(&bot.db)
        .await.expect("the group wasn't stored");
    assert_eq!(instance.as_deref(), Some("some-instance"));

    bot.send(test_bot::message(Chat::LegacyGroup, "/grow")).await;
    assert_eq!(dicks(&bot).await, 1);
}

async fn dicks(bot: &TestBot) -> i64 {
    sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM Dicks"#)
        .fetch_one(&bot.db)
        .await.expect("couldn't count the dicks")
}

/// The bot becoming a member of the legacy group.
fn added_to_the_group() -> Update {
    let member = |status: &str| -> Value {
        json!({ "status": status, "user": { "id": BOT_ID, "is_bot": true, "first_name": "Bot", "username": "DickGrowerBot" } })
    };
    test_bot::update(json!({ "my_chat_member": {
        "chat": { "id": LEGACY_GROUP_ID, "type": "group", "title": "Test" },
        "from": test_bot::from(NAME),
        "date": Utc::now().timestamp(),
        "old_chat_member": member("left"),
        "new_chat_member": member("member"),
    }}))
}
