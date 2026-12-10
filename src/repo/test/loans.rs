use domain_types::traits::SaturatingInto;
use sqlx::{Pool, Postgres};
use crate::{config, repo};
use crate::domain::objects::GrowthResult;
use crate::domain::primitives::{Debt, LengthChange, LoanPayout, PayoutRatio};
use crate::repo::BorrowResult;
use crate::repo::test::dicks::{create_dick, create_user};
use crate::repo::test::{fresh_db, user_id, CHAT_ID, CHAT_ID_KIND, NAME, UID, USER_ID};
use domain_types::literal;

#[tokio::test]
async fn test_all() {
    let db = fresh_db().await;
    let payout_ratio = literal!(PayoutRatio = 0.1);

    create_user(&db).await;
    create_dick(&db).await; // to create a chat

    let user_id = USER_ID;
    let chat_id = CHAT_ID_KIND;
    let value = Debt::new(10);

    let loans = repo::Loans::new(db.clone(), &config::AppConfig {
        loan_payout_ratio: payout_ratio,
        ..Default::default()
    });

    let no_loan = loans.get_active_loan(user_id, &chat_id)
        .await.expect("couldn't fetch active loans");
    assert!(no_loan.is_none());

    // the length is zero, so the user is not eligible for a loan
    let borrow_result = loans.borrow(user_id, &chat_id, value)
        .await.expect("couldn't apply for a loan with a zero length");
    assert_eq!(borrow_result, BorrowResult::NotEligible);
    let no_loan = loans.get_active_loan(user_id, &chat_id)
        .await.expect("couldn't fetch active loans after the rejected application");
    assert!(no_loan.is_none());

    set_length(&db, UID, CHAT_ID, -length_of(value)).await;

    let debt = Debt::new(value.value() * 2);
    let borrow_result = loans.borrow(user_id, &chat_id, debt)
        .await.expect("couldn't apply for a loan");
    assert_eq!(borrow_result, BorrowResult::Granted);

    let loan = loans.get_active_loan(user_id, &chat_id)
        .await.expect("couldn't fetch active loans again")
        .expect("the loan must be present");
    assert_eq!(loan.debt, debt);
    assert_eq!(loan.payout_ratio, payout_ratio);

    let dicks = repo::Dicks::new(db.clone(), Default::default());
    let length_after_borrowing = dicks.fetch_length(user_id, &chat_id)
        .await.expect("couldn't fetch a length after borrowing");
    assert_eq!(length_after_borrowing, length_of(value));

    let half_payment = LoanPayout::new(value.saturating_into());
    loans.pay(user_id, &chat_id, half_payment)
        .await.expect("couldn't pay the loan");

    let left_to_pay = loans.get_active_loan(user_id, &chat_id)
        .await.expect("couldn't fetch how much is left to pay")
        .expect("the loan, which I left to pay, must be present")
        .debt;
    assert_eq!(left_to_pay, u64::from(half_payment.value()));

    // the length is positive, so refinancing must be rejected as well
    // (this is the fix for the over-loaning exploit: stale confirmation buttons
    // must not grant a loan when the length is not negative anymore)
    let borrow_result = loans.borrow(user_id, &chat_id, value)
        .await.expect("couldn't apply for a loan with a positive length");
    assert_eq!(borrow_result, BorrowResult::NotEligible);
    let untouched_debt = loans.get_active_loan(user_id, &chat_id)
        .await.expect("couldn't fetch active loans after the rejected refinancing")
        .expect("the loan must be still present")
        .debt;
    assert_eq!(untouched_debt, value);

    set_length(&db, UID, CHAT_ID, -length_of(value)).await;

    let borrow_result = loans.borrow(user_id, &chat_id, value)
        .await.expect("couldn't increase the total sum of the loan");
    assert_eq!(borrow_result, BorrowResult::Granted);

    let loan = loans.get_active_loan(user_id, &chat_id)
        .await.expect("couldn't fetch active loans after the second borrowing")
        .expect("the loan must be present");
    assert_eq!(loan.debt, debt);
}

