use std::time::Duration;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rust_i18n::t;
use sqlx::{Pool, Postgres};
use teloxide::types::{InlineKeyboardButtonKind, InlineQuery, InlineQueryId};
use domain_types::literal;
use crate::cache::Cache;
use crate::config::{AppConfig, CacheConfig, CacheMode, CommandSpamLimit, Commands, RateLimitConfig};
use crate::domain::primitives::{Length, LanguageCode, Limit, PromoBonus, PromoCapacity, PromoCode, RateLimit};
use crate::domain::primitives::chat::{ChatIdPartiality, TelegramChatId};
use crate::handlers::HandlerImplResult;
use crate::handlers::utils::callbacks::{build_callback_query, CallbackDataWithPrefix};
use crate::rate_limit::RateLimiter;
use crate::repo;
use crate::repo::PromoCodeParams;
use crate::repo::test::{check_dick, create_dick, create_user, fresh_db, increment_of, repos, telegram_user, user_id};
use crate::repo::test::{NAME, USER_ID};
use crate::test_bot::{inline_query_for, message, press, texts, Chat, TestBot};
use super::{parse_and_try_activate, promo_inline_filter, try_activate, PromoCallbackData};

const CODE: &str = "test10";
const OTHER_CHAT_ID: i64 = -13579;

/// Every answer survives the button, and the longest code still fits Telegram's 64 bytes.
#[test]
fn callback_data_round_trip() {
    let longest = literal!(PromoCode = "промокодпромокод");
    for data in [PromoCallbackData::Confirm(longest), PromoCallbackData::Cancel] {
        let wire = data.to_data_string();
        assert!(wire.len() <= 64, "{wire} is too long for a button");
        let parsed = PromoCallbackData::parse(&build_callback_query(wire))
            .expect("couldn't parse the callback data");
        assert_eq!(parsed, data);
    }
}

/// The inline button is offered for what the type would accept, and for nothing else.
#[test]
fn only_a_well_formed_code_is_offered() {
    for accepted in ["TESTPROMO", "test-11_1", "промо-код", "тест1234", "T34"] {
        assert!(promo_inline_filter(query(accepted)), "{accepted} should be offered");
    }
    for refused in ["T3", "PROMO!", "VERYVERYLONGLONGPROMOCODE"] {
        assert!(!promo_inline_filter(query(refused)), "{refused} should not be offered");
    }
}

#[tokio::test]
async fn a_bonus_grows_the_dick_in_every_chat() {
    let db = fresh_db().await;
    seed_player_in_two_chats(&db).await;
    create_code(&db, 10).await;

    let answer = activate(&db, &limiter(30, 0).await, CODE).await;
    assert!(matches!(answer, HandlerImplResult::OnlyText(_)));
    let grown = t!("commands.promo.success.grown.plural", locale = "en", growth = 10, affected_chats = 2);
    assert!(answer.text().contains(grown.as_ref()), "{} isn't the bonus", answer.text());
}

#[tokio::test]
async fn a_small_penalty_is_taken_without_asking() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;
    create_code(&db, -30).await;

    let answer = activate(&db, &limiter(30, 0).await, CODE).await;
    assert!(matches!(answer, HandlerImplResult::OnlyText(_)));
    let shrunk = t!("commands.promo.success.shrunk.singular", locale = "en", growth = 30);
    assert!(answer.text().contains(shrunk.as_ref()), "{} isn't the penalty", answer.text());
    check_dick(&db, Length::new(-30)).await;
}

/// A code that takes a lot away asks first and takes nothing until it is confirmed.
#[tokio::test]
async fn a_large_penalty_asks_for_a_confirmation_first() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;
    create_code(&db, -150).await;

    let answer = activate(&db, &limiter(30, 0).await, CODE).await;
    assert!(matches!(answer, HandlerImplResult::WithKeyboard { .. }));
    assert_eq!(callbacks(&answer), [format!("promo:confirm:{CODE}"), "promo:cancel".to_owned()]);
    check_dick(&db, Length::new(0)).await;
}

