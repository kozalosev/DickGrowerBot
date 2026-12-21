use teloxide::types::UserId;
use crate::domain::primitives::SupportedLanguage;
use crate::handlers::language::{parse_language_arg, LanguageCallbackData, LanguageScope, LanguageSelection};
use crate::handlers::utils::callbacks::{build_callback_query, CallbackDataWithPrefix};
use crate::users::mock::UserServiceClientMock;
use crate::users::generated::{User as ServiceUser, user::Options};
use crate::users::{UserService, UserServiceClient};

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

#[tokio::test]
async fn test_set_language_registered_and_unregistered() {
    let uid = UserId(1);
    let unregistered = UserId(2);
    let mock = match UserServiceClientMock::new() {
        UserService::Connected(client) => client,
        UserService::Disabled => panic!("mock must be connected"),
    };
    mock.insert(uid, ServiceUser {
        id: 42,
        name: Some("tester".to_owned()),
        options: Some(Options::default()),
        is_premium: false,
    });

    mock.set_language(uid, "ru").await.expect("registered user should be updated");
    assert_eq!(mock.language_of(uid).as_deref(), Some("ru"));

    // An unregistered user must not be created.
    assert!(mock.set_language(unregistered, "ru").await.is_err());
    assert!(mock.get(unregistered).await.expect("get must succeed").is_none());
}