#[tokio::test]
async fn test_borrow_without_dick() {
    let db = fresh_db().await;

    create_user(&db).await;
    create_dick(&db).await; // to create a chat

    let chat_id = CHAT_ID_KIND;
    let user_id_without_dick = user_id(UID + 1);
    repo::Users::new(db.clone())
        .create_or_update(user_id_without_dick, &format!("{NAME} 2"), None)
        .await.expect("couldn't create a user");

    let loans = repo::Loans::new(db.clone(), &config::AppConfig {
        loan_payout_ratio: literal!(PayoutRatio = 0.1),
        ..Default::default()
    });
    let borrow_result = loans.borrow(user_id_without_dick, &chat_id, Debt::new(10))
        .await.expect("couldn't apply for a loan without a dick");
    assert_eq!(borrow_result, BorrowResult::NotEligible);
}

async fn set_length(db: &Pool<Postgres>, uid: i64, chat_id: i64, length: i64) {
    sqlx::query!("UPDATE Dicks SET length = $3 WHERE uid = $1 AND chat_id = (SELECT id FROM Chats WHERE chat_id = $2)",
            uid, chat_id, length)
        .execute(db)
        .await
        .expect("couldn't set the dick length directly");
}

/// A debt is a positive amount owed; the length it was borrowed against is its negation.
fn length_of(debt: Debt) -> i64 {
    debt.saturating_into()
}

/// A growth in which a loan payout is made through a savepoint that is kept or rolled back.
async fn grow_paying(dicks: &repo::Dicks, payout: LoanPayout, keep: bool) -> Option<GrowthResult> {
    let mut growth_tx = dicks.begin_growth(USER_ID, &CHAT_ID_KIND.into())
        .await.expect("couldn't begin a growth");
    let (chat_id, uid) = (growth_tx.key().chat_id, growth_tx.key().uid);
    let mut attempt = growth_tx.attempt()
        .await.expect("couldn't start an attempt");
    repo::Loans::pay_internal(&mut attempt, chat_id, uid, payout)
        .await.expect("couldn't pay the loan");
    if keep {
        attempt.commit().await.expect("couldn't keep the attempt");
    } else {
        attempt.rollback().await.expect("couldn't roll the attempt back");
    }
    growth_tx.commit_growth(LengthChange::signed(5))
        .await.expect("couldn't commit the growth")
}

async fn debt_of(loans: &repo::Loans) -> Debt {
    loans.get_active_loan(USER_ID, &CHAT_ID_KIND)
        .await.expect("couldn't fetch the loan")
        .expect("the loan must be present")
        .debt
}

#[tokio::test]
async fn a_payout_is_taken_with_the_growth_and_only_with_it() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;

    let loans = repo::Loans::new(db.clone(), &config::AppConfig {
        loan_payout_ratio: literal!(PayoutRatio = 0.5),
        ..Default::default()
    });
    set_length(&db, UID, CHAT_ID, -10).await;
    let borrowed = loans.borrow(USER_ID, &CHAT_ID_KIND, Debt::new(10))
        .await.expect("couldn't apply for a loan");
    assert_eq!(borrowed, BorrowResult::Granted);

    let dicks = repo::Dicks::new(db.clone(), Default::default());
    let payout = LoanPayout::new(3);

    let refused = grow_paying(&dicks, payout, true).await;
    assert!(refused.is_none());
    assert_eq!(debt_of(&loans).await, 10);

    sqlx::query("UPDATE Dicks SET updated_at = updated_at - interval '1 day'")
        .execute(&db)
        .await.expect("couldn't move the last growth to yesterday");
    let rerolled = grow_paying(&dicks, payout, false).await;
    assert!(rerolled.is_some());
    assert_eq!(debt_of(&loans).await, 10);

    sqlx::query("UPDATE Dicks SET updated_at = updated_at - interval '1 day'")
        .execute(&db)
        .await.expect("couldn't move the last growth to yesterday again");
    let grown = grow_paying(&dicks, payout, true).await;
    assert!(grown.is_some());
    assert_eq!(debt_of(&loans).await, 7);
}
