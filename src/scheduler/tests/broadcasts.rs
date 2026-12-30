use std::time::Duration;
use chrono::NaiveDate;
use serde_json::{json, Value};
use sqlx::{Pool, Postgres};
use teloxide::Bot;
use teloxide::types::Seconds;
use crate::config::{CacheConfig, CacheMode, ThrottleConfig, ThrottledBot};
use crate::domain::primitives::{AttemptsCount, Limit, RateLimit, SupportedLanguage};
use crate::domain::primitives::chat::{ChatIdPartiality, InternalChatId, TelegramChatId, TopicId};
use crate::fake_telegram::FakeApi;
use crate::repo::test::{create_chat, far_future, fresh_db, repos, seed_aged_dick, user_id, CHAT_ID};
use crate::users::{LanguageService, UserService};
use crate::users::fake::{self, FakeUserService};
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
        let request = api.body_of("SendMessage").expect("the summary wasn't sent");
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

/// One run sends every summary that is due.
#[tokio::test]
async fn a_run_sends_every_due_summary() {
    let db = fresh_db().await;
    let repos = repos(&db);
    let mut rows = vec![];
    for telegram_id in [CHAT_ID, CHAT_ID - 1] {
        let internal_id = create_chat(&db, telegram_id).await;
        rows.push(queue(&db, internal_id, 0).await);
    }
    let api = FakeApi::start(|_| sent()).await;
    let worker = Worker::new(&repos, UserService::Disabled, config()).await;

    worker.run(&api.bot, &repos).await;
    for row in rows {
        assert_eq!(state_of(&db, row).await, "sent, 0 attempts");
    }
    assert_eq!(api.methods(), ["SendMessage", "SendMessage"]);
}

/// The language an earlier attempt chose wins. Otherwise the chat's own language decides, then what
/// its players speak, then English.
#[tokio::test]
async fn a_summary_speaks_the_language_chosen_for_it() {
    let db = fresh_db().await;
    let repos = repos(&db);
    let chats = [CHAT_ID, CHAT_ID - 1, CHAT_ID - 2, CHAT_ID - 3];
    let (mut internal_ids, mut rows) = (vec![], vec![]);
    for telegram_id in chats {
        let internal_id = create_chat(&db, telegram_id).await;
        internal_ids.push(internal_id);
        rows.push(queue(&db, internal_id, 0).await);
    }
    for telegram_id in &chats[..2] {
        let chat = ChatIdPartiality::Specific(TelegramChatId::new(*telegram_id).into());
        repos.chats.set_chat_language(&chat, Some(SupportedLanguage::RU))
            .await.expect("couldn't set the chat language");
    }
    sqlx::query!("UPDATE Scheduled_Shrink_Broadcasts SET lang_code = 'it' WHERE id = $1", rows[1])
        .execute(&db).await.expect("couldn't store an earlier language");
    let tallied_chat = internal_ids[2];
    for uid in [101, 102, 103] {
        repos.users.create_or_update(user_id(uid), "player", None)
            .await.expect("couldn't create a player");
        seed_aged_dick(&db, tallied_chat, uid, uid, 0).await;
    }
    let (_, client) = FakeUserService::start([
        (101, fake::user(1, Some("fa"))), (102, fake::user(2, Some("fa"))), (103, fake::user(3, Some("it"))),
    ]).await;
    let api = FakeApi::start(|_| sent()).await;
    let mut config = config();
    config.features.most_popular_language_enabled = true;
    let worker = Worker::new(&repos, UserService::Connected(client), config).await;

    worker.run(&api.bot, &repos).await;

    let mut languages = vec![];
    for row in rows {
        languages.push(language_of(&db, row).await);
    }
    assert_eq!(languages, ["ru", "it", "fa", "en"]);
}

/// Telegram out of reach costs the summary no attempt, while a send that hangs is one more failure.
#[tokio::test]
async fn an_unreachable_telegram_is_waited_out_and_a_hang_retried() {
    let db = fresh_db().await;
    let repos = repos(&db);
    let offline = create_chat(&db, CHAT_ID).await;
    let row = queue(&db, offline, 0).await;
    let direct = reqwest::Client::builder().no_proxy().build().expect("couldn't build a client");
    let nowhere = Bot::with_client("123:token", direct)
        .set_api_url("http://127.0.0.1:1/".parse().expect("a valid url"));
    let worker = Worker::new(&repos, UserService::Disabled, config()).await;

    worker.run(&ThrottleConfig::from_env().wrap(nowhere), &repos).await;
    assert_eq!(state_of(&db, row).await, "pending, 0 attempts");

    let hanging = create_chat(&db, CHAT_ID - 1).await;
    let row = queue(&db, hanging, 0).await;
    let api = FakeApi::start(|_| sent()).await;
    let mut config = config();
    config.regular_shrink.broadcast.send_timeout = Duration::ZERO;
    let worker = Worker::new(&repos, UserService::Disabled, config).await;

    worker.run(&api.bot, &repos).await;
    assert_eq!(state_of(&db, row).await, "pending, 1 attempts");
}

