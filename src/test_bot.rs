//! The whole bot over a fresh database and a fake Telegram: the dispatcher's tree, every service
//! it is handed, and the updates to send through it.

use std::time::Duration;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::{Pool, Postgres};
use teloxide::dptree::di::DependencyMap;
use teloxide::types::{Me, Update, UpdateKind};
use crate::bans::BanList;
use crate::cache::Cache;
use crate::cleanup::CleanupPolicy;
use crate::config::{AppConfig, CacheConfig, CacheMode, IncrementorConfig};
use crate::dialogue::CachedDialogueStorage;
use crate::dispatcher::{schema, Dependencies};
use crate::domain::objects::BotNames;
use crate::domain::primitives::Username;
use crate::fake_telegram::{administrator, FakeApi};
use crate::handlers;
use crate::handlers::SupportService;
use crate::handlers::utils::{inline_message_id_of, Incrementor, SelfDestructionService};
use crate::handlers::utils::locks::BattleLocks;
use crate::rate_limit::RateLimiter;
use crate::repo::Repositories;
use crate::repo::test::{fresh_db, NAME, UID};
use crate::topics::TopicPolicy;
use crate::users::{LanguageService, UserService};
use crate::help;

pub const BOT_ID: u64 = 1;
/// A supergroup, since only its id is carried by an inline message's.
pub const GROUP_ID: i64 = -1001234567890;
pub const FORUM_TOPIC: u32 = 3;
/// A basic group, which Telegram never encodes in an inline message's id.
pub const LEGACY_GROUP_ID: i64 = -4012345678;
/// The group's `chat_instance`. Telegram sends a number in a string, and the queries count on that.
pub const CHAT_INSTANCE: &str = "-8945423457368521934";

/// The tree with the services a test can reach, over a fresh database and a fake Telegram. A growth
/// is always 1 cm, whatever the config says, so a test knows every length.
pub struct TestBot {
    pub api: FakeApi,
    pub db: Pool<Postgres>,
    pub deps: DependencyMap,
    pub services: Services,
}

/// The services a test changes behind the tree's back.
pub struct Services {
    pub ban_list: BanList,
    pub topic_policy: TopicPolicy,
}

impl TestBot {
    pub async fn start(app_config: AppConfig) -> Self {
        Self::answering(app_config, default_answer).await
    }

    /// The bot, with Telegram answering as `telegram` says. [`default_answer`] is the usual one, to fall
    /// back on.
    pub async fn answering(
        app_config: AppConfig,
        telegram: impl Fn(&str, &Value) -> Value + Clone + Send + Sync + 'static,
    ) -> Self {
        Self::build(app_config, telegram, UserService::Disabled).await
    }

    /// The bot, connected to `users`.
    pub async fn with_user_service(app_config: AppConfig, users: UserService) -> Self {
        Self::build(app_config, default_answer, users).await
    }

