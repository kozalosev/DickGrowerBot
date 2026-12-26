use std::time::Duration;
use chrono::NaiveDate;
use serde_json::{json, Value};
use sqlx::{Pool, Postgres};
use teloxide::types::Seconds;
use crate::config::{CacheConfig, CacheMode, IntegrationsConfig};
use crate::domain::primitives::{AttemptsCount, Limit};
use crate::domain::primitives::chat::{ChatIdPartiality, InternalChatId, TelegramChatId, TopicId};
use crate::fake_telegram::FakeApi;
use crate::repo::test::{create_chat, far_future, fresh_db, repos, CHAT_ID};
use crate::users::init_language_service;
use super::*;

#[tokio::test]
async fn each_answer_of_telegram_has_its_outcome() {
    use RequestError::{Api, RetryAfter};
    use ApiError::*;

    let db = fresh_db().await;
    let repos = repos(&db);
    let cases = [
        ("accepted", Ok(()), Outcome::Sent),
        // A refusal teloxide has a variant for is final: the same payload would get the same answer.
        ("final", Err(Api(MessageIsTooLong)), Outcome::Failed),
        // Telegram's own 5xx answers arrive as `Unknown`, so they stay worth another attempt.
        ("unknown", Err(Api(Unknown("Internal Server Error".to_owned()))), Outcome::Retry),
        ("flood wait", Err(RetryAfter(Seconds::from_seconds(5))), Outcome::Retry),
    ];
    for (case, result, expected) in cases {
        let outcome = outcome_of(result, &repos, &broadcast(CHAT_ID)).await;
        assert_eq!(outcome, expected, "{case}");
    }
}

#[tokio::test]
async fn only_a_closed_chat_is_marked_unreachable() {
    use ApiError::*;

    let db = fresh_db().await;
    let repos = repos(&db);
    // A muted bot gets a wording teloxide has no variant for, and it still means the chat is closed.
    let muted = "Bad Request: not enough rights to send text messages to the chat".to_owned();
    let cases = [
        ("kicked", BotKicked, Outcome::Unreachable, true),
        ("muted", Unknown(muted), Outcome::Unreachable, true),
        ("final refusal", MessageIsTooLong, Outcome::Failed, false),
    ];
    for (n, (case, error, expected, unreachable)) in (1..).zip(cases) {
        let chat_id = TelegramChatId::new(CHAT_ID - n);
        repos.chats.upsert_chat(&ChatIdPartiality::Specific(chat_id.into()))
            .await.expect("couldn't create the chat");

        let outcome = outcome_of(Err(RequestError::Api(error)), &repos, &broadcast(chat_id.value())).await;
        let chat = repos.chats.get_chat(chat_id.into())
            .await.expect("couldn't fetch the chat")
            .expect("the chat should exist");
        assert_eq!(outcome, expected, "{case}");
        assert_eq!(chat.is_unreachable, unreachable, "{case}");
    }
}

/// What each answer leaves in the queue: an ending, or the row put back for a later attempt until
/// the attempts run out.
#[tokio::test]
async fn a_sent_summary_ends_its_row_and_a_refused_one_ends_or_waits() {
    let db = fresh_db().await;
    let repos = repos(&db);
    let refusal = |code: u16, description: &str| json!({ "ok": false, "error_code": code, "description": description });
    let cases = [
        ("sent", sent(), 0, "sent, 0 attempts"),
        ("final", refusal(400, "Bad Request: message is too long"), 0, "failed, 0 attempts"),
        ("kicked", refusal(403, "Forbidden: bot was kicked from the group chat"), 0, "unreachable, 0 attempts"),
        ("retried", refusal(500, "Internal Server Error"), 0, "pending, 1 attempts"),
        ("given up", refusal(500, "Internal Server Error"), 1, "failed, 2 attempts"),
    ];
    for (n, (case, answer, attempts, expected)) in (1..).zip(cases) {
        let api = FakeApi::start(move |_| answer.clone()).await;
        let telegram_id = CHAT_ID - n;
        let internal_id = create_chat(&db, telegram_id).await;
        let row = queue(&db, internal_id, attempts).await;

        send_the_due_summary(&api, &repos).await;

        assert_eq!(state_of(&db, row).await, expected, "{case}");
        let calls = api.calls();
        let (_, request) = calls.iter()
            .find(|(path, _)| path.ends_with("SendMessage"))
            .expect("the summary was sent");
        assert_eq!(request["chat_id"], telegram_id, "{case}");
        assert_eq!(request["parse_mode"], "HTML", "{case}");
    }
}

