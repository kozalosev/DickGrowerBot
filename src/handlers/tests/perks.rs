use chrono::NaiveDate;
use domain_types::literal;
use sqlx::PgConnection;
use sqlx::types::JsonValue;
use crate::domain::primitives::chat::InternalChatId;
use crate::handlers::perks::{HelpPussiesPerk, LoanPayoutPerk, StreakPerk, StreakState};
use crate::handlers::utils::{ChangeIntent, ChangeSource, DickId, Perk, PerkContext};
use crate::{config, repo};
use std::sync::LazyLock;
use crate::domain::primitives::{DaysCount, Debt, LanguageCode, Length, LengthChange, LengthIncrement, PayoutRatio, Ratio, SignedLengthChange};
use crate::repo::test::{CHAT_ID_KIND, fresh_db, USER_ID};

#[tokio::test]
async fn test_help_pussies() {
    let db = fresh_db().await;
    let mut conn = db.acquire().await.expect("couldn't acquire a connection");
    {
        let invalid_perk = HelpPussiesPerk { coefficient: literal!(Ratio = 0.0) };
        assert!(!invalid_perk.enabled())
    }

    let perk = HelpPussiesPerk { coefficient: literal!(Ratio = 0.5) };
    let dick_id = DickId(USER_ID, CHAT_ID_KIND);
    let change_intent_positive_length = ChangeIntent { current_length: Length::new(1), base_increment: LengthIncrement::new(1).into() };
    let change_intent_negative_length_positive_increment = ChangeIntent { current_length: Length::new(-1), base_increment: LengthIncrement::new(1).into() };
    let change_intent_negative_length_negative_increment = ChangeIntent { current_length: Length::new(-1), base_increment: SignedLengthChange::new(-1).into() };

    assert!(perk.enabled());
    assert_eq!(perk.apply(ctx(&mut conn, &dick_id, change_intent_positive_length)).await.expect("couldn't apply the perk").change.0.value(), 0);
    assert_eq!(perk.apply(ctx(&mut conn, &dick_id, change_intent_negative_length_positive_increment)).await.expect("couldn't apply the perk").change.0.value(), 1);
    assert_eq!(perk.apply(ctx(&mut conn, &dick_id, change_intent_negative_length_negative_increment)).await.expect("couldn't apply the perk").change.0.value(), 1);
}

