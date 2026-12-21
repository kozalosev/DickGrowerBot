use teloxide::types::UserId;
use domain_types::literal;
use crate::domain::primitives::{Debt, PayoutRatio};
use crate::handlers::loan::{LoanCallbackAction, LoanCallbackData};
use crate::handlers::utils::callbacks::{build_callback_query, CallbackDataWithPrefix};
use domain_types::traits::SaturatingInto;
use rust_i18n::t;
use sqlx::{Pool, Postgres};
use teloxide::types::{ChatId, User};
use crate::config::{AppConfig, FeatureToggles};
use crate::domain::primitives::LanguageCode;
use crate::domain::primitives::chat::ChatIdPartiality;
use crate::handlers::{FromRefs, HandlerImplResult};
use crate::handlers::loan::loan_impl;
use crate::repo;
use crate::repo::test::{create_dick, create_user, fresh_db, repos, set_length, CHAT_ID, CHAT_ID_KIND, UID, USER_ID};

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
    let user = User {
        id: UserId(USER_ID.value()),
        is_bot: false,
        first_name: "test".to_owned(),
        last_name: None,
        username: None,
        language_code: None,
        is_premium: false,
        added_to_attachment_menu: false,
    };
    let chat_id = ChatIdPartiality::from(ChatId(CHAT_ID));
    let lang_code = LanguageCode::new("en".to_owned());
    loan_impl(&repos(db), FromRefs(&user, &chat_id), config, &lang_code)
        .await.expect("couldn't handle /loan")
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
