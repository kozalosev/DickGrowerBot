use std::time::Duration;
use rust_i18n::t;
use teloxide::types::{InlineKeyboardButtonKind, UserId};
use crate::cache::Cache;
use crate::config::{CacheConfig, CacheMode, IntegrationsConfig};
use crate::domain::primitives::{LanguageCode, SupportedLanguage};
use crate::domain::primitives::chat::{ChatIdKind, ChatIdPartiality, TelegramChatId};
use crate::handlers::language::{apply_chat_language, apply_user_language, build_language_keyboard};
use crate::handlers::language::{parse_language_arg, LanguageCallbackData, LanguageScope, LanguageSelection};
use crate::handlers::utils::callbacks::{build_callback_query, CallbackDataWithPrefix};
use crate::repo::Chats;
use serde_json::{json, Value};
use crate::config::AppConfig;
use crate::repo::test::{fresh_db, OPPONENT_NAME, OPPONENT_UID, CHAT_ID, UID};
use crate::test_bot::{self, Chat, TestBot, GROUP_ID};
use crate::users::fake::FakeUserService;
use crate::users::generated::{User as ServiceUser, user::Options};
use crate::users::{init_language_service, UserService, LanguageService};

#[test]
fn test_parse_language_arg() {
    assert_eq!(parse_language_arg("ru"), Some(SupportedLanguage::RU));
    assert_eq!(parse_language_arg("RU"), Some(SupportedLanguage::RU));
    assert_eq!(parse_language_arg("uk"), Some(SupportedLanguage::RU));
    assert_eq!(parse_language_arg("en-US"), Some(SupportedLanguage::EN));
    assert_eq!(parse_language_arg("🇷🇺"), Some(SupportedLanguage::RU));
    assert_eq!(parse_language_arg("🇬🇧"), Some(SupportedLanguage::EN));
    assert_eq!(parse_language_arg("🇨🇳"), Some(SupportedLanguage::ZH));
    assert_eq!(parse_language_arg("xx"), None);
    assert_eq!(parse_language_arg(""), None);
}

#[test]
fn test_callback_data_roundtrip() {
    let uid = UserId(123456);
    let user_data = LanguageCallbackData { scope: LanguageScope::User, uid, selection: LanguageSelection::Set(SupportedLanguage::RU) };
    assert_eq!(user_data.to_data_string(), "lang:u:123456:ru");

    let parsed = LanguageCallbackData::parse(&build_callback_query("lang:u:123456:ru".to_owned()))
        .expect("user callback data must be parsed successfully");
    assert_eq!(parsed.uid, uid);
    assert_eq!(parsed.scope, LanguageScope::User);
    assert!(matches!(parsed.selection, LanguageSelection::Set(SupportedLanguage::RU)));

    let auto_data = LanguageCallbackData { scope: LanguageScope::Chat, uid, selection: LanguageSelection::Auto };
    assert_eq!(auto_data.to_data_string(), "lang:c:123456:auto");

    let parsed = LanguageCallbackData::parse(&build_callback_query("lang:c:123456:auto".to_owned()))
        .expect("chat callback data must be parsed successfully");
    assert_eq!(parsed.scope, LanguageScope::Chat);
    assert!(matches!(parsed.selection, LanguageSelection::Auto));
}

/// A chat's language answers in itself and is what the chat sees from then on; clearing it answers
/// in the language the caller saw.
#[tokio::test]
async fn a_chat_language_is_set_and_cleared() {
    let db = fresh_db().await;
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let integrations = IntegrationsConfig { webhook_url: None, user_service: None };
    let service = init_language_service(&integrations, Duration::from_mins(1),
        Chats::new(db.clone(), Default::default()), cache, false).await;
    let chat = ChatIdPartiality::Specific(ChatIdKind::ID(TelegramChatId::new(CHAT_ID)));
    let english = LanguageCode::default();

    let text = apply_chat_language(&service, &chat, Some(SupportedLanguage::RU), &english)
        .await.expect("couldn't set the language");
    assert_eq!(text, t!("commands.language.chat.success", locale = "ru"));
    assert_eq!(service.chat_language(&chat.kind()).await, Some(SupportedLanguage::RU));

    let text = apply_chat_language(&service, &chat, None, &english)
        .await.expect("couldn't clear the language");
    assert_eq!(text, t!("commands.language.chat.reset", locale = "en"));
    assert_eq!(service.chat_language(&chat.kind()).await, None);
}