/// The pace holds from one run to the next: a new run gets no fresh burst.
#[tokio::test]
async fn a_summary_over_the_rate_waits_for_its_turn_in_the_next_run() {
    let db = fresh_db().await;
    let repos = repos(&db);
    let api = FakeApi::start(|_| sent()).await;
    let worker = Worker::new(&repos, UserService::Disabled, config()).await.paced(1);
    let started = std::time::Instant::now();

    for telegram_id in [CHAT_ID, CHAT_ID - 1] {
        let internal_id = create_chat(&db, telegram_id).await;
        let row = queue(&db, internal_id, 0).await;
        worker.run(&api.bot, &repos).await;
        assert_eq!(state_of(&db, row).await, "sent, 0 attempts");
    }
    assert!(started.elapsed() >= Duration::from_secs(1));
}

/// Waiting for a turn isn't a send that hangs, however long it takes.
#[tokio::test]
async fn a_wait_longer_than_the_send_timeout_spends_no_attempt() {
    let db = fresh_db().await;
    let repos = repos(&db);
    let internal_id = create_chat(&db, CHAT_ID).await;
    let row = queue(&db, internal_id, 0).await;
    let api = FakeApi::start(|_| sent()).await;
    let mut config = config();
    config.regular_shrink.broadcast.send_timeout = Duration::from_millis(500);
    let worker = Worker::new(&repos, UserService::Disabled, config).await.paced(1);
    worker.pacer.ready().await;

    worker.run(&api.bot, &repos).await;
    assert_eq!(state_of(&db, row).await, "sent, 0 attempts");
}

/// At one summary a second, a batch of 200 outlasts a lease of a second.
#[tokio::test]
async fn a_batch_is_leased_for_as_long_as_its_pace_takes() {
    let db = fresh_db().await;
    let repos = repos(&db);
    let internal_id = create_chat(&db, CHAT_ID).await;
    let row = queue(&db, internal_id, 0).await;
    let api = FakeApi::start(|_| sent()).await;
    let mut config = config();
    config.regular_shrink.broadcast.lease = Duration::from_secs(1);
    let worker = Worker::new(&repos, UserService::Disabled, config).await.paced(1);

    worker.run(&api.bot, &repos).await;

    let leased_long_enough = sqlx::query_scalar!(
        r#"SELECT fire_after > now() + interval '200 seconds' AS "leased!" FROM Scheduled_Shrink_Broadcasts WHERE id = $1"#,
        row)
        .fetch_one(&db).await.expect("couldn't read the lease");
    assert!(leased_long_enough);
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

/// The language the row stored for its summary.
async fn language_of(db: &Pool<Postgres>, id: i64) -> String {
    sqlx::query_scalar!(
        r#"SELECT lang_code::text AS "lang!" FROM Scheduled_Shrink_Broadcasts WHERE id = $1"#,
        id)
        .fetch_one(db).await.expect("couldn't read the summary")
}

/// Claims the one summary that is due and sends it as the worker does.
async fn send_the_due_summary(api: &FakeApi, repos: &Repositories) {
    let worker = Worker::new(repos, UserService::Disabled, config()).await;
    let claimed = repos.broadcasts.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the summary");
    let [summary] = claimed.try_into().expect("one summary is due");
    send_and_record(worker.deps(&api.bot, repos), summary).await;
}

/// Two attempts allowed, so that the second failure gives a summary up.
fn config() -> AppConfig {
    let mut config = AppConfig::default();
    config.regular_shrink.broadcast.max_attempts = AttemptsCount::new(2);
    config
}

/// Owns what `BroadcastDeps` borrows, so a test can build them once and hand them out.
struct Worker {
    cache: Cache,
    language_service: LanguageService,
    topics: TopicPolicy,
    config: AppConfig,
    pacer: Pacer,
}

impl Worker {
    async fn new(repos: &Repositories, users: UserService, config: AppConfig) -> Self {
        let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
        let language_service = LanguageService::with_user_service(users, repos.chats.clone(), cache.clone());
        let topics = TopicPolicy::new(repos.chats.clone(), cache.clone(), Duration::from_mins(1));
        Self { cache, language_service, topics, config, pacer: Pacer::new(RateLimit::new(0)) }
    }

    /// The same worker, held to `per_sec` summaries a second.
    fn paced(self, per_sec: u32) -> Self {
        Self { pacer: Pacer::new(RateLimit::new(per_sec)), ..self }
    }

    /// One tick of the worker.
    async fn run(&self, bot: &ThrottledBot, repos: &Repositories) {
        run_pending_broadcasts(self.deps(bot, repos))
            .await.expect("the run failed");
    }

    fn deps<'a>(&'a self, bot: &'a ThrottledBot, repos: &'a Repositories) -> BroadcastDeps<'a> {
        BroadcastDeps {
            bot,
            pacer: &self.pacer,
            repos,
            language_service: &self.language_service,
            topics: &self.topics,
            cache: &self.cache,
            config: &self.config,
        }
    }
}

fn sent() -> Value {
    json!({
        "ok": true,
        "result": { "message_id": 1, "date": 1675229140, "chat": { "id": CHAT_ID, "type": "group", "title": "chat" } },
    })
}