/// Nothing would be taken from a player without dicks, so there is nothing to confirm either.
#[tokio::test]
async fn a_large_penalty_for_somebody_without_dicks_is_refused_at_once() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_code(&db, -150).await;

    let answer = activate(&db, &limiter(30, 0).await, CODE).await;
    assert_eq!(answer.text(), t!("commands.promo.errors.no_dicks", locale = "en"));
}

#[tokio::test]
async fn an_unknown_code_is_refused() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;

    let answer = activate(&db, &limiter(30, 0).await, CODE).await;
    assert_eq!(answer.text(), t!("commands.promo.errors.not_found", locale = "en"));
}

/// A typo is not a guess: it is answered before the limit and doesn't count against it.
#[tokio::test]
async fn a_malformed_code_is_refused_without_counting_against_the_limit() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;
    create_code(&db, 10).await;
    let limiter = limiter(1, 0).await;

    for _ in 0..3 {
        let answer = activate(&db, &limiter, "!!").await;
        assert_eq!(answer.text(), t!("commands.promo.errors.invalid_format", locale = "en"));
    }
    let answer = activate(&db, &limiter, CODE).await;
    let grown = t!("commands.promo.success.grown.singular", locale = "en", growth = 10);
    assert!(answer.text().contains(grown.as_ref()), "{} isn't the bonus", answer.text());
}

/// Past the limit, the first attempts are told to wait and the rest get no answer at all.
#[tokio::test]
async fn attempts_past_the_limit_are_warned_and_then_ignored() {
    let db = fresh_db().await;
    let limiter = limiter(1, 1).await;
    let user = telegram_user(USER_ID, NAME);
    let mut answers = Vec::new();
    for _ in 0..3 {
        let promo = repo::Promo::new(db.clone());
        let answer = try_activate(promo, &limiter, &user, literal!(PromoCode = CODE), &LanguageCode::default())
            .await.expect("couldn't try the code");
        answers.push(answer.map(|answer| answer.text()));
    }

    let too_often = t!("commands.promo.errors.too_often", locale = "en", minutes = 60).into_owned();
    let not_found = t!("commands.promo.errors.not_found", locale = "en").into_owned();
    assert_eq!(answers, [Some(not_found), Some(too_often), None]);
}

/// `/promo` alone asks for the code and reads it from the next message; a code given with the
/// command is tried at once.
#[tokio::test]
async fn the_command_alone_asks_for_the_code_and_takes_the_next_message() {
    let bot = TestBot::start(AppConfig::default()).await;
    create_user(&bot.db).await;
    create_dick(&bot.db).await;
    create_code(&bot.db, 10).await;

    let answer = bot.send(message(Chat::Private, "/promo")).await;
    assert_eq!(texts(&answer), [t!("commands.promo.request", locale = "en")]);

    let answer = bot.send(message(Chat::Private, CODE)).await;
    let grown = t!("commands.promo.success.grown.singular", locale = "en", growth = 10);
    let [text] = texts(&answer).try_into().expect("one answer");
    assert!(text.contains(grown.as_ref()), "{text} isn't the bonus");
    check_dick(&bot.db, Length::new(10)).await;

    let answer = bot.send(message(Chat::Private, &format!("/promo {CODE}"))).await;
    assert_eq!(texts(&answer), [t!("commands.promo.errors.already_activated", locale = "en")]);
}

/// An inline query with a code answers with a button that opens the bot with the code in `/start`.
#[tokio::test]
async fn an_inline_code_leads_to_the_private_chat() {
    let bot = TestBot::start(AppConfig::default()).await;

    bot.send(inline_query_for(CODE)).await;
    let body = bot.api.body_of("AnswerInlineQuery")
        .expect("the query wasn't answered");
    assert_eq!(body["results"], serde_json::json!([]));
    let start = format!("promo-{}", URL_SAFE_NO_PAD.encode(CODE));
    assert_eq!(body["button"]["start_parameter"], start.as_str());
}

