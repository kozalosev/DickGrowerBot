use serde_json::{json, Value};
use sqlx::{Pool, Postgres};
use teloxide::types::MaybeInaccessibleMessage;
use crate::config::{CacheConfig, CacheMode, DeletionMode, InlineGroups};
use crate::fake_telegram::{administrator, FakeApi};
use crate::handlers::utils::callbacks::build_callback_query;
use crate::handlers::utils::tghack;
use crate::repo::Chats;
use crate::repo::test::{count_scheduled_deletions, fresh_db};
use super::*;

const BOT_ID: u64 = 6000000001;
const SUPERGROUP_ID: i64 = -1001100294568;
const PRIVATE_CHAT_ID: i64 = 1253681278;
const REPORT_SECS: i64 = 120;
const WARNING_SECS: i64 = 30;

#[test]
fn reading_time_scales_with_length() {
    // 1000 chars/min => 1000 chars take a minute, 2000 take two.
    assert_eq!(reading_time(CharCount::new(0), 1000), Duration::ZERO);
    assert_eq!(reading_time(CharCount::new(1000), 1000), Duration::from_mins(1));
    assert_eq!(reading_time(CharCount::new(2000), 1000), Duration::from_mins(2));
}

#[test]
fn reading_time_zero_speed_disables_adjustment() {
    assert_eq!(reading_time(CharCount::new(5000), 0), Duration::ZERO);
}

/// The bot opens no group for the placeholder, so only a message it can delete is scheduled.
#[tokio::test]
async fn only_a_deletable_inline_message_ignores_the_placeholder_policy() {
    let db = fresh_db().await;
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let service = service(&db, &cache, config(DeletionMode::Enabled));
    let lang_code = LanguageCode::default();
    let schedule = |id: String| service.schedule_inline(InlineMessageId::new(id), None, MessageGroup::Report,
                                                        CharCount::new(0), &lang_code);

    schedule("AgAAAOEcAABzXwsRJ0Cs2A".to_owned()).await;
    assert_eq!(count_scheduled_deletions(&db).await, 0, "an id that names no chat can only be shrunk");

    schedule(tghack::inline_message_id_of(SUPERGROUP_ID)).await;
    assert_eq!(count_scheduled_deletions(&db).await, 1, "a supergroup's message is deleted on the ordinary delay");

    rights::remember_deletion_right(&cache, ChatId(SUPERGROUP_ID - 1), false, Duration::from_hours(1)).await;
    schedule(tghack::inline_message_id_of(SUPERGROUP_ID - 1)).await;
    assert_eq!(count_scheduled_deletions(&db).await, 1, "a chat known to refuse can only be shrunk");
}

/// Which of the answer and its command are scheduled, and when, depends on the mode and on what is
/// known of the bot's rights. Telegram is asked only by the mode that can't guess.
#[tokio::test]
async fn the_command_goes_with_its_answer_when_the_mode_and_the_rights_allow() {
    use DeletionMode::*;

    let db = fresh_db().await;
    let api = FakeApi::start(|_| json!({ "ok": true, "result": administrator(BOT_ID, true) })).await;
    let both = vec![("reply".to_owned(), REPORT_SECS), ("command".to_owned(), REPORT_SECS + WARNING_SECS)];
    let answer_only = vec![("reply".to_owned(), REPORT_SECS)];
    let cases = [
        ("rights unknown", Enabled, None, both.clone(), 0),
        ("rights refused", Enabled, Some(false), answer_only.clone(), 0),
        ("commands never touched", WithoutCommand, None, answer_only, 0),
        ("all or nothing, refused", OnlyWithCommand, Some(false), vec![], 0),
        ("all or nothing, unknown", OnlyWithCommand, None, both, 1),
    ];
    for (n, (case, mode, rights, expected, requests)) in (1..).zip(cases) {
        let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
        let chat_id = SUPERGROUP_ID - n;
        if let Some(may_delete) = rights {
            rights::remember_deletion_right(&cache, ChatId(chat_id), may_delete, Duration::from_hours(1)).await;
        }
        let before = api.methods().len();
        let (command, answer) = answer_to_a_command(chat_id, "a report");
        service(&db, &cache, config(mode))
            .schedule(&api.bot, &command, &answer, MessageGroup::Report, &LanguageCode::default()).await;
        assert_eq!(scheduled_in(&db, chat_id).await, expected, "{case}");
        assert_eq!(api.methods().len() - before, requests, "{case}");
    }
}