/// A press under the picker in a group sets the language of that group.
#[tokio::test]
async fn the_picker_sets_the_language_of_the_group_it_is_in() {
    let bot = TestBot::start(Default::default()).await;

    let answer = bot.send(test_bot::press(Chat::Group, &format!("lang:c:{UID}:ru"))).await;
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);
    let success = t!("commands.language.chat.success", locale = "ru");
    assert_eq!(answer[0].1["text"], success.as_ref());
    let stored = sqlx::query_scalar!("SELECT settings->>'language' FROM Chats WHERE chat_id = $1", GROUP_ID)
        .fetch_one(&bot.db)
        .await.expect("the chat wasn't stored");
    assert_eq!(stored.as_deref(), Some("ru"));
}

/// The command, under either name, sets the group's language from its argument and refuses one it
/// doesn't know; in a private chat it needs the user-service.
#[tokio::test]
async fn the_command_sets_the_language_its_argument_names() {
    let bot = TestBot::start(Default::default()).await;

    let answer = bot.send(test_bot::message(Chat::Group, "/lang ru")).await;
    assert_eq!(test_bot::texts(&answer), [t!("commands.language.chat.success", locale = "ru").to_string()]);
    let stored = sqlx::query_scalar!("SELECT settings->>'language' FROM Chats WHERE chat_id = $1", GROUP_ID)
        .fetch_one(&bot.db)
        .await.expect("the chat wasn't stored");
    assert_eq!(stored.as_deref(), Some("ru"));

    let answer = bot.send(test_bot::message(Chat::Group, "/language klingon")).await;
    let unsupported = t!("commands.language.errors.unsupported", locale = "ru");
    assert_eq!(test_bot::texts(&answer), [unsupported.to_string()]);

    let answer = bot.send(test_bot::message(Chat::Private, "/language it")).await;
    let unavailable = t!("commands.language.errors.unavailable", locale = "en");
    assert_eq!(test_bot::texts(&answer), [unavailable.to_string()]);
}

/// Only a user the user-service knows gets a personal language, and the answer is in it.
#[tokio::test]
async fn a_personal_language_is_only_for_a_registered_user() {
    let tester = ServiceUser {
        id: 42, name: Some("tester".to_owned()), options: Some(Options::default()), is_premium: false,
    };
    let (service, client) = FakeUserService::start([(1, tester)]).await;
    let db = fresh_db().await;
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let languages = LanguageService::with_user_service(UserService::Connected(client), Chats::new(db, Default::default()), cache);
    let english = LanguageCode::default();

    let text = apply_user_language(&languages, UserId(1), SupportedLanguage::IT, &english)
        .await.expect("couldn't set the language");
    assert_eq!(text, t!("commands.language.success", locale = "it"));
    assert_eq!(service.language_of(1).as_deref(), Some("it"));
    let text = apply_user_language(&languages, UserId(2), SupportedLanguage::IT, &english)
        .await.expect("couldn't answer an unknown user");
    assert_eq!(text, t!("commands.language.not_registered", locale = "en"));
}

