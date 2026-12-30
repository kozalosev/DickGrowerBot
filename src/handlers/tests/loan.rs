use std::time::Duration;
use chrono::Utc;
use serde_json::{json, Value};
use teloxide::types::UserId;
use domain_types::literal;
use crate::domain::primitives::{Debt, PayoutRatio};
use crate::handlers::loan::{LoanCallbackAction, LoanCallbackData};
use crate::handlers::utils::callbacks::{build_callback_query, CallbackDataWithPrefix};
use domain_types::traits::SaturatingInto;
use rust_i18n::t;
use sqlx::{Pool, Postgres};
use teloxide::types::ChatId;
use crate::config::{AppConfig, FeatureToggles};
use crate::domain::primitives::LanguageCode;
use crate::domain::primitives::chat::ChatIdPartiality;
use crate::handlers::{FromRefs, HandlerImplResult};
use crate::handlers::loan::loan_impl;
use crate::repo;
use crate::repo::test::{create_dick, create_user, fresh_db, repos, set_length, telegram_user};
use crate::repo::test::{CHAT_ID, CHAT_ID_KIND, NAME, UID, USER_ID};
use crate::test_bot::{self, Chat, TestBot, GROUP_ID};

/// The id of the offer: what the fake Telegram gives every message sent.
const OFFER: i32 = 100;

/// There is nothing to lend to a player who isn't in debt.
#[tokio::test]
async fn a_player_with_a_positive_length_gets_no_loan() {
    let config = AppConfig { loan_payout_ratio: literal!(PayoutRatio = 0.1), ..AppConfig::default() };
    let bot = TestBot::start(config).await;
    bot.send(test_bot::message(Chat::Group, "/grow")).await;

    let answer = bot.send(test_bot::message(Chat::Group, "/loan")).await;
    let refusal = t!("commands.loan.errors.positive_length", locale = "en").into_owned();
    assert_eq!(test_bot::texts(&answer), [refusal]);
}

/// A loan offered in an inline message is taken for the chat the message is in, and a refusal
/// edits the message, since the bot can't delete it.
#[tokio::test]
async fn a_loan_offered_inline_is_taken_or_refused_in_its_message() {
    let config = AppConfig { loan_payout_ratio: literal!(PayoutRatio = 0.1), ..AppConfig::default() };
    let bot = TestBot::start(config).await;
    bot.send(test_bot::message(Chat::Group, "/grow")).await;
    set_length(&bot.db, UID, GROUP_ID, -10).await;
    sqlx::query!("UPDATE Chats SET chat_instance = $1 WHERE chat_id = $2", test_bot::CHAT_INSTANCE, GROUP_ID)
        .execute(&bot.db)
        .await.expect("couldn't anchor the chat");

    let offer = bot.send(test_bot::chosen_inline_result("loan")).await;
    let buttons = &offer[0].1["reply_markup"]["inline_keyboard"][0];
    let data = |i: usize| buttons[i]["callback_data"].as_str().expect("a button without data").to_owned();
    let (confirm, refuse) = (data(0), data(1));

    let answer = bot.send(test_bot::inline_press(&confirm)).await;
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);
    let success = t!("commands.loan.callback.success", locale = "en");
    assert_eq!(answer[0].1["text"], success.as_ref());
    let debt = sqlx::query_scalar!("SELECT debt FROM Loans WHERE uid = $1", UID)
        .fetch_one(&bot.db)
        .await.expect("no loan was taken");
    assert_eq!(debt, 10);

    let answer = bot.send(test_bot::inline_press(&refuse)).await;
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);
    let refused = t!("commands.loan.callback.refused", locale = "en");
    assert_eq!(answer[0].1["text"], refused.as_ref());
}

/// A player who grows back above zero between the offer and the press gets no loan.
#[tokio::test]
async fn a_loan_is_refused_to_whoever_grew_positive_since_the_offer() {
    let bot = TestBot::start(config(false)).await;
    bot.send(test_bot::message(Chat::Group, "/grow")).await;
    set_length(&bot.db, UID, GROUP_ID, -10).await;

    let offer = bot.send(test_bot::message(Chat::Group, "/loan")).await;
    let confirm = offer[0].1["reply_markup"]["inline_keyboard"][0][0]["callback_data"].as_str()
        .expect("the offer has no button").to_owned();
    set_length(&bot.db, UID, GROUP_ID, 5).await;

    let answer = bot.send(test_bot::press(Chat::Group, &confirm)).await;
    let refusal = t!("commands.loan.errors.positive_length", locale = "en");
    assert_eq!(answer[0].1["text"], refusal.as_ref());
    let loans = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM Loans WHERE uid = $1"#, UID)
        .fetch_one(&bot.db)
        .await.expect("couldn't count the loans");
    assert_eq!(loans, 0);
}