    async fn build(
        mut app_config: AppConfig,
        telegram: impl Fn(&str, &Value) -> Value + Clone + Send + Sync + 'static,
        users: UserService,
    ) -> Self {
        app_config.incrementor = IncrementorConfig { growth_range: 1..=1, ..app_config.incrementor };
        let db = fresh_db().await;
        let api = FakeApi::answering(telegram).await;
        let repos = Repositories::new(&db, &app_config, Default::default());
        let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
        let ttl = Duration::from_hours(1);
        let language_service = LanguageService::with_user_service(users, repos.chats.clone(), cache.clone());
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
            support_service: SupportService::new(app_config.support_chat_id),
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
    pub async fn send(&self, update: Update) -> Vec<(String, Value)> {
        let (taken, calls) = self.dispatch(update).await;
        assert!(taken, "no branch took the update");
        calls
    }

    /// Runs an update that no branch takes, which the dispatcher's default handler then drops, and
    /// returns the requests it made on the way.
    pub async fn send_untaken(&self, update: Update) -> Vec<(String, Value)> {
        let (taken, calls) = self.dispatch(update).await;
        assert!(!taken, "a branch took the update");
        calls
    }

    async fn dispatch(&self, update: Update) -> (bool, Vec<(String, Value)>) {
        let before = self.api.calls().len();
        let mut deps = self.deps.clone();
        deps.insert(update);
        deps.insert(self.api.bot.clone());
        let taken = schema().dispatch(deps).await.is_break();
        (taken, self.api.calls().split_off(before))
    }
}

/// What Telegram answers: a sent, copied or edited message comes back as one, the player and the
/// bot are the chat's administrators, and anything else succeeds.
pub fn default_answer(method: &str, body: &Value) -> Value {
    match method {
        "SendMessage" => sent_message(100, body),
        // an inline message's edit comes back as `true`
        "EditMessageText" | "EditMessageReplyMarkup" if body.get("chat_id").is_some() =>
            sent_message(body["message_id"].clone(), body),
        "CopyMessage" => json!({ "ok": true, "result": { "message_id": 101 } }),
        "GetChatAdministrators" => json!({ "ok": true, "result": [
            administrator(UID.try_into().expect("a positive id"), false),
            administrator(BOT_ID, true),
        ]}),
        "GetChatMember" => json!({ "ok": true, "result": administrator(UID.try_into().expect("a positive id"), false) }),
        _ => json!({ "ok": true, "result": true }),
    }
}

/// [`default_answer`], in a chat with no administrators.
pub fn without_admins(method: &str, body: &Value) -> Value {
    match method {
        "GetChatAdministrators" => json!({ "ok": true, "result": [] }),
        _ => default_answer(method, body),
    }
}

/// The methods called, in order.
pub fn methods(calls: &[(String, Value)]) -> Vec<&str> {
    calls.iter()
        .map(|(path, _)| path.rsplit('/').next().unwrap_or_default())
        .collect()
}

/// The texts of the messages sent.
pub fn texts(calls: &[(String, Value)]) -> Vec<String> {
    calls.iter()
        .filter(|(path, _)| path.ends_with("SendMessage"))
        .map(|(_, body)| body["text"].as_str().expect("a message without text").to_owned())
        .collect()
}

/// The body of the first call to `method`.
pub fn body_of<'a>(calls: &'a [(String, Value)], method: &str) -> Option<&'a Value> {
    calls.iter()
        .find(|(path, _)| path.rsplit('/').next() == Some(method))
        .map(|(_, body)| body)
}

/// The text of the first edit.
pub fn edited_text(calls: &[(String, Value)]) -> String {
    let body = body_of(calls, "EditMessageText")
        .expect("nothing was edited");
    body["text"].as_str().expect("an edit without text").to_owned()
}

/// The texts of the alerts the presses were answered with.
pub fn alerts(calls: &[(String, Value)]) -> Vec<String> {
    calls.iter()
        .filter(|(path, body)| path.ends_with("AnswerCallbackQuery") && body["show_alert"] == true)
        .map(|(_, body)| body["text"].as_str().expect("an alert without text").to_owned())
        .collect()
}

#[derive(Clone, Copy)]
pub enum Chat {
    Private,
    Group,
    /// A topic of a forum.
    Forum,
    LegacyGroup,
}

pub fn message(chat: Chat, text: &str) -> Update {
    message_at(chat, text, Utc::now())
}

pub fn message_from(chat: Chat, text: &str, first_name: &str) -> Update {
    update(json!({ "message": message_json(chat, text, Utc::now(), first_name) }))
}

pub fn message_at(chat: Chat, text: &str, date: DateTime<Utc>) -> Update {
    update(json!({ "message": message_json(chat, text, date, NAME) }))
}

pub fn message_json(chat: Chat, text: &str, date: DateTime<Utc>, first_name: &str) -> Value {
    let mut message = json!({
        "message_id": 1,
        "date": date.timestamp(),
        "from": sender(first_name),
        "text": text,
    });
    message["chat"] = match chat {
        Chat::Private => json!({ "id": UID, "type": "private", "first_name": first_name }),
        Chat::Group => json!({ "id": GROUP_ID, "type": "supergroup", "title": "Test", "is_forum": false }),
        Chat::Forum => json!({ "id": GROUP_ID, "type": "supergroup", "title": "Test", "is_forum": true }),
        Chat::LegacyGroup => json!({ "id": LEGACY_GROUP_ID, "type": "group", "title": "Test" }),
    };
    if let Chat::Forum = chat {
        message["message_thread_id"] = json!(FORUM_TOPIC);
        message["is_topic_message"] = json!(true);
    }
    message
}

