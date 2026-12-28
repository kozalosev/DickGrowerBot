use std::sync::Mutex;
use std::time::Duration;
use sqlx::{Pool, Postgres};
use tonic::Code;
use teloxide::types::{Chat, ChatId, ChatKind, ChatPublic, ChosenInlineResult, InaccessibleMessage,
    MaybeInaccessibleMessage, MessageId, PublicChatKind, PublicChatSupergroup, Update, UpdateId,
    UpdateKind, User, UserId};
use crate::domain::primitives::{LanguageCode, SupportedLanguage};
use crate::config::{CacheConfig, CacheMode, FeatureToggles};
use crate::domain::primitives::chat::{ChatIdFull, ChatIdKind, ChatIdSource, TelegramChatId, TelegramChatInstanceId};
use crate::handlers::utils::callbacks::build_callback_query;
use crate::handlers::utils::inline_message_id_of;
use crate::repo::Chats;
use crate::repo::test::fresh_db;
use crate::users::generated::{User as ServiceUser, user::Options};
use crate::users::fake::FakeUserService;
use super::{decode_user, encode_user, inline_chat_candidates, most_popular_language,
    resolve_language_for, Cache, ChatLanguageKey, LanguageService, UserService};

/// A player the fake service knows, by the Telegram id, and the service's own id for them.
const PLAYER: u64 = 42;
const INTERNAL_ID: i64 = 7;
/// Somebody the service has never seen.
const STRANGER: u64 = 43;

#[test]
fn most_popular_language_picks_the_mode() {
    let codes = [
        LanguageCode::new("ru".to_owned()),
        LanguageCode::new("ru-RU".to_owned()),
        LanguageCode::new("it".to_owned()),
        LanguageCode::new("xx".to_owned()),    // not a supported language — ignored
    ];
    let lang = most_popular_language(codes.iter());
    assert_eq!(lang, Some(SupportedLanguage::RU));
}

#[test]
fn most_popular_language_none_when_nothing_supported() {
    let codes = [LanguageCode::new("xx".to_owned())];
    assert_eq!(most_popular_language(codes.iter()), None);
    assert_eq!(most_popular_language([].iter()), None);
}

/// The tag is the whole point of the format: a user with nothing but defaults encodes to no
/// bytes at all, and without it that user would read back as one the service doesn't have.
#[test]
fn a_user_survives_the_cache_whatever_is_in_it() {
    let cases = [
        Some(service_user(100, Some("ru"))),
        Some(ServiceUser { id: 0, name: None, options: None, is_premium: false }),
        None,
    ];
    for user in cases {
        let encoded = encode_user(user.clone());
        let decoded = decode_user(&encoded).expect("a value written here must read back");
        assert_eq!(decoded, user);
    }
}

#[test]
fn anything_else_is_not_a_user() {
    assert!(decode_user(&[]).is_err());
    assert!(decode_user(&[42]).is_err());
}

/// The service is asked about a user once; afterwards the user, or the absence of one, comes from
/// the cache.
#[tokio::test]
async fn a_user_is_asked_for_once_whether_known_or_not() {
    let (service, client) = FakeUserService::start([(PLAYER, service_user(INTERNAL_ID, Some("ru")))]).await;

    for _ in 0..2 {
        let user = client.get(UserId(PLAYER)).await.expect("couldn't get the user");
        assert_eq!(user, Some(service_user(INTERNAL_ID, Some("ru"))));
        let nobody = client.get(UserId(STRANGER)).await.expect("couldn't get the stranger");
        assert_eq!(nobody, None);
    }
    assert_eq!(service.gets(), 2);
}

/// A new language is set on the user's internal id, known from the cache, and the next read asks
/// the service again, since the cached user is out of date.
#[tokio::test]
async fn a_new_language_reaches_the_service_and_is_read_back() {
    let (service, client) = FakeUserService::start([(PLAYER, service_user(INTERNAL_ID, Some("ru")))]).await;
    client.get(UserId(PLAYER)).await.expect("couldn't get the user");

    client.set_language(UserId(PLAYER), "it").await.expect("couldn't set the language");
    assert_eq!(service.language_of(PLAYER), Some("it".to_owned()));
    let user = client.get(UserId(PLAYER)).await.expect("couldn't get the user");
    assert_eq!(user, Some(service_user(INTERNAL_ID, Some("it"))));
    assert_eq!(service.gets(), 2);

    let refused = client.set_language(UserId(STRANGER), "it").await
        .expect_err("an unknown user got a language");
    assert_eq!(refused.code(), Code::NotFound);
    assert_eq!(service.language_of(STRANGER), None, "the stranger was registered");
}