/// The command goes right after an offer that was refused and deleted. An offer the bot can't delete
/// says that it was refused, and its command goes when it was going to.
#[tokio::test]
async fn the_command_follows_a_deleted_offer_only() {
    let bot = TestBot::start(going_away_config()).await;
    let answer = refuse_offer(&bot).await;
    assert_eq!(test_bot::methods(&answer), ["DeleteMessage", "AnswerCallbackQuery"]);
    assert_eq!(scheduled(&bot).await, [("command".to_owned(), true)], "the command isn't due");

    let bot = TestBot::answering(going_away_config(), |method, body| match method {
        "DeleteMessage" => json!({ "ok": false, "error_code": 400, "description": "Bad Request: message can't be deleted" }),
        _ => test_bot::default_answer(method, body),
    }).await;
    let answer = refuse_offer(&bot).await;
    assert_eq!(test_bot::edited_text(&answer), t!("commands.loan.callback.refused", locale = "en"));
    assert_eq!(scheduled(&bot).await, [("command".to_owned(), false)], "the command was hurried");
}

#[tokio::test]
async fn a_second_loan_shows_the_debt() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;
    take_loan(&db, Debt::new(10)).await;
    let config = config(true);

    let at_zero = call_loan(&db, config.clone()).await;
    assert!(matches!(at_zero, HandlerImplResult::OnlyText(_)));
    assert_eq!(at_zero.text(), t!("commands.loan.debt", locale = "en", debt = 10));

    set_length(&db, UID, CHAT_ID, -5).await;
    let in_minus = call_loan(&db, config).await;
    assert!(matches!(in_minus, HandlerImplResult::WithKeyboard { .. }));
    let total = t!("commands.loan.confirmation.total_debt", locale = "en", total = 15);
    assert!(in_minus.text().ends_with(total.as_ref()));
}

#[tokio::test]
async fn a_single_loan_refuses_with_the_debt() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;
    take_loan(&db, Debt::new(10)).await;
    set_length(&db, UID, CHAT_ID, -5).await;

    let result = call_loan(&db, config(false)).await;
    assert!(matches!(result, HandlerImplResult::OnlyText(_)));
    assert_eq!(result.text(), t!("commands.loan.debt", locale = "en", debt = 10));
}

#[tokio::test]
async fn the_first_loan_mentions_no_total() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;
    set_length(&db, UID, CHAT_ID, -5).await;

    let result = call_loan(&db, config(true)).await;
    let total = t!("commands.loan.confirmation.total_debt", locale = "en", total = 5);
    assert!(!result.text().contains(total.as_ref()));
    let at_zero_length = t!("commands.loan.errors.positive_length", locale = "en");
    assert_ne!(result.text(), at_zero_length);
}

#[test]
fn test_parse() {
    let (uid, value, payout_ratio) = get_test_params();
    let [cd_confirmed, cd_refused] = get_strings(uid, value, payout_ratio)
        .map(build_callback_query);
    {
        let lcd_confirmed = LoanCallbackData::parse(&cd_confirmed)
            .expect("callback data for 'confirmed' must be parsed successfully");
        assert_eq!(lcd_confirmed.uid, uid);
        assert_eq!(lcd_confirmed.action, LoanCallbackAction::Confirmed { value, payout_ratio });
    }{
        let lcd_refused = LoanCallbackData::parse(&cd_refused)
            .expect("callback data for 'refused' must be parsed successfully");
        assert_eq!(lcd_refused.uid, uid);
        assert_eq!(lcd_refused.action, LoanCallbackAction::Refused)
    }
}