/// A reply by `user` to `replied`.
pub fn reply_to(chat: Chat, text: &str, replied: Value, user: Value) -> Update {
    let mut message = message_json(chat, text, Utc::now(), NAME);
    message["from"] = user;
    message["reply_to_message"] = replied;
    update(json!({ "message": message }))
}

/// The bot's message `message_id`, with a button carrying `button_data` if there is any.
pub fn bot_message_json(chat: Chat, message_id: i32, button_data: Option<&str>) -> Value {
    let mut message = message_json(chat, "a message of the bot", Utc::now(), NAME);
    message["message_id"] = json!(message_id);
    message["from"] = json!({ "id": BOT_ID, "is_bot": true, "first_name": "Bot", "username": "DickGrowerBot" });
    if let Some(data) = button_data {
        message["reply_markup"] = json!({ "inline_keyboard": [[{ "text": "a button", "callback_data": data }]] });
    }
    message
}

pub fn inline_query() -> Update {
    inline_query_for("")
}

pub fn inline_query_for(query: &str) -> Update {
    update(json!({ "inline_query": {
        "id": "1",
        "from": sender(NAME),
        "query": query,
        "offset": "",
        "chat_type": "supergroup",
    }}))
}

/// A press on a button under one of the bot's messages.
pub fn press(chat: Chat, data: &str) -> Update {
    press_by(chat, 1, data, sender(NAME))
}

/// A press by `user` on a button under the bot's message `message_id`.
pub fn press_by(chat: Chat, message_id: i32, data: &str, user: Value) -> Update {
    let mut message = message_json(chat, "a message with buttons", Utc::now(), NAME);
    message["message_id"] = json!(message_id);
    message["from"] = json!({ "id": BOT_ID, "is_bot": true, "first_name": "Bot", "username": "DickGrowerBot" });
    update(json!({ "callback_query": {
        "id": "1",
        "from": user,
        "chat_instance": CHAT_INSTANCE,
        "data": data,
        "message": message,
    }}))
}

/// A press on a button under a message the bot posted through inline mode, in the group.
pub fn inline_press(data: &str) -> Update {
    update(json!({ "callback_query": {
        "id": "1",
        "from": sender(NAME),
        "chat_instance": CHAT_INSTANCE,
        "data": data,
        "inline_message_id": inline_message_id_of(GROUP_ID),
    }}))
}

pub fn chosen_inline_result(result_id: &str) -> Update {
    chosen_inline_result_for(result_id, "")
}

/// The result posted to the group, out of the answer to `query`.
pub fn chosen_inline_result_for(result_id: &str, query: &str) -> Update {
    update(json!({ "chosen_inline_result": {
        "result_id": result_id,
        "from": sender(NAME),
        "query": query,
        "inline_message_id": inline_message_id_of(GROUP_ID),
    }}))
}

/// The player who sends every update, `UID` as `@test_player`.
pub fn sender(first_name: &str) -> Value {
    json!({ "id": UID, "is_bot": false, "first_name": first_name, "username": "test_player", "language_code": "en" })
}

/// Another player, without a username.
pub fn other_user(uid: i64, first_name: &str) -> Value {
    json!({ "id": uid, "is_bot": false, "first_name": first_name, "language_code": "en" })
}

/// The update, read from text: from a `Value`, an update comes out as `UpdateKind::Error`.
pub fn update(mut update: Value) -> Update {
    update["update_id"] = json!(1);
    let update: Update = serde_json::from_str(&update.to_string()).expect("couldn't build the update");
    assert!(!matches!(update.kind, UpdateKind::Error(_)), "{:?}", update.kind);
    update
}

/// The bot's own user.
pub fn me() -> Me {
    serde_json::from_value(json!({
        "id": BOT_ID, "is_bot": true, "first_name": "Bot", "username": "DickGrowerBot",
        "can_join_groups": true, "can_read_all_group_messages": false,
        "supports_inline_queries": true, "can_connect_to_business_account": false,
        "has_main_web_app": false
    })).expect("couldn't build the bot's own user")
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

fn sent_message(message_id: impl Into<Value>, body: &Value) -> Value {
    json!({ "ok": true, "result": {
        "message_id": message_id.into(),
        "date": Utc::now().timestamp(),
        "chat": { "id": body["chat_id"], "type": "supergroup", "title": "Test" },
        "text": body["text"],
    }})
}