/// A private chat and a group kept for ever are not cleaned up; a long answer stays long enough to
/// be read.
#[tokio::test]
async fn an_answer_lingers_for_its_group_and_its_reading_time() {
    let db = fresh_db().await;
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let config = SelfDestructionConfig { reading_speed_cpm: 60, ..config(DeletionMode::WithoutCommand) };
    let service = service(&db, &cache, config);

    let (command, answer) = answer_to_a_command(PRIVATE_CHAT_ID, "a report");
    service.schedule(&api.bot, &command, &answer, MessageGroup::Report, &LanguageCode::default()).await;
    assert_eq!(scheduled_in(&db, PRIVATE_CHAT_ID).await, []);

    let (command, answer) = answer_to_a_command(SUPERGROUP_ID, "a notice");
    service.schedule(&api.bot, &command, &answer, MessageGroup::Notice, &LanguageCode::default()).await;
    assert_eq!(scheduled_in(&db, SUPERGROUP_ID).await, [], "a notice is kept for ever here");

    let (command, answer) = answer_to_a_command(SUPERGROUP_ID, &"a".repeat(300));
    service.schedule(&api.bot, &command, &answer, MessageGroup::Report, &LanguageCode::default()).await;
    assert_eq!(scheduled_in(&db, SUPERGROUP_ID).await, [("reply".to_owned(), 300)]);
}

/// Turning a page moves the deletion as far as a fresh answer would have it, the command along with
/// it; a message that already carries the warning is going, and its page isn't turned.
#[tokio::test]
async fn a_page_turn_puts_off_the_deletion_until_the_warning() {
    let db = fresh_db().await;
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let config = SelfDestructionConfig { reading_speed_cpm: 60, ..config(DeletionMode::Enabled) };
    let service = service(&db, &cache, config);
    let chat = ChatIdKind::ID(TelegramChatId::new(SUPERGROUP_ID));
    let (command, answer) = answer_to_a_command(SUPERGROUP_ID, "a report");
    service.schedule(&api.bot, &command, &answer, MessageGroup::Report, &LanguageCode::default()).await;

    let turn = service.extend_page(&press_under(&answer), &chat, MessageGroup::Report, CharCount::new(600)).await;
    assert_eq!(turn, PageTurn::Allowed);
    assert_eq!(scheduled_in(&db, SUPERGROUP_ID).await,
        [("reply".to_owned(), 600), ("command".to_owned(), 600 + WARNING_SECS)]);

    sqlx::query!("UPDATE Scheduled_Message_Deletions SET state = 'warned' WHERE message_kind = 'reply'")
        .execute(&db).await.expect("couldn't warn the answer");
    let turn = service.extend_page(&press_under(&answer), &chat, MessageGroup::Report, CharCount::new(1200)).await;
    assert_eq!(turn, PageTurn::TooLate);
    assert_eq!(scheduled_in(&db, SUPERGROUP_ID).await,
        [("reply".to_owned(), 600), ("command".to_owned(), 600 + WARNING_SECS)]);
}