#[test]
fn test_parse_old() {
    let (uid, value, _) = get_test_params();
    let cd_confirmed = build_callback_query(format!("loan:{uid}:confirmed:{value}"));

    let lcd_confirmed = LoanCallbackData::parse(&cd_confirmed)
        .expect("callback data for 'confirmed' must be parsed successfully");
    assert_eq!(lcd_confirmed.uid, uid);
    assert_eq!(lcd_confirmed.action, LoanCallbackAction::Confirmed { value, payout_ratio: literal!(PayoutRatio = 0.0) });
}

#[test]
fn test_serialize() {
    let (uid, value, payout_ratio) = get_test_params();
    let lcd_confirmed = LoanCallbackData {
        uid,
        action: LoanCallbackAction::Confirmed { value, payout_ratio }
    };
    let lcd_refused = LoanCallbackData {
        uid,
        action: LoanCallbackAction::Refused
    };

    let [expected_confirmed, expected_refused] = get_strings(uid, value, payout_ratio);

    assert_eq!(lcd_confirmed.to_data_string(), expected_confirmed);
    assert_eq!(lcd_refused.to_data_string(), expected_refused);
}

async fn call_loan(db: &Pool<Postgres>, config: AppConfig) -> HandlerImplResult<LoanCallbackData> {
    let user = telegram_user(USER_ID, NAME);
    let chat_id = ChatIdPartiality::from(ChatId(CHAT_ID));
    let lang_code = LanguageCode::default();
    loan_impl(&repos(db), FromRefs(&user, &chat_id), config, &lang_code)
        .await.expect("couldn't handle /loan")
}

/// Offers go after 5 minutes.
fn going_away_config() -> AppConfig {
    let mut config = config(false);
    config.self_destruction.application = Duration::from_mins(5);
    config
}

/// Asks for a loan in the group and refuses it. Returns what the press was answered with.
async fn refuse_offer(bot: &TestBot) -> Vec<(String, Value)> {
    bot.send(test_bot::message(Chat::Group, "/grow")).await;
    set_length(&bot.db, UID, GROUP_ID, -10).await;
    let offer = bot.send(test_bot::message(Chat::Group, "/loan")).await;
    let refuse = offer[0].1["reply_markup"]["inline_keyboard"][0][1]["callback_data"].as_str()
        .expect("the offer has no button to refuse it");

    let mut message = test_bot::bot_message_json(Chat::Group, OFFER, Some(refuse));
    message["reply_to_message"] = test_bot::message_json(Chat::Group, "/loan", Utc::now(), NAME);
    let press = json!({ "callback_query": {
        "id": "1",
        "from": test_bot::sender(NAME),
        "chat_instance": test_bot::CHAT_INSTANCE,
        "data": refuse,
        "message": message,
    }});
    bot.send(test_bot::update(press)).await
}

/// The kinds of the offers' messages waiting for their deletion, and whether it is due.
async fn scheduled(bot: &TestBot) -> Vec<(String, bool)> {
    sqlx::query!(r#"SELECT message_kind::text AS "kind!", fire_after <= current_timestamp AS "due!"
            FROM Scheduled_Message_Deletions WHERE message_group = 'application' AND finished_at IS NULL"#)
        .fetch_all(&bot.db)
        .await.expect("couldn't read the scheduled deletions")
        .into_iter()
        .map(|row| (row.kind, row.due))
        .collect()
}

fn config(multiple_loans: bool) -> AppConfig {
    AppConfig {
        loan_payout_ratio: literal!(PayoutRatio = 0.1),
        features: FeatureToggles { multiple_loans, ..Default::default() },
        ..Default::default()
    }
}

async fn take_loan(db: &Pool<Postgres>, debt: Debt) {
    let length: i64 = debt.saturating_into();
    set_length(db, UID, CHAT_ID, -length).await;
    let loans = repo::Loans::new(db.clone(), &config(true));
    let result = loans.borrow(USER_ID, &CHAT_ID_KIND, debt)
        .await.expect("couldn't take a loan");
    assert_eq!(result, repo::BorrowResult::Granted);
}

fn get_test_params() -> (UserId, Debt, PayoutRatio) {
    (UserId(123456), Debt::new(10), literal!(PayoutRatio = 0.1))
}

fn get_strings(uid: UserId, value: Debt, payout_ratio: PayoutRatio) -> [String; 2] {[
    format!("loan:{uid}:confirmed:{value}:{payout_ratio}"),
    format!("loan:{uid}:refused"),
]}