#[tokio::test]
async fn test_loan_payout() {
    let db = fresh_db().await;
    let loans = {
        let cfg = config::AppConfig {
            loan_payout_ratio: literal!(PayoutRatio = 0.1),
            ..Default::default()
        };
        repo::Loans::new(db.clone(), &cfg)
    };

    let users = repo::Users::new(db.clone());
    users.create_or_update(USER_ID, "", None)
        .await.expect("couldn't create a user");
    let dicks = repo::Dicks::new(db, Default::default());
    // the length must be negative to be eligible for a loan
    dicks.create_or_grow(USER_ID, &CHAT_ID_KIND.into(), LengthChange::signed(-10))
        .await.expect("couldn't create a dick");

    let perk = LoanPayoutPerk;
    let dick_id = DickId(USER_ID, CHAT_ID_KIND);
    let change_intent_positive_increment = ChangeIntent { current_length: Length::new(1), base_increment: LengthIncrement::new(10).into() };
    let change_intent_positive_increment_small = ChangeIntent { current_length: Length::new(1), base_increment: LengthIncrement::new(2).into() };
    let change_intent_negative_increment = ChangeIntent { current_length: Length::new(1), base_increment: SignedLengthChange::new(-1).into() };

    assert!(perk.enabled());
    {
        let mut growth_tx = dicks.begin_growth(USER_ID, &CHAT_ID_KIND.into())
            .await.expect("couldn't begin a growth");
        let chat_id = growth_tx.key().chat_id;
        let mut attempt = growth_tx.attempt()
            .await.expect("couldn't start an attempt");
        let ctx = ctx_internal(chat_id, &mut attempt, &dick_id, change_intent_positive_increment);
        assert_eq!(perk.apply(ctx).await.expect("couldn't apply the perk").change.0.value(), 0);
        attempt.rollback().await.expect("couldn't roll the attempt back");
        growth_tx.rollback().await.expect("couldn't roll the growth back");
    }

    let borrow_result = loans.borrow(USER_ID, &CHAT_ID_KIND, Debt::new(10))
        .await.expect("couldn't create a loan");
    assert_eq!(borrow_result, repo::BorrowResult::Granted);

    let mut growth_tx = dicks.begin_growth(USER_ID, &CHAT_ID_KIND.into())
        .await.expect("couldn't begin a growth");
    let chat_id = growth_tx.key().chat_id;
    let mut attempt = growth_tx.attempt()
        .await.expect("couldn't start an attempt");

    let ctx = ctx_internal(chat_id, &mut attempt, &dick_id, change_intent_positive_increment);
    assert_eq!(perk.apply(ctx).await.expect("couldn't apply the perk").change.0.value(), -1);
    let debt = repo::Loans::get_active_loan_internal_for_update(&mut attempt, USER_ID, chat_id)
        .await.expect("couldn't fetch the active loan")
        .expect("loan must be found")
        .debt;
    assert_eq!(debt, Debt::new(9));

    let ctx = ctx_internal(chat_id, &mut attempt, &dick_id, change_intent_positive_increment_small);
    assert_eq!(perk.apply(ctx).await.expect("couldn't apply the perk").change.0.value(), 0);
    let ctx = ctx_internal(chat_id, &mut attempt, &dick_id, change_intent_negative_increment);
    assert_eq!(perk.apply(ctx).await.expect("couldn't apply the perk").change.0.value(), 0);
    let debt = repo::Loans::get_active_loan_internal_for_update(&mut attempt, USER_ID, chat_id)
        .await.expect("couldn't fetch the active loan")
        .expect("loan must be found")
        .debt;
    assert_eq!(debt, Debt::new(9));

    // nothing is kept unless the growth is
    attempt.rollback().await.expect("couldn't roll the attempt back");
    growth_tx.rollback().await.expect("couldn't roll the growth back");
    let debt = loans.get_active_loan(USER_ID, &CHAT_ID_KIND)
        .await.expect("couldn't fetch the active loan")
        .expect("loan must be found")
        .debt;
    assert_eq!(debt, Debt::new(10));
}

#[tokio::test]
async fn streak_is_worth_nothing_on_the_first_day() {
    let db = fresh_db().await;
    let mut conn = db.acquire().await.expect("couldn't acquire a connection");
    let perk = streak_perk();
    let dick_id = DickId(USER_ID, CHAT_ID_KIND);
    let intent = ChangeIntent { current_length: Length::new(0), base_increment: LengthIncrement::new(10).into() };

    let outcome = perk.apply(ctx(&mut conn, &dick_id, intent)).await.expect("couldn't apply the perk");
    assert_eq!(outcome.change.0.value(), 0);
    let state = outcome.state.expect("the first day must be remembered");
    assert_eq!(state, stored(1, 1, today()));
}

#[tokio::test]
async fn every_grade_reached_adds_a_centimetre_whatever_the_roll() {
    let db = fresh_db().await;
    let mut conn = db.acquire().await.expect("couldn't acquire a connection");
    let perk = streak_perk();
    let dick_id = DickId(USER_ID, CHAT_ID_KIND);
    let yesterday = today().pred_opt().expect("a valid date");
    let stored_streak = stored(2, 2, yesterday);

    let gain = ChangeIntent { current_length: Length::new(0), base_increment: LengthIncrement::new(10).into() };
    let outcome = perk.apply(PerkContext { state: Some(&stored_streak), ..ctx(&mut conn, &dick_id, gain) }).await.expect("couldn't apply the perk");
    // the third day in a row has reached the grades of the second and the third
    assert_eq!(outcome.change.0.value(), 2);
    assert_eq!(outcome.state.expect("the streak must be remembered"), stored(3, 3, today()));

    let loss = ChangeIntent { current_length: Length::new(0), base_increment: SignedLengthChange::new(-10).into() };
    let outcome = perk.apply(PerkContext { state: Some(&stored_streak), ..ctx(&mut conn, &dick_id, loss) }).await.expect("couldn't apply the perk");
    assert_eq!(outcome.change.0.value(), 2, "a shrink must be softened by the same centimetres");
}

