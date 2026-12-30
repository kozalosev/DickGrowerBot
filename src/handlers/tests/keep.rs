use std::time::Duration;
use chrono::Utc;
use rust_i18n::t;
use serde_json::{json, Value};
use teloxide::types::Update;
use crate::config::{AppConfig, DeletionMode, MessageGroup, SelfDestructionConfig};
use crate::domain::primitives::LanguageCode;
use crate::domain::primitives::chat::{TelegramChatId, TelegramMessageId};
use crate::repo::{DeletionTarget, MessageKind, NewDeletion, ScheduledDeletions};
use crate::repo::test::{OPPONENT_NAME, OPPONENT_UID, UID};
use crate::test_bot::{self, Chat, TestBot, GROUP_ID};

/// The bot's message the tests keep.
const KEPT: i32 = 50;

/// Any member keeps a scheduled answer: it is marked, it leaves the queue, and the `/keep` itself
/// goes like any other command.
#[tokio::test]
async fn anyone_keeps_an_answer_and_the_command_goes() {
    let bot = TestBot::start(enabled()).await;
    schedule(&bot, MessageKind::Reply).await;

    let answer = bot.send(keep(None, stranger())).await;
    assert_eq!(test_bot::methods(&answer), ["SetMessageReaction"]);
    let reaction = &answer[0].1;
    assert_eq!(reaction["message_id"], KEPT);
    assert_eq!(reaction["reaction"], json!([{ "type": "emoji", "emoji": "🗿" }]));
    assert_eq!(scheduled(&bot).await, [(1, "command".to_owned())], "the answer is still scheduled");
}

/// A battle offer is its initiator's to keep, read off its button.
#[tokio::test]
async fn an_offer_is_kept_by_its_initiator_only() {
    let bot = TestBot::start(enabled()).await;
    schedule(&bot, MessageKind::Reply).await;
    let offer = format!("pvp:{UID}:10:12345");

    let answer = bot.send(keep(Some(&offer), stranger())).await;
    assert_eq!(test_bot::texts(&answer), [t!("commands.keep.errors.not_initiator", locale = "en")]);
    assert!(scheduled(&bot).await.contains(&(KEPT, "reply".to_owned())), "another member kept the offer");

    let answer = bot.send(keep(Some(&offer), test_bot::sender("Player"))).await;
    assert_eq!(test_bot::methods(&answer), ["SetMessageReaction"]);
    assert!(!scheduled(&bot).await.contains(&(KEPT, "reply".to_owned())), "the initiator couldn't keep the offer");
}

/// Nothing is kept without a reply, nor where nothing of the bot's waits, nor once the warning is
/// on the message; and nothing at all while messages don't self-destruct.
#[tokio::test]
async fn nothing_is_kept_that_cant_be() {
    let bot = TestBot::start(enabled()).await;
    let refusal = async |update| {
        let answer = bot.send(update).await;
        let [text] = test_bot::texts(&answer).try_into().expect("one answer");
        text
    };
    let no_reply = test_bot::message(Chat::Group, "/keep");
    assert_eq!(refusal(no_reply).await, t!("commands.keep.errors.not_reply", locale = "en"));
    let not_found = t!("commands.keep.errors.not_found", locale = "en");
    assert_eq!(refusal(keep(None, stranger())).await, not_found, "nothing was scheduled");

    schedule(&bot, MessageKind::Command).await;
    assert_eq!(refusal(keep(None, stranger())).await, not_found, "a command was kept");

    sqlx::query!("UPDATE Scheduled_Message_Deletions SET message_kind = 'reply', state = 'warned' WHERE message_id = $1",
            KEPT)
        .execute(&bot.db).await.expect("couldn't warn the message");
    assert_eq!(refusal(keep(None, stranger())).await, t!("commands.keep.errors.too_late", locale = "en"));

    let disabled = SelfDestructionConfig { mode: DeletionMode::Disabled, ..config() };
    let bot = TestBot::start(AppConfig { self_destruction: disabled, ..AppConfig::default() }).await;
    let answer = bot.send(keep(None, stranger())).await;
    assert_eq!(test_bot::texts(&answer), [t!("errors.feature_disabled", locale = "en")]);
}

/// A chat that forbids the reaction still learns that the message stays.
#[tokio::test]
async fn a_refused_reaction_is_told_in_words() {
    let bot = TestBot::answering(enabled(), |method, body| match method {
        "SetMessageReaction" => json!({ "ok": false, "error_code": 400, "description": "Bad Request: REACTION_INVALID" }),
        _ => test_bot::default_answer(method, body),
    }).await;
    schedule(&bot, MessageKind::Reply).await;

    let answer = bot.send(keep(None, stranger())).await;
    assert_eq!(test_bot::methods(&answer), ["SetMessageReaction", "SendMessage"]);
    assert_eq!(test_bot::texts(&answer), [t!("commands.keep.kept", locale = "en")]);
    assert!(!scheduled(&bot).await.contains(&(KEPT, "reply".to_owned())), "the message wasn't kept");
}

fn enabled() -> AppConfig {
    AppConfig { self_destruction: config(), ..AppConfig::default() }
}

fn config() -> SelfDestructionConfig {
    SelfDestructionConfig {
        notice: Duration::from_mins(2),
        mode: DeletionMode::Enabled,
        ..Default::default()
    }
}

fn stranger() -> Value {
    test_bot::other_user(OPPONENT_UID, OPPONENT_NAME)
}

/// A `/keep` by `user`, in reply to the bot's message [`KEPT`].
fn keep(button_data: Option<&str>, user: Value) -> Update {
    let replied = test_bot::bot_message_json(Chat::Group, KEPT, button_data);
    test_bot::reply_to(Chat::Group, "/keep", replied, user)
}

/// Schedules [`KEPT`] as a row of `kind`, due a while later.
async fn schedule(bot: &TestBot, kind: MessageKind) {
    let row = NewDeletion {
        target: DeletionTarget::ChatMessage {
            chat_id: TelegramChatId::new(GROUP_ID),
            message_id: TelegramMessageId::new(KEPT.try_into().expect("a positive id")),
        },
        kind,
        group: MessageGroup::Report,
        lang_code: LanguageCode::default(),
        fire_after: Utc::now() + Duration::from_mins(5),
    };
    ScheduledDeletions::new(bot.db.clone()).schedule(&[row])
        .await.expect("couldn't schedule the message");
}

/// The messages of the group waiting for their deletion, and their kinds.
async fn scheduled(bot: &TestBot) -> Vec<(i32, String)> {
    sqlx::query!(
            r#"SELECT message_id AS "message_id!", message_kind::text AS "kind!" FROM Scheduled_Message_Deletions
                WHERE chat_id = $1 AND finished_at IS NULL ORDER BY message_id"#,
            GROUP_ID)
        .fetch_all(&bot.db)
        .await.expect("couldn't read the scheduled deletions")
        .into_iter()
        .map(|row| (row.message_id, row.kind))
        .collect()
}