/// In a private chat the command offers a picker, sets the language its argument names and refuses
/// one it doesn't know.
#[tokio::test]
async fn the_command_in_private_sets_the_callers_own_language() {
    let tester = ServiceUser { id: 42, name: None, options: Some(Options::default()), is_premium: false };
    let player: u64 = UID.try_into().expect("a positive id");
    let (service, client) = FakeUserService::start([(player, tester)]).await;
    let bot = TestBot::with_user_service(AppConfig::default(), UserService::Connected(client)).await;

    let answer = bot.send(test_bot::message(Chat::Private, "/language")).await;
    assert_eq!(test_bot::texts(&answer), [t!("commands.language.prompt", locale = "en").to_string()]);
    let button = &answer[0].1["reply_markup"]["inline_keyboard"][0][0]["callback_data"];
    assert!(button.as_str().is_some_and(|data| data.starts_with(&format!("lang:u:{UID}:"))), "{button}");

    let answer = bot.send(test_bot::message(Chat::Private, "/language klingon")).await;
    assert_eq!(test_bot::texts(&answer), [t!("commands.language.errors.unsupported", locale = "en").to_string()]);
    assert_eq!(service.language_of(player), None);

    let answer = bot.send(test_bot::message(Chat::Private, "/language it")).await;
    assert_eq!(test_bot::texts(&answer), [t!("commands.language.success", locale = "it").to_string()]);
    assert_eq!(service.language_of(player).as_deref(), Some("it"));
}

/// In a group only an administrator gets the picker; a press on someone else's picker changes
/// nothing, and a personal button left from before the user-service went off says it is off.
#[tokio::test]
async fn a_picker_is_for_its_owner_and_the_group_one_for_admins() {
    let bot = TestBot::start(AppConfig::default()).await;
    let answer = bot.send(test_bot::message(Chat::Group, "/language")).await;
    assert_eq!(test_bot::texts(&answer), [t!("commands.language.chat.prompt", locale = "en").to_string()]);

    let stranger = test_bot::other_user(OPPONENT_UID, OPPONENT_NAME);
    let answer = bot.send(test_bot::press_by(Chat::Group, 1, &format!("lang:c:{UID}:ru"), stranger)).await;
    assert_eq!(test_bot::alerts(&answer), [t!("inline.callback.errors.another_user", locale = "en").to_string()]);
    let stored = sqlx::query_scalar!("SELECT settings->>'language' FROM Chats WHERE chat_id = $1", GROUP_ID)
        .fetch_optional(&bot.db)
        .await.expect("couldn't read the chat");
    assert_eq!(stored.flatten(), None, "another member set the language");

    let answer = bot.send(test_bot::press(Chat::Private, &format!("lang:u:{UID}:it"))).await;
    let (_, edit) = answer.iter()
        .find(|(path, _)| path.ends_with("EditMessageText"))
        .expect("the picker wasn't edited");
    assert_eq!(edit["text"], t!("commands.language.errors.unavailable", locale = "en").as_ref());

    let no_admins = |method: &str, body: &Value| match method {
        "GetChatAdministrators" => json!({ "ok": true, "result": [] }),
        _ => test_bot::default_answer(method, body),
    };
    let bot = TestBot::answering(AppConfig::default(), no_admins).await;
    let answer = bot.send(test_bot::message(Chat::Group, "/language ru")).await;
    assert_eq!(test_bot::texts(&answer), [t!("commands.language.errors.admins_only", locale = "en").to_string()]);
}

/// Every supported language is a button of the caller's; only the chat's picker can hand the choice
/// back to each user.
#[test]
fn only_the_chat_picker_offers_auto() {
    let english = LanguageCode::default();
    for (scope, auto) in [(LanguageScope::User, false), (LanguageScope::Chat, true)] {
        let selections: Vec<String> = build_language_keyboard(scope, UserId(7), &english)
            .inline_keyboard.into_iter()
            .flatten()
            .map(|button| match button.kind {
                InlineKeyboardButtonKind::CallbackData(data) => data,
                kind => panic!("not a callback button: {kind:?}"),
            })
            .map(|data| {
                let parsed = LanguageCallbackData::from_data_string(&data).expect("couldn't parse the button");
                assert!(parsed.scope == scope && parsed.uid == UserId(7), "{data}");
                parsed.selection.to_string()
            })
            .collect();
        assert_eq!(selections.len(), SupportedLanguage::ALL.len() + usize::from(auto), "{scope:?}");
        assert_eq!(selections.contains(&"auto".to_owned()), auto, "{scope:?}");
    }
}