/// A page turned on an inline message puts its deletion off just the same.
#[tokio::test]
async fn a_page_turn_puts_off_an_inline_message_too() {
    let db = fresh_db().await;
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let config = SelfDestructionConfig { reading_speed_cpm: 60, ..config(DeletionMode::Enabled) };
    let service = service(&db, &cache, config);
    let chat = ChatIdKind::ID(TelegramChatId::new(SUPERGROUP_ID));
    let inline_message_id = tghack::inline_message_id_of(SUPERGROUP_ID);
    service.schedule_inline(InlineMessageId::new(inline_message_id.clone()), Some(chat.clone()),
        MessageGroup::Report, CharCount::new(0), &LanguageCode::default()).await;
    assert_eq!(inline_seconds(&db).await, [REPORT_SECS]);

    let mut press = build_callback_query("top:page:1".to_owned());
    press.inline_message_id = Some(inline_message_id);
    let turn = service.extend_page(&press, &chat, MessageGroup::Report, CharCount::new(600)).await;
    assert_eq!(turn, PageTurn::Allowed);
    assert_eq!(inline_seconds(&db).await, [600]);
}

/// An application that has been answered is worth keeping, so its deletion is called off.
#[tokio::test]
async fn an_answered_application_is_kept() {
    let db = fresh_db().await;
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let service = service(&db, &cache, config(DeletionMode::WithoutCommand));
    let (command, answer) = answer_to_a_command(SUPERGROUP_ID, "an application");
    service.schedule(&api.bot, &command, &answer, MessageGroup::Report, &LanguageCode::default()).await;

    assert_eq!(scheduled_in(&db, SUPERGROUP_ID).await, [("reply".to_owned(), REPORT_SECS)]);

    service.cancel_message(answer.chat.id, answer.id).await;
    assert_eq!(scheduled_in(&db, SUPERGROUP_ID).await, []);
}

/// The command goes at the same moment as an answer counted as warned.
#[tokio::test]
async fn an_answer_counted_as_warned_takes_its_command_along() {
    let db = fresh_db().await;
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let service = service(&db, &cache, config(DeletionMode::Enabled));
    let (command, answer) = answer_to_a_command(SUPERGROUP_ID, "an application");
    service.schedule(&api.bot, &command, &answer, MessageGroup::Report, &LanguageCode::default()).await;

    service.count_as_warned(&press_under(&answer)).await;
    let mut scheduled = scheduled_in(&db, SUPERGROUP_ID).await;
    scheduled.sort();
    assert_eq!(scheduled, [("command".to_owned(), WARNING_SECS), ("reply".to_owned(), WARNING_SECS)]);
}

/// An answer that is kept stays kept, and its command goes when it was going to.
#[tokio::test]
async fn the_command_of_a_kept_answer_is_not_hurried() {
    let db = fresh_db().await;
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let service = service(&db, &cache, config(DeletionMode::Enabled));
    let (command, answer) = answer_to_a_command(SUPERGROUP_ID, "an application");
    service.schedule(&api.bot, &command, &answer, MessageGroup::Report, &LanguageCode::default()).await;
    service.cancel_message(answer.chat.id, answer.id).await;

    let before = scheduled_in(&db, SUPERGROUP_ID).await;
    assert_eq!(before.len(), 1, "only the command is waiting");

    service.count_as_warned(&press_under(&answer)).await;
    assert_eq!(scheduled_in(&db, SUPERGROUP_ID).await, before, "nothing is hurried");
}

/// A command with no answer of its own goes after its group's delay, as long as the bot may delete
/// it; never in a private chat, nor for a group kept forever.
#[tokio::test]
async fn a_lone_command_goes_where_the_bot_may_delete_it() {
    let db = fresh_db().await;
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let service = service(&db, &cache, config(DeletionMode::Enabled));
    let schedule = async |chat_id, group| {
        let (command, _) = answer_to_a_command(chat_id, "a report");
        service.schedule_command(&api.bot, &command, group, &LanguageCode::default()).await;
    };

    schedule(SUPERGROUP_ID, MessageGroup::Report).await;
    assert_eq!(scheduled_in(&db, SUPERGROUP_ID).await, [("command".to_owned(), REPORT_SECS)]);

    schedule(PRIVATE_CHAT_ID, MessageGroup::Report).await;
    assert_eq!(scheduled_in(&db, PRIVATE_CHAT_ID).await, []);

    schedule(SUPERGROUP_ID - 1, MessageGroup::Notice).await;
    assert_eq!(scheduled_in(&db, SUPERGROUP_ID - 1).await, [], "a notice is kept for ever here");

    rights::remember_deletion_right(&cache, ChatId(SUPERGROUP_ID - 2), false, Duration::from_hours(1)).await;
    schedule(SUPERGROUP_ID - 2, MessageGroup::Report).await;
    assert_eq!(scheduled_in(&db, SUPERGROUP_ID - 2).await, [], "the bot may not delete the command");

    assert!(api.methods().is_empty(), "nothing was asked of Telegram");
}