/// The batch answers only for the users who have a language, and its masked users, whose internal
/// id reads as 0, don't stand in for the real ones afterward.
#[tokio::test]
async fn get_user_languages_returns_only_users_with_a_language() {
    let (service, client) = FakeUserService::start([
        (1, service_user(11, Some("ru"))),
        (2, service_user(12, Some("it"))),
        (3, service_user(13, None)),
    ]).await;

    let found = client.get_user_languages(&[UserId(1), UserId(2), UserId(3), UserId(4)]).await
        .expect("get_user_languages must succeed");
    let mut found: Vec<_> = found.into_iter()
        .map(|(uid, code)| (uid.0, code.to_string()))
        .collect();
    found.sort();
    assert_eq!(found, [(1, "ru".to_owned()), (2, "it".to_owned())]);

    client.set_language(UserId(1), "en").await.expect("couldn't set the language");
    assert_eq!(service.language_of(1), Some("en".to_owned()));
}

#[test]
fn inline_candidates_try_the_decoded_chat_id_first() {
    let chat_id = -1001100294568i64;
    let update = inline_callback_update(Some(inline_message_id_of(chat_id)), "-987654321");
    let candidates = inline_chat_candidates(&update, true);
    assert_eq!(candidates, vec![
        ChatIdKind::ID(TelegramChatId::new(chat_id)),
        ChatIdKind::Instance(TelegramChatInstanceId::new("-987654321".to_owned())),
    ]);
}

#[test]
fn inline_candidates_fall_back_to_the_chat_instance() {
    let chat_id = -1001100294568i64;
    let instance = ChatIdKind::Instance(TelegramChatInstanceId::new("-987654321".to_owned()));

    // Merging off: the id encoded in the inline_message_id must not be used at all.
    let update = inline_callback_update(Some(inline_message_id_of(chat_id)), "-987654321");
    assert_eq!(inline_chat_candidates(&update, false), vec![instance.clone()]);

    // A legacy group's inline_message_id encodes no chat, and there may be none at all.
    let undecodable = inline_callback_update(Some("not-an-inline-message-id".to_owned()), "-987654321");
    assert_eq!(inline_chat_candidates(&undecodable, true), vec![instance.clone()]);
    let no_id = inline_callback_update(None, "-987654321");
    assert_eq!(inline_chat_candidates(&no_id, true), vec![instance]);
}

#[test]
fn inline_candidates_of_a_chosen_result_and_of_updates_with_a_chat() {
    let chat_id = -1001100294568i64;
    let update = chosen_result_update(Some(inline_message_id_of(chat_id)));
    assert_eq!(inline_chat_candidates(&update, true), vec![ChatIdKind::ID(TelegramChatId::new(chat_id))]);
    // Nothing to fall back to: a chosen result carries no chat_instance.
    assert!(inline_chat_candidates(&chosen_result_update(None), true).is_empty());
    assert!(inline_chat_candidates(&update, false).is_empty());

    // A callback query with a message of its own is resolved by `Update::chat()` instead.
    let mut query = build_callback_query("whatever".to_owned());
    query.chat_instance = "-987654321".to_owned();
    query.message = Some(MaybeInaccessibleMessage::Inaccessible(InaccessibleMessage {
        chat: Chat {
            id: ChatId(chat_id),
            kind: ChatKind::Public(ChatPublic {
                title: None,
                kind: PublicChatKind::Supergroup(PublicChatSupergroup {
                    username: None,
                    is_forum: false,
                    is_direct_messages: false,
                }),
            }),
        },
        message_id: MessageId(42),
    }));
    let in_chat = Update { id: UpdateId(0), kind: UpdateKind::CallbackQuery(query) };
    assert!(inline_chat_candidates(&in_chat, true).is_empty());
}

/// A supergroup the bot knows by both of its keys — the state an inline invocation has to be
/// resolved from.
const SUPERGROUP_ID: i64 = -1001100294568;

const CHAT_INSTANCE: &str = "-987654321";

