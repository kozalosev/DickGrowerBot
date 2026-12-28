use chrono::Utc;
use rust_i18n::t;
use serde_json::{json, Value};
use teloxide::types::Update;
use crate::config::AppConfig;
use crate::repo::test::{count_dicks, length_of, NAME, UID};
use crate::test_bot::{self, Chat, TestBot, BOT_ID, GROUP_ID, LEGACY_GROUP_ID};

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
    assert_eq!(count_dicks(&bot.db).await, 0, "a command grew in a group that isn't anchored");

    let answer = bot.send(test_bot::press(Chat::LegacyGroup, "setup:activate")).await;
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);
    assert_eq!(answer[0].1["text"], t!("setup.activated", locale = "en").as_ref());
    let instance = sqlx::query_scalar!("SELECT chat_instance FROM Chats WHERE chat_id = $1", LEGACY_GROUP_ID)
        .fetch_one(&bot.db)
        .await.expect("the group wasn't stored");
    assert_eq!(instance.as_deref(), Some(test_bot::CHAT_INSTANCE));

    bot.send(test_bot::message(Chat::LegacyGroup, "/grow")).await;
    assert_eq!(count_dicks(&bot.db).await, 1);
}

/// An anchored group that becomes a supergroup brings its players along, and the bot keeps quiet on
/// both sides of the move.
#[tokio::test]
async fn an_anchored_group_moves_whole_to_its_supergroup() {
    let bot = TestBot::start(AppConfig::default()).await;
    bot.send(added_to_the_group()).await;
    bot.send(test_bot::press(Chat::LegacyGroup, "setup:activate")).await;
    bot.send(test_bot::message(Chat::LegacyGroup, "/grow")).await;

    let answer = bot.send(migration(Chat::LegacyGroup, "migrate_to_chat_id", GROUP_ID)).await;
    assert_eq!(test_bot::texts(&answer), Vec::<String>::new());
    let answer = bot.send(migration(Chat::Group, "migrate_from_chat_id", LEGACY_GROUP_ID)).await;
    assert_eq!(test_bot::texts(&answer), Vec::<String>::new());
    assert_eq!(length_of(&bot.db, UID, GROUP_ID).await, 1);
}

/// The new supergroup, and only it, is told what was lost: everything played inline when the bot
/// didn't know the group, the inline half when it knew the group by its id only.
#[tokio::test]
async fn a_migrated_group_is_told_what_it_lost() {
    for (known_by_id, key) in [(false, "migration.lost"), (true, "migration.lost_inline")] {
        let bot = TestBot::start(AppConfig::default()).await;
        if known_by_id {
            sqlx::query!("INSERT INTO Chats (chat_id) VALUES ($1)", LEGACY_GROUP_ID)
                .execute(&bot.db)
                .await.expect("couldn't store the group");
        }

        let answer = bot.send(migration(Chat::LegacyGroup, "migrate_to_chat_id", GROUP_ID)).await;
        assert_eq!(test_bot::texts(&answer), Vec::<String>::new(), "the old group was answered");
        let answer = bot.send(migration(Chat::Group, "migrate_from_chat_id", LEGACY_GROUP_ID)).await;
        assert_eq!(test_bot::texts(&answer), [t!(key, locale = "en")], "known by its id: {known_by_id}");
    }
}

/// The service message of a migration in `chat`, naming the chat on its other side.
fn migration(chat: Chat, field: &str, other_chat_id: i64) -> Update {
    let mut message = test_bot::message_json(chat, "", Utc::now(), NAME);
    message.as_object_mut().expect("a message is an object").remove("text");
    message[field] = json!(other_chat_id);
    test_bot::update(json!({ "message": message }))
}

/// The bot becoming a member of the legacy group.
fn added_to_the_group() -> Update {
    let member = |status: &str| -> Value {
        json!({ "status": status, "user": { "id": BOT_ID, "is_bot": true, "first_name": "Bot", "username": "DickGrowerBot" } })
    };
    test_bot::update(json!({ "my_chat_member": {
        "chat": { "id": LEGACY_GROUP_ID, "type": "group", "title": "Test" },
        "from": test_bot::sender(NAME),
        "date": Utc::now().timestamp(),
        "old_chat_member": member("left"),
        "new_chat_member": member("member"),
    }}))
}
