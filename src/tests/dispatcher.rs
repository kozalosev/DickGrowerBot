use std::time::Duration;
use chrono::{DateTime, Utc};
use rust_i18n::t;
use serde_json::{json, Value};
use sqlx::{Pool, Postgres};
use teloxide::types::{Me, Update, UpdateKind};
use crate::cache::Cache;
use crate::config::{AppConfig, CacheConfig, CacheMode, IncrementorConfig, IntegrationsConfig, ThrottledBot};
use crate::domain::primitives::chat::{ChatIdKind, ChatIdPartiality, TelegramChatId, TopicId};
use crate::domain::primitives::{Limit, RateLimit, Username};
use crate::fake_telegram::{administrator, FakeApi};
use crate::handlers::BAN_DATE_FORMAT;
use crate::handlers::utils::inline_message_id_of;
use crate::repo::test::{create_user, fresh_db, repos, NAME, UID};
use crate::{help, users};
use super::*;

const BOT_ID: u64 = 1;
/// A supergroup, since only its id is carried by an inline message's.
const GROUP_ID: i64 = -1001234567890;
const FORUM_TOPIC: u32 = 3;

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
    let methods: Vec<&str> = answer.iter()
        .map(|(path, _)| path.rsplit('/').next().unwrap_or_default())
        .collect();
    assert_eq!(methods, ["EditMessageText"]);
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

/// The tree with the services a test can reach, over a fresh database and a fake Telegram.
struct TestBot {
    api: FakeApi,
    db: Pool<Postgres>,
    deps: DependencyMap,
    services: Services,
}

/// The services a test changes behind the tree's back.
struct Services {
    ban_list: BanList,
    topic_policy: TopicPolicy,
}

impl TestBot {
    async fn start(mut app_config: AppConfig) -> Self {
        app_config.incrementor = IncrementorConfig { growth_range: 1..=1, ..app_config.incrementor };
        let db = fresh_db().await;
        let api = FakeApi::answering(answer).await;
        let repos = repos(&db);
        let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
        let ttl = Duration::from_hours(1);
        let integrations = IntegrationsConfig { webhook_url: None, user_service: None };
        let language_service = users::init_language_service(&integrations, ttl, repos.chats.clone(), cache.clone(), false).await;
        let ban_list = BanList::load(repos.users.clone()).await;
        let topic_policy = TopicPolicy::new(repos.chats.clone(), cache.clone(), ttl);
        let cleanup_policy = CleanupPolicy::new(repos.chats.clone(), cache.clone(), ttl);
        let incrementor = Incrementor::new(app_config.incrementor.clone(), &repos.perk_states, handlers::perks::all(&app_config))
            .await.expect("couldn't set up the perks");
        let help_container = help::render_help_messages(help_context())
            .expect("couldn't render the help");
        let me = me();
        let self_destruction = SelfDestructionService::new(app_config.self_destruction.clone(),
                                                           repos.deletions.clone(), cleanup_policy.clone(),
                                                           cache.clone(), me.user.id, ttl);
        let services = Services { ban_list: ban_list.clone(), topic_policy: topic_policy.clone() };
        let deps = Dependencies {
            me,
            bot_names: BotNames::new(Username::new("DickGrowerBot".to_owned()).expect("a valid username"), []),
            repos,
            incrementor,
            help_container,
            battle_locker: BattleLocks::new(&cache, ttl),
            language_service,
            self_destruction,
            support_service: SupportService::new(None),
            ban_list,
            topic_policy,
            cleanup_policy,
            rate_limiter: RateLimiter::new(&cache, app_config.rate_limit),
            promo_dialogues: CachedDialogueStorage::new(&cache, "promo", ttl),
            support_dialogues: CachedDialogueStorage::new(&cache, "support", ttl),
            cache,
            app_config,
        };
        Self { api, db, deps: deps.into_map(), services }
    }

    /// Runs the update through the tree and returns the requests it made to Telegram.
    async fn send(&self, update: Update) -> Vec<(String, Value)> {
        let before = self.api.calls().len();
        let mut deps = self.deps.clone();
        deps.insert(update);
        deps.insert(self.api.bot.clone());
        let outcome = schema().dispatch(deps).await;
        assert!(outcome.is_break(), "no branch took the update");
        self.api.calls().split_off(before)
    }
}

/// What Telegram answers: a sent message comes back as one, a member is an administrator, and
/// anything else succeeds.
fn answer(method: &str, body: &Value) -> Value {
    match method {
        "SendMessage" => json!({ "ok": true, "result": {
            "message_id": 100,
            "date": Utc::now().timestamp(),
            "chat": { "id": body["chat_id"], "type": "supergroup", "title": "Test" },
            "text": body["text"],
        }}),
        "GetChatMember" => json!({ "ok": true, "result": administrator(UID.try_into().expect("a positive id"), false) }),
        _ => json!({ "ok": true, "result": true }),
    }
}

