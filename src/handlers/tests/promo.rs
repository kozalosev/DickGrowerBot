use std::time::Duration;
use rust_i18n::t;
use sqlx::{Pool, Postgres};
use teloxide::types::{InlineKeyboardButtonKind, InlineQuery, InlineQueryId};
use domain_types::literal;
use crate::cache::Cache;
use crate::config::{CacheConfig, CacheMode, CommandSpamLimit, Commands, RateLimitConfig};
use crate::domain::primitives::{Length, LanguageCode, Limit, PromoBonus, PromoCapacity, PromoCode, RateLimit};
use crate::domain::primitives::chat::{ChatIdPartiality, TelegramChatId};
use crate::handlers::HandlerImplResult;
use crate::handlers::utils::callbacks::{build_callback_query, CallbackDataWithPrefix};
use crate::rate_limit::RateLimiter;
use crate::repo;
use crate::repo::PromoCodeParams;
use crate::repo::test::{check_dick, create_dick, create_user, fresh_db, increment_of, repos, telegram_user, user_id};
use crate::repo::test::{NAME, USER_ID};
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
        let answer = try_activate(promo, &limiter, &user, literal!(PromoCode = CODE), &lang())
            .await.expect("couldn't try the code");
        answers.push(answer.map(|answer| answer.text()));
    }

    let too_often = t!("commands.promo.errors.too_often", locale = "en", minutes = 60).into_owned();
    let not_found = t!("commands.promo.errors.not_found", locale = "en").into_owned();
    assert_eq!(answers, [Some(not_found), Some(too_often), None]);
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
    parse_and_try_activate(repo::Promo::new(db.clone()), limiter, &user, code.to_owned(), &lang())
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

fn lang() -> LanguageCode {
    LanguageCode::new("en".to_owned())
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