#[tokio::test]
async fn the_note_names_the_next_grade_until_the_last_one() {
    let db = fresh_db().await;
    let mut conn = db.acquire().await.expect("couldn't acquire a connection");
    let perk = streak_perk();
    let dick_id = DickId(USER_ID, CHAT_ID_KIND);
    let yesterday = today().pred_opt().expect("a valid date");
    let intent = ChangeIntent { current_length: Length::new(0), base_increment: LengthIncrement::new(10).into() };

    let before_last = stored(2, 2, yesterday);
    let outcome = perk.apply(PerkContext { state: Some(&before_last), ..ctx(&mut conn, &dick_id, intent) }).await.expect("couldn't apply the perk");
    let note = outcome.note.expect("a streak must be noted").to_string();
    assert_eq!(note, "3 days in a row; +3 from day 5");

    let after_last = stored(4, 4, yesterday);
    let outcome = perk.apply(PerkContext { state: Some(&after_last), ..ctx(&mut conn, &dick_id, intent) }).await.expect("couldn't apply the perk");
    let note = outcome.note.expect("a streak must be noted").to_string();
    assert_eq!(note, "5 days in a row");
}

#[tokio::test]
async fn a_long_streak_stops_growing_at_the_last_grade() {
    let db = fresh_db().await;
    let mut conn = db.acquire().await.expect("couldn't acquire a connection");
    let perk = streak_perk();
    let dick_id = DickId(USER_ID, CHAT_ID_KIND);
    let yesterday = today().pred_opt().expect("a valid date");
    let stored_streak = stored(99, 99, yesterday);
    let intent = ChangeIntent { current_length: Length::new(0), base_increment: LengthIncrement::new(10).into() };

    let outcome = perk.apply(PerkContext { state: Some(&stored_streak), ..ctx(&mut conn, &dick_id, intent) }).await.expect("couldn't apply the perk");
    assert_eq!(outcome.change.0.value(), 3);
    assert_eq!(outcome.state.expect("the streak must be remembered"), stored(100, 100, today()));
}

#[tokio::test]
async fn a_second_growth_the_same_day_keeps_the_streak_where_it_is() {
    let db = fresh_db().await;
    let mut conn = db.acquire().await.expect("couldn't acquire a connection");
    let perk = streak_perk();
    let dick_id = DickId(USER_ID, CHAT_ID_KIND);
    let stored_streak = stored(3, 5, today());
    let intent = ChangeIntent { current_length: Length::new(0), base_increment: LengthIncrement::new(10).into() };

    let outcome = perk.apply(PerkContext { state: Some(&stored_streak), ..ctx(&mut conn, &dick_id, intent) }).await.expect("couldn't apply the perk");
    assert_eq!(outcome.change.0.value(), 2, "the extra attempt is paid the same bonus");
    assert_eq!(outcome.state.expect("the streak must be remembered"), stored(3, 5, today()));
}

#[tokio::test]
async fn a_missed_day_starts_the_streak_over_but_keeps_the_record() {
    let db = fresh_db().await;
    let mut conn = db.acquire().await.expect("couldn't acquire a connection");
    let perk = streak_perk();
    let dick_id = DickId(USER_ID, CHAT_ID_KIND);
    let long_ago = today().pred_opt().and_then(|d| d.pred_opt()).expect("a valid date");
    let stored_streak = stored(7, 7, long_ago);
    let intent = ChangeIntent { current_length: Length::new(0), base_increment: LengthIncrement::new(10).into() };

    let outcome = perk.apply(PerkContext { state: Some(&stored_streak), ..ctx(&mut conn, &dick_id, intent) }).await.expect("couldn't apply the perk");
    assert_eq!(outcome.change.0.value(), 0);
    assert_eq!(outcome.state.expect("the streak must be remembered"), stored(1, 7, today()));
}