/// The texts of the messages sent.
fn texts(calls: &[(String, Value)]) -> Vec<String> {
    calls.iter()
        .filter(|(path, _)| path.ends_with("SendMessage"))
        .map(|(_, body)| body["text"].as_str().expect("a message without text").to_owned())
        .collect()
}

/// The texts of the alerts the presses were answered with.
fn alerts(calls: &[(String, Value)]) -> Vec<String> {
    calls.iter()
        .filter(|(path, body)| path.ends_with("AnswerCallbackQuery") && body["show_alert"] == true)
        .map(|(_, body)| body["text"].as_str().expect("an alert without text").to_owned())
        .collect()
}

async fn dicks(db: &Pool<Postgres>) -> i64 {
    sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM Dicks"#)
        .fetch_one(db)
        .await.expect("couldn't count the dicks")
}

#[derive(Clone, Copy)]
enum Chat {
    Private,
    Group,
    /// A topic of a forum.
    Forum,
}

fn message(chat: Chat, text: &str) -> Update {
    message_at(chat, text, Utc::now())
}

fn message_from(chat: Chat, text: &str, first_name: &str) -> Update {
    build(json!({ "message": message_json(chat, text, Utc::now(), first_name) }))
}

fn message_at(chat: Chat, text: &str, date: DateTime<Utc>) -> Update {
    build(json!({ "message": message_json(chat, text, date, NAME) }))
}

fn message_json(chat: Chat, text: &str, date: DateTime<Utc>, first_name: &str) -> Value {
    let mut message = json!({
        "message_id": 1,
        "date": date.timestamp(),
        "from": from(first_name),
        "text": text,
    });
    message["chat"] = match chat {
        Chat::Private => json!({ "id": UID, "type": "private", "first_name": first_name }),
        Chat::Group => json!({ "id": GROUP_ID, "type": "supergroup", "title": "Test", "is_forum": false }),
        Chat::Forum => json!({ "id": GROUP_ID, "type": "supergroup", "title": "Test", "is_forum": true }),
    };
    if let Chat::Forum = chat {
        message["message_thread_id"] = json!(FORUM_TOPIC);
        message["is_topic_message"] = json!(true);
    }
    message
}

fn inline_query() -> Update {
    build(json!({ "inline_query": {
        "id": "1",
        "from": from(NAME),
        "query": "",
        "offset": "",
        "chat_type": "supergroup",
    }}))
}

/// A press on a button under one of the bot's messages.
fn press(chat: Chat, data: &str) -> Update {
    let mut message = message_json(chat, "a message with buttons", Utc::now(), NAME);
    message["from"] = json!({ "id": BOT_ID, "is_bot": true, "first_name": "Bot", "username": "DickGrowerBot" });
    build(json!({ "callback_query": {
        "id": "1",
        "from": from(NAME),
        "chat_instance": "some-instance",
        "data": data,
        "message": message,
    }}))
}

fn chosen_inline_result(result_id: &str) -> Update {
    build(json!({ "chosen_inline_result": {
        "result_id": result_id,
        "from": from(NAME),
        "query": "",
        "inline_message_id": inline_message_id_of(GROUP_ID),
    }}))
}

fn from(first_name: &str) -> Value {
    json!({ "id": UID, "is_bot": false, "first_name": first_name, "username": "some_player", "language_code": "en" })
}

/// The update, read from text: from a `Value`, an update comes out as `UpdateKind::Error`.
fn build(mut update: Value) -> Update {
    update["update_id"] = json!(1);
    let update: Update = serde_json::from_str(&update.to_string()).expect("couldn't build the update");
    assert!(!matches!(update.kind, UpdateKind::Error(_)), "{:?}", update.kind);
    update
}

/// A help with every optional paragraph left out.
fn help_context() -> help::Context {
    let username = |name: &str| Username::new(name.to_owned()).expect("a valid username");
    help::Context {
        grow_min: "1".to_owned(),
        grow_max: "1".to_owned(),
        competitor_bots: String::new(),
        admin_channel_ru: username("some_channel"),
        admin_channel_en: username("some_channel"),
        admin_chat_ru: username("some_chat"),
        admin_chat_en: username("some_chat"),
        git_repo: "https://example.com/repo".to_owned(),
        support_enabled: false,
        cleanup_enabled: false,
        shrink_enabled: false,
        auction_bot: None,
        help_pussies_percentage: Default::default(),
        streak_bonus_grades: String::new(),
    }
}

fn me() -> Me {
    serde_json::from_value(json!({
        "id": BOT_ID, "is_bot": true, "first_name": "Bot", "username": "DickGrowerBot",
        "can_join_groups": true, "can_read_all_group_messages": false,
        "supports_inline_queries": true, "can_connect_to_business_account": false,
        "has_main_web_app": false
    })).expect("couldn't build the bot's own user")
}