/// The regression of #138: an inline invocation carries no chat, so the chat-wide language used
/// to be ignored and everyone got their own. Both keys of the chat must lead to it — and only
/// a chat we can actually find speaks for its members.
#[tokio::test]
async fn chat_language_wins_for_inline_updates() {
    let db = fresh_db().await;
    let ls = language_service_of(db.clone(), true).await;
    let en_user = tg_user(1, Some("en"));

    // By the chat id decoded out of the inline_message_id...
    let mut update = inline_callback_update(Some(inline_message_id_of(SUPERGROUP_ID)), CHAT_INSTANCE);
    update.kind = with_sender(update.kind, en_user.clone());
    assert_eq!(ls.resolve(&update).await.to_string(), "ru");

    let chosen = chosen_result_update(Some(inline_message_id_of(SUPERGROUP_ID)));
    assert_eq!(ls.resolve(&chosen).await.to_string(), "ru");

    // ...and, with the decoding off, by the chat_instance alone.
    let ls = language_service_of(db, false).await;
    let mut update = inline_callback_update(None, CHAT_INSTANCE);
    update.kind = with_sender(update.kind, en_user.clone());
    assert_eq!(ls.resolve(&update).await.to_string(), "ru");

    // A chat we know nothing about has no language to impose, so the sender's own wins.
    let mut unknown = inline_callback_update(None, "another-chat-instance");
    unknown.kind = with_sender(unknown.kind, en_user);
    assert_eq!(ls.resolve(&unknown).await.to_string(), "en");
}

/// `execute` has no span of its own on purpose, so the language it resolves is recorded onto
/// the *caller's* span — that's how handlers get a `lang_code` field they can't fill in
/// themselves (they only learn the language inside their own body). Guards the pairing between
/// `LanguageResolver::execute` and the `lang_code = tracing::field::Empty` the handlers declare.
#[tokio::test]
async fn execute_records_the_language_on_the_callers_span() {
    use std::sync::Arc;
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
    use tracing::field::{Field, Visit};

    /// Captures `lang_code` values *together with the span they landed on*. The id matters: a
    /// captor that only checked "was the value recorded somewhere" would still pass if the
    /// field landed on any other span (an own span of `execute`, say) instead of the caller's.
    #[derive(Clone, Default)]
    struct Captor(Arc<Mutex<Vec<(u64, String)>>>);

    /// Visits one span's record call; `id` is the span being recorded into.
    struct FieldVisitor<'a>(&'a Captor, u64);

    impl Visit for FieldVisitor<'_> {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            if field.name() == "lang_code" {
                self.0.0.lock().unwrap().push((self.1, format!("{value:?}")));
            }
        }
    }

    impl<S: tracing::Subscriber> Layer<S> for Captor {
        fn on_record(&self, id: &tracing::span::Id, values: &tracing::span::Record<'_>, _: Context<'_, S>) {
            values.record(&mut FieldVisitor(self, id.into_u64()));
        }
    }

    let db = fresh_db().await;
    let ls = language_service_of(db, true).await;
    let update = inline_callback_update(Some(inline_message_id_of(SUPERGROUP_ID)), CHAT_INSTANCE);
    let resolver = ls.defer(update);

    let captor = Captor::default();
    let subscriber = tracing_subscriber::registry().with(captor.clone());
    let _guard = tracing::subscriber::set_default(subscriber);
    // Stands in for a handler span: declares the field, never fills it in itself. `.instrument`
    // is how `#[tracing::instrument]` enters an async fn's span, so this matches the real call.
    let handler_span = tracing::info_span!("handler", lang_code = tracing::field::Empty);
    let handler_id = handler_span.id().expect("the handler span should be enabled").into_u64();
    let lang = tracing::Instrument::instrument(resolver.execute(), handler_span).await;

    assert_eq!(lang.to_string(), "ru");
    let recorded = captor.0.lock().unwrap().clone();
    let on_handler_span: Vec<_> = recorded.iter()
        .filter(|(id, _)| *id == handler_id)
        .map(|(_, value)| value.clone())
        .collect();
    assert_eq!(on_handler_span, vec!["ru".to_owned()],
        "the caller's own span never got the lang_code; all records: {recorded:?}");
}