/// Report messages go after two minutes and notices are kept for ever, each warned for half a minute
/// first; the reading time is not counted.
fn config(mode: DeletionMode) -> SelfDestructionConfig {
    SelfDestructionConfig {
        mode,
        report: Duration::from_mins(2),
        warning: Duration::from_secs(30),
        inline_groups: InlineGroups::default(),
        ..Default::default()
    }
}

fn service(db: &Pool<Postgres>, cache: &Cache, config: SelfDestructionConfig) -> SelfDestructionService {
    let cleanup = CleanupPolicy::new(Chats::new(db.clone(), Default::default()), cache.clone(), Duration::from_hours(1));
    SelfDestructionService::new(config, ScheduledDeletions::new(db.clone()), cleanup, cache.clone(),
                                TeloxideUserId(BOT_ID), Duration::from_hours(1))
}

/// The kind of each message scheduled in the chat, and how many seconds after it was scheduled it
/// goes, in the order they go.
async fn scheduled_in(db: &Pool<Postgres>, chat_id: i64) -> Vec<(String, i64)> {
    sqlx::query!(
        r#"SELECT message_kind::text AS "kind!",
                round(EXTRACT(EPOCH FROM fire_after - created_at))::bigint AS "seconds!"
            FROM Scheduled_Message_Deletions WHERE chat_id = $1 ORDER BY fire_after"#,
        chat_id)
        .fetch_all(db).await.expect("couldn't read the scheduled deletions")
        .into_iter()
        .map(|row| (row.kind, row.seconds))
        .collect()
}

/// How many seconds after it was scheduled each inline message goes.
async fn inline_seconds(db: &Pool<Postgres>) -> Vec<i64> {
    sqlx::query_scalar!(
        r#"SELECT round(EXTRACT(EPOCH FROM fire_after - created_at))::bigint AS "seconds!"
            FROM Scheduled_Message_Deletions WHERE inline_message_id IS NOT NULL"#)
        .fetch_all(db).await.expect("couldn't read the scheduled deletions")
}

/// A command of a player and the bot's answer to it, which replies to the command.
fn answer_to_a_command(chat_id: i64, text: &str) -> (Message, Message) {
    let chat = if chat_id > 0 {
        json!({ "id": chat_id, "type": "private", "first_name": "tester" })
    } else {
        json!({ "id": chat_id, "type": "supergroup", "title": "chat" })
    };
    let command = json!({
        "message_id": 4, "date": 1675229100, "chat": chat, "text": "/top",
        "from": { "id": PRIVATE_CHAT_ID, "is_bot": false, "first_name": "tester" },
    });
    let answer = json!({
        "message_id": 5, "date": 1675229140, "chat": chat, "text": text,
        "from": { "id": BOT_ID, "is_bot": true, "first_name": "bot", "username": "DickGrowerBot" },
        "reply_to_message": command,
    });
    (message(command), message(answer))
}

fn message(json: Value) -> Message {
    serde_json::from_value(json).expect("couldn't build the message")
}

/// A press on a button under `answer`.
fn press_under(answer: &Message) -> CallbackQuery {
    let mut query = build_callback_query("top:page:1".to_owned());
    query.message = Some(MaybeInaccessibleMessage::Regular(Box::new(answer.clone())));
    query
}