#[tokio::test]
async fn a_dick_of_the_day_award_is_not_a_day_of_playing() {
    let db = fresh_db().await;
    let mut conn = db.acquire().await.expect("couldn't acquire a connection");
    let perk = streak_perk();
    let dick_id = DickId(USER_ID, CHAT_ID_KIND);
    let yesterday = today().pred_opt().expect("a valid date");
    let stored_streak = stored(2, 2, yesterday);
    let intent = ChangeIntent { current_length: Length::new(0), base_increment: LengthIncrement::new(10).into() };

    let outcome = perk.apply(PerkContext {
        state: Some(&stored_streak),
        source: ChangeSource::DickOfDay,
        ..ctx(&mut conn, &dick_id, intent)
    }).await.expect("couldn't apply the perk");
    assert_eq!(outcome.change.0.value(), 0);
    assert!(outcome.state.is_none(), "an award must not advance the streak");
}

/// A blob that doesn't read as a streak, from an older shape or from nobody, starts the streak over
/// rather than failing the growth.
#[tokio::test]
async fn a_stored_streak_that_cant_be_read_starts_over() {
    let db = fresh_db().await;
    let mut conn = db.acquire().await.expect("couldn't acquire a connection");
    let dick_id = DickId(USER_ID, CHAT_ID_KIND);
    let unreadable = serde_json::json!({ "days": 7 });
    let intent = ChangeIntent { current_length: Length::new(0), base_increment: LengthIncrement::new(10).into() };

    let outcome = streak_perk().apply(PerkContext { state: Some(&unreadable), ..ctx(&mut conn, &dick_id, intent) })
        .await.expect("couldn't apply the perk");
    assert_eq!(outcome.change.0.value(), 0);
    assert_eq!(outcome.state.expect("the streak must be remembered"), stored(1, 1, today()));
}

/// `/stats` shows the current streak and the longest one, and nothing for a streak it can't read.
#[test]
fn the_stats_show_the_streak_and_its_record() {
    let perk = streak_perk();
    let line = perk.stats_line(Some(&stored(3, 5, today())), &LANG_CODE);
    let expected = rust_i18n::t!("commands.stats.streak", locale = "en", current = 3, max = 5);
    assert_eq!(line.as_deref(), Some(expected.as_ref()));
    assert_eq!(perk.stats_line(Some(&serde_json::json!({ "days": 7 })), &LANG_CODE), None);
    assert_eq!(perk.stats_line(None, &LANG_CODE), None);
}

#[test]
fn the_streak_is_off_without_grades() {
    let without_grades = StreakPerk {
        grades: "".parse().expect("couldn't parse the grades"),
    };
    assert!(!without_grades.enabled());

    assert!(streak_perk().enabled());
}

static LANG_CODE: LazyLock<LanguageCode> = LazyLock::new(|| LanguageCode::new("en".to_owned()));

/// Grades on the second, third and fifth days, so every case is a few days away.
fn streak_perk() -> StreakPerk {
    StreakPerk {
        grades: "2,3,5".parse().expect("couldn't parse the grades"),
    }
}

fn stored(streak: u32, max: u32, last_grow: NaiveDate) -> JsonValue {
    let state = StreakState {
        streak: DaysCount::new(streak),
        max: DaysCount::new(max),
        last_grow,
    };
    serde_json::to_value(state).expect("a streak must serialize")
}

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 8, 17).expect("a valid date")
}

/// A growth with nothing remembered about it, which is what both of the stateless perks get.
fn ctx<'a>(conn: &'a mut PgConnection, dick_id: &'a DickId, intent: ChangeIntent) -> PerkContext<'a> {
    ctx_internal(InternalChatId::new(1), conn, dick_id, intent)
}

fn ctx_internal<'a>(
    chat_id: InternalChatId,
    conn: &'a mut PgConnection,
    dick_id: &'a DickId,
    intent: ChangeIntent,
) -> PerkContext<'a> {
    PerkContext {
        dick_id, chat_id, intent, source: ChangeSource::Growth, state: None,
        today: today(), lang_code: &LANG_CODE, conn,
    }
}