/// A confirmed penalty is taken, a canceled one is not, and either answer replaces the question.
#[tokio::test]
async fn a_confirmation_is_carried_out_or_cancelled_by_its_buttons() {
    let bot = TestBot::start(AppConfig::default()).await;
    create_user(&bot.db).await;
    create_dick(&bot.db).await;
    create_code(&bot.db, -150).await;

    bot.send(press(Chat::Private, "promo:cancel")).await;
    let cancelled = t!("commands.promo.confirmation.cancelled", locale = "en");
    assert_eq!(edited_text(&bot), cancelled);
    check_dick(&bot.db, Length::new(0)).await;

    let answer = bot.send(press(Chat::Private, &format!("promo:confirm:{CODE}"))).await;
    let edit = answer.iter()
        .find(|(path, _)| path.ends_with("EditMessageText"))
        .expect("the question wasn't edited");
    let shrunk = t!("commands.promo.success.shrunk.singular", locale = "en", growth = 150);
    let text = edit.1["text"].as_str().expect("an edit without text");
    assert!(text.contains(shrunk.as_ref()), "{text} isn't the penalty");
    check_dick(&bot.db, Length::new(-150)).await;
}

fn query(text: &str) -> InlineQuery {
    InlineQuery {
        id: InlineQueryId("1".to_owned()),
        from: telegram_user(user_id(1), "test"),
        query: text.to_owned(),
        offset: String::default(),
        chat_type: None,
        location: None,
    }
}

async fn activate(db: &Pool<Postgres>, limiter: &RateLimiter, code: &str) -> HandlerImplResult<PromoCallbackData> {
    let user = telegram_user(USER_ID, NAME);
    parse_and_try_activate(repo::Promo::new(db.clone()), limiter, &user, code.to_owned(), &LanguageCode::default())
        .await.expect("couldn't activate the code")
        .expect("an attempt within the limit is answered")
}

/// A limiter of `attempts` promo codes an hour, warning `warnings` attempts past it.
async fn limiter(attempts: u32, warnings: u16) -> RateLimiter {
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let config = RateLimitConfig {
        warnings: Limit::new(warnings),
        commands: Commands {
            promo: CommandSpamLimit {
                requests: RateLimit::new(attempts),
                window: Duration::from_hours(1),
            },
            ..Default::default()
        },
        ..Default::default()
    };
    RateLimiter::new(&cache, config)
}

async fn create_code(db: &Pool<Postgres>, bonus: i32) {
    repo::Promo::new(db.clone())
        .create_promo_code(PromoCodeParams {
            code: literal!(PromoCode = CODE),
            bonus_length: PromoBonus::new(bonus),
            capacity: PromoCapacity::new(10),
        })
        .await.expect("couldn't create the promo code");
}

/// The player of [`USER_ID`] with a dick in the usual chat and in another one.
async fn seed_player_in_two_chats(db: &Pool<Postgres>) {
    create_user(db).await;
    create_dick(db).await;
    let other_chat = ChatIdPartiality::from(TelegramChatId::new(OTHER_CHAT_ID));
    repos(db).dicks.create_or_grow(USER_ID, &other_chat, increment_of(0))
        .await.expect("couldn't create a dick in the other chat");
}

fn callbacks(answer: &HandlerImplResult<PromoCallbackData>) -> Vec<String> {
    answer.keyboard()
        .expect("there should be a keyboard")
        .inline_keyboard
        .into_iter()
        .flatten()
        .map(|button| match button.kind {
            InlineKeyboardButtonKind::CallbackData(data) => data,
            kind => panic!("not a callback button: {kind:?}"),
        })
        .collect()
}

/// The text of the first edit the bot made.
fn edited_text(bot: &TestBot) -> String {
    let body = bot.api.body_of("EditMessageText")
        .expect("nothing was edited");
    body["text"].as_str().expect("an edit without text").to_owned()
}