/// A forum that keeps the bot in a topic gets its summary there, since nothing is replied to.
#[tokio::test]
async fn a_summary_goes_to_the_topic_the_chat_keeps_the_bot_in() {
    let db = fresh_db().await;
    let repos = repos(&db);
    let internal_id = create_chat(&db, CHAT_ID).await;
    let chat = ChatIdPartiality::Specific(TelegramChatId::new(CHAT_ID).into());
    repos.chats.allow_topic(&chat, TopicId::new(42))
        .await.expect("couldn't keep the bot in a topic");
    queue(&db, internal_id, 0).await;
    let api = FakeApi::start(|_| sent()).await;

    send_the_due_summary(&api, &repos).await;

    let calls = api.calls();
    assert_eq!(calls[0].1["message_thread_id"], 42);
}

fn broadcast(chat_id: i64) -> ScheduledBroadcast {
    ScheduledBroadcast {
        id: ScheduledBroadcastId::new(1),
        chat_id: TelegramChatId::new(chat_id),
        internal_chat_id: InternalChatId::new(1),
        shrink_date: NaiveDate::from_ymd_opt(2026, 12, 21).expect("a valid date"),
        attempts: AttemptsCount::new(0),
        lang_code: None,
    }
}

/// Queues today's summary for the chat, as though `attempts` had already failed, and returns its id.
async fn queue(db: &Pool<Postgres>, internal_chat_id: i64, attempts: i32) -> i64 {
    sqlx::query_scalar!(
        "INSERT INTO Scheduled_Shrink_Broadcasts (chat_id, shrink_date, attempts) VALUES ($1, current_date, $2) \
            RETURNING id",
        internal_chat_id, attempts)
        .fetch_one(db).await.expect("couldn't queue the summary")
}

/// Where the row is, as `state, n attempts`, with an unfinished row as `pending`.
async fn state_of(db: &Pool<Postgres>, id: i64) -> String {
    let row = sqlx::query!(
        r#"SELECT CASE WHEN finished_at IS NULL THEN 'pending' ELSE state::text END AS "state!", attempts
            FROM Scheduled_Shrink_Broadcasts WHERE id = $1"#,
        id)
        .fetch_one(db).await.expect("couldn't read the summary");
    format!("{}, {} attempts", row.state, row.attempts)
}

/// Claims the one summary that is due and sends it as the worker does, with two attempts allowed, so
/// that the second failure gives it up.
async fn send_the_due_summary(api: &FakeApi, repos: &Repositories) {
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let integrations = IntegrationsConfig { webhook_url: None, user_service: None };
    let language_service = init_language_service(&integrations, Duration::from_mins(1),
        repos.chats.clone(), cache.clone(), false).await;
    let topics = TopicPolicy::new(repos.chats.clone(), cache.clone(), Duration::from_mins(1));
    let mut config = AppConfig::default();
    config.regular_shrink.broadcast.max_attempts = AttemptsCount::new(2);
    let deps = BroadcastDeps {
        bot: &api.bot,
        repos,
        language_service: &language_service,
        topics: &topics,
        cache: &cache,
        config: &config,
    };

    let claimed = repos.broadcasts.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the summary");
    let [summary] = claimed.try_into().expect("one summary is due");
    send_and_record(deps, summary).await;
}

fn sent() -> Value {
    json!({
        "ok": true,
        "result": { "message_id": 1, "date": 1675229140, "chat": { "id": CHAT_ID, "type": "group", "title": "chat" } },
    })
}