/// The point of `defer`: constructing a resolver must not touch the database, and only
/// `execute` actually resolves (and, in doing so, populates the chat-language cache).
#[tokio::test]
async fn a_resolver_queries_nothing_until_executed() {
    let db = fresh_db().await;
    let ls = language_service_of(db, true).await;
    let update = inline_callback_update(Some(inline_message_id_of(SUPERGROUP_ID)), CHAT_INSTANCE);

    let key = || ChatLanguageKey(ChatIdKind::ID(TelegramChatId::new(SUPERGROUP_ID)));

    let resolver = ls.clone().defer(update);
    let before: Option<Option<SupportedLanguage>> = ls.cache.get_json(key()).await;
    assert_eq!(before, None);

    assert_eq!(resolver.execute().await.to_string(), "ru");
    let after: Option<Option<SupportedLanguage>> = ls.cache.get_json(key()).await;
    assert_eq!(after, Some(Some(SupportedLanguage::RU)));
}

#[tokio::test]
async fn stored_preference_wins_over_telegram() {
    let (_, client) = FakeUserService::start([(1, service_user(100, Some("it")))]).await;
    let svc = UserService::Connected(client);

    let user = tg_user(1, Some("ru"));
    let resolved = resolve_language_for(Some(&user), &svc).await;
    assert_eq!(resolved.to_string(), "it");
}

#[tokio::test]
async fn falls_back_to_telegram_then_default() {
    let (_, client) = FakeUserService::start([]).await;
    let svc = UserService::Connected(client);
    // Unregistered user: fall back to the Telegram-provided code.
    let with_tg = tg_user(2, Some("ru"));
    assert_eq!(resolve_language_for(Some(&with_tg), &svc).await.to_string(), "ru");
    // No Telegram code and no service record: the default.
    let without_tg = tg_user(3, None);
    assert_eq!(resolve_language_for(Some(&without_tg), &svc).await.to_string(), "en");
    // Service disabled entirely: use the Telegram code.
    let disabled = UserService::Disabled;
    assert_eq!(resolve_language_for(Some(&with_tg), &disabled).await.to_string(), "ru");
}

fn inline_callback_update(inline_message_id: Option<String>, chat_instance: &str) -> Update {
    let mut query = build_callback_query("whatever".to_owned());
    query.inline_message_id = inline_message_id;
    query.chat_instance = chat_instance.to_owned();
    Update { id: UpdateId(0), kind: UpdateKind::CallbackQuery(query) }
}

fn chosen_result_update(inline_message_id: Option<String>) -> Update {
    let result = ChosenInlineResult {
        result_id: "grow".to_owned(),
        from: tg_user(1, None),
        location: None,
        inline_message_id,
        query: String::new(),
    };
    Update { id: UpdateId(0), kind: UpdateKind::ChosenInlineResult(result) }
}

fn tg_user(id: u64, language_code: Option<&str>) -> User {
    User {
        id: UserId(id),
        is_bot: false,
        first_name: "tester".to_owned(),
        last_name: None,
        username: None,
        language_code: language_code.map(ToOwned::to_owned),
        is_premium: false,
        added_to_attachment_menu: false,
    }
}

async fn language_service_of(db: Pool<Postgres>, chats_merging: bool) -> LanguageService {
    // The repo's own toggle stays on regardless: it's what makes the row keep *both* keys, which
    // is the state to resolve from. The argument is the service's own gate on the decoding.
    let chats = Chats::new(db, FeatureToggles { chats_merging: true, ..Default::default() });
    let full = ChatIdFull {
        id: TelegramChatId::new(SUPERGROUP_ID),
        instance: TelegramChatInstanceId::new(CHAT_INSTANCE.to_owned()),
    };
    chats.set_chat_language(&full.to_partiality(ChatIdSource::Database), Some(SupportedLanguage::RU))
        .await.expect("couldn't set the chat language");

    let (_, client) = FakeUserService::start([]).await;
    LanguageService {
        users: UserService::Connected(client),
        chats,
        cache: Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await,
        chat_ttl: Duration::from_mins(1),
        chats_merging,
    }
}

/// Replaces the sender of a callback query, so the fallback resolves to a known language.
fn with_sender(kind: UpdateKind, user: User) -> UpdateKind {
    let UpdateKind::CallbackQuery(mut query) = kind else { panic!("a callback query is expected") };
    query.from = user;
    UpdateKind::CallbackQuery(query)
}

fn service_user(id: i64, language_code: Option<&str>) -> ServiceUser {
    ServiceUser {
        id,
        name: None,
        options: Some(Options { language_code: language_code.map(ToOwned::to_owned), location: None }),
        is_premium: false,
    }
}
