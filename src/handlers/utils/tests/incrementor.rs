use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use domain_types::literal;
use itertools::Itertools;
use rust_i18n::t;
use sqlx::{Pool, Postgres};
use crate::config::IncrementorConfig;
use crate::domain::objects::DickOfDayResult;
use crate::domain::primitives::{Debt, DaysCount, LanguageCode, LengthChange, PayoutRatio, PerkId, PerkName, PerkNote};
use crate::domain::primitives::{Ratio, SignedLengthChange};
use crate::handlers::perks::{AnyPerk, LoanPayoutPerk};
use crate::handlers::utils::{AdditionalChange, Incrementor, Perk, PerkContext, PerkOutcome};
use crate::repo;
use crate::repo::GrowthTx;
use crate::repo::test::{create_dick, create_user, fresh_db, move_growths_to_yesterday, set_length, CHAT_ID, CHAT_ID_KIND, UID, USER_ID};
use super::{get_base_increment, Increment, PerkEffect};

#[test]
fn test_gen_increment() {
    let increments: Vec<i32> = (0..100)
        .map(|_| get_base_increment(-5..=10, literal!(Ratio = 0.5)))
        .collect();
    assert!(increments.iter().any(|n| n > &0));
    assert!(increments.iter().any(|n| n < &0));
    assert!(increments.iter().all(|n| n != &0));
    assert!(increments.iter().all(|n| n <= &10));
    assert!(increments.iter().all(|n| n >= &-5));
}

#[test]
fn test_gen_increment_with_positive_range() {
    let increments: Vec<i32> = (0..100)
        .map(|_| get_base_increment(5..=10, literal!(Ratio = 0.5)))
        .collect();
    assert!(increments.iter().all(|n| n <= &10));
    assert!(increments.iter().all(|n| n >= &5));
}

#[tokio::test]
async fn test_incrementor() {
    let db = fresh_db().await;
    let dicks = repo::Dicks::new(db.clone(), Default::default());
    let incr = incrementor(&db, IncrementorConfig {
        growth_range: -1..=1,
        grow_shrink_ratio: literal!(Ratio = 0.5),
        newcomers_grace_days: DaysCount::new(1),
        dod_bonus_range: 1..=2,
        perks: Default::default(),
    });

    test_growth_increment_base(&incr, &dicks).await;
    test_dod_increment_base(&incr, &dicks).await;
    test_with_perks(&incr, &dicks).await;
    test_perks_cannot_cancel_growth(&incr, &dicks).await;
    test_perks_cannot_cancel_dod(&incr, &dicks).await;
    test_perk_with_overflow(&incr, &dicks).await;
    test_failing_perk(&incr, &dicks).await;
}

/// Only the perks that are on get an id, the one stored for their name, and a restart finds the
/// same ids.
#[tokio::test]
async fn the_perks_that_are_on_are_registered_under_their_stored_ids() {
    let db = fresh_db().await;
    let perk_states = repo::PerkStates::new(db.clone());
    let perks = || vec![TestPerk::Add(1), TestPerk::Off, TestPerk::Add(2)];

    let first = Incrementor::new(IncrementorConfig::default(), &perk_states, perks())
        .await.expect("couldn't set up the perks");
    let stored = sqlx::query!(
            r#"SELECT name AS "name: PerkName", id AS "id: PerkId" FROM Perks
                WHERE name IN ('add-perk-1', 'add-perk-2') ORDER BY name"#)
        .fetch_all(&db)
        .await.expect("couldn't read the perks")
        .into_iter()
        .map(|row| (row.name, row.id))
        .collect::<Vec<_>>();
    assert_eq!(registered(&first), stored);

    let restarted = Incrementor::new(IncrementorConfig::default(), &perk_states, perks())
        .await.expect("couldn't set up the perks again");
    assert_eq!(registered(&restarted), stored);
}

/// The answer names each perk that changed the growth, with its note, and says nothing of the perks
/// when none did.
#[test]
fn the_answer_names_the_perks_that_changed_the_growth() {
    let base = LengthChange::signed(3);
    assert_eq!(Increment::of_base(base).perks_part_of_answer("en"), "");

    let effect = PerkEffect { change: SignedLengthChange::new(2), note: Some(PerkNote::new("4 days".to_owned())) };
    let increment = Increment {
        base,
        by_perks: [(literal!(PerkName = "streak"), effect)].into_iter().collect(),
        total: LengthChange::signed(5),
    };
    let expected = format!("\n\n{}:\n— {} (+2, 4 days)",
        t!("titles.perks.top_line", locale = "en"), t!("titles.perks.streak.name", locale = "en"));
    assert_eq!(increment.perks_part_of_answer("en"), expected);
}

#[tokio::test]
async fn a_reroll_takes_back_what_the_perks_wrote() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;
    let dicks = repo::Dicks::new(db.clone(), Default::default());
    let config = IncrementorConfig {
        growth_range: 3..=3,
        grow_shrink_ratio: literal!(Ratio = 1.0),
        newcomers_grace_days: DaysCount::new(0),
        dod_bonus_range: 1..=1,
        perks: Default::default(),
    };

    // the payout cancels the whole roll out, so every attempt pays and is rolled back
    let loans = take_loan(&db, literal!(PayoutRatio = 0.9)).await;
    let mut incr = incrementor(&db, config.clone());
    incr.set_perks(vec![AnyPerk::LoanPayout(LoanPayoutPerk)]);
    move_growths_to_yesterday(&db).await;
    let mut growth_tx = begin(&dicks).await;
    let increment = incr.growth_increment(&mut growth_tx, DaysCount::new(10), &LanguageCode::default()).await;
    growth_tx.commit_growth(increment.total)
        .await.expect("couldn't commit the growth");
    assert_eq!(increment.total.value(), 3);
    assert_eq!(debt_of(&loans).await, 10);

    // half of the roll is paid, so the first attempt is kept and pays once
    let loans = take_loan(&db, literal!(PayoutRatio = 0.5)).await;
    let config = IncrementorConfig { growth_range: 4..=4, ..config };
    let mut incr = incrementor(&db, config);
    incr.set_perks(vec![AnyPerk::LoanPayout(LoanPayoutPerk)]);
    move_growths_to_yesterday(&db).await;
    let mut growth_tx = begin(&dicks).await;
    let increment = incr.growth_increment(&mut growth_tx, DaysCount::new(10), &LanguageCode::default()).await;
    growth_tx.commit_growth(increment.total)
        .await.expect("couldn't commit the growth");
    assert_eq!(increment.total.value(), 2);
    assert_eq!(debt_of(&loans).await, 8);
}

/// A growth locks the dick and then the loan, and `Loans::borrow` does the same, so the two can
/// run at once without waiting for each other and without losing either change.
#[tokio::test]
async fn a_growth_and_a_borrowing_do_not_deadlock() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;
    let dicks = repo::Dicks::new(db.clone(), Default::default());
    let loans = take_loan(&db, literal!(PayoutRatio = 0.5)).await;
    let mut incr = incrementor(&db, IncrementorConfig {
        growth_range: 4..=4,
        grow_shrink_ratio: literal!(Ratio = 1.0),
        newcomers_grace_days: DaysCount::new(0),
        dod_bonus_range: 1..=1,
        perks: Default::default(),
    });
    incr.set_perks(vec![AnyPerk::LoanPayout(LoanPayoutPerk)]);
    // borrowing has just brought the length back to zero, and a loan needs a negative one
    set_length(&db, UID, CHAT_ID, -10).await;
    move_growths_to_yesterday(&db).await;

    // the growth holds the dick and the loan, and the borrowing has to queue behind it
    let mut growth_tx = begin(&dicks).await;
    let increment = incr.growth_increment(&mut growth_tx, DaysCount::new(10), &LanguageCode::default()).await;
    let borrowing = tokio::spawn({
        let loans = loans.clone();
        async move { loans.borrow(USER_ID, &CHAT_ID_KIND, Debt::new(5)).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!borrowing.is_finished(), "the borrowing must wait for the growth that holds the dick");

    let grown = growth_tx.commit_growth(increment.total)
        .await.expect("couldn't commit the growth");
    let borrowed = tokio::time::timeout(std::time::Duration::from_secs(10), borrowing)
        .await.expect("the borrowing must go on once the growth is committed")
        .expect("the borrowing must not panic")
        .expect("couldn't refinance the loan");

    assert!(grown.is_some());
    assert_eq!(borrowed, repo::BorrowResult::Granted);
    // ten owed, two paid out of the growth, five more borrowed
    assert_eq!(debt_of(&loans).await, 13);
}

/// Replaces the loan of the dick with a new one of ten.
async fn take_loan(db: &Pool<Postgres>, payout_ratio: PayoutRatio) -> repo::Loans {
    sqlx::query!("DELETE FROM Loans")
        .execute(db)
        .await.expect("couldn't remove the old loans");
    set_length(db, UID, CHAT_ID, -10).await;
    let loans = repo::Loans::new(db.clone(), &crate::config::AppConfig {
        loan_payout_ratio: payout_ratio,
        ..Default::default()
    });
    loans.borrow(USER_ID, &CHAT_ID_KIND, Debt::new(10))
        .await.expect("couldn't apply for a loan");
    loans
}

async fn debt_of(loans: &repo::Loans) -> Debt {
    loans.get_active_loan(USER_ID, &CHAT_ID_KIND)
        .await.expect("couldn't fetch the loan")
        .expect("the loan must be present")
        .debt
}

/// The perks of the incrementor with their ids, by name.
fn registered(incr: &Incrementor<TestPerk>) -> Vec<(PerkName, PerkId)> {
    incr.perks.iter()
        .map(|registered| (registered.perk.name(), registered.id))
        .sorted()
        .collect()
}

fn incrementor<P>(db: &Pool<Postgres>, config: IncrementorConfig) -> Incrementor<P> {
    Incrementor {
        config,
        perk_states: repo::PerkStates::new(db.clone()),
        perks: Arc::default()
    }
}

async fn begin(dicks: &repo::Dicks) -> GrowthTx {
    dicks.begin_growth(USER_ID, &CHAT_ID_KIND.into())
        .await.expect("couldn't begin a growth")
}


async fn test_growth_increment_base(incr: &Incrementor<TestPerk>, dicks: &repo::Dicks) {
    let lang_code = LanguageCode::default();
    for _ in 0..100 {
        let mut growth_tx = begin(dicks).await;
        let val = incr.growth_increment(&mut growth_tx, DaysCount::new(1), &lang_code).await;
        assert_eq!(val.base, val.total);
        assert_ne!(val.base.value(), 0);
        assert!(val.base.value() >= -1);
        assert!(val.base.value() <= 1);
    }

    for _ in 0..100 {
        let mut growth_tx = begin(dicks).await;
        let val = incr.growth_increment(&mut growth_tx, DaysCount::new(0), &lang_code).await;
        assert_eq!(val.base, val.total);
        assert!(val.base.value() > 0);
    }
}

async fn test_dod_increment_base(incr: &Incrementor<TestPerk>, dicks: &repo::Dicks) {
    let lang_code = LanguageCode::default();
    for _ in 0..100 {
        let mut growth_tx = begin(dicks).await;
        let val = incr.dod_increment(&mut growth_tx, &lang_code).await;
        assert_eq!(val.base, val.total);
        assert!(val.base.value() == 1 || val.base.value() == 2);
    }
}

async fn test_with_perks(incr: &Incrementor<TestPerk>, dicks: &repo::Dicks) {
    let mut incr = incr.clone();
    let perk_plus2 = TestPerk::Add(2);
    let perk_minus1 = TestPerk::Add(-1);
    incr.set_perks(vec![perk_plus2.clone(), perk_minus1.clone()]);
    let lang_code = LanguageCode::default();

    macro_rules! assertions {
        ($val:ident) => {
            assert_eq!($val.total.value() - $val.base.value(), 1);
            assert_eq!($val.by_perks[&perk_plus2.name()].change, 2);
            assert_eq!($val.by_perks[&perk_minus1.name()].change, -1);
        };
    }

    for _ in 0..100 {
        let mut growth_tx = begin(dicks).await;
        let growth_val = incr.growth_increment(&mut growth_tx, DaysCount::new(1), &lang_code).await;
        assertions!(growth_val);
        let mut growth_tx = begin(dicks).await;
        let dod_val = incr.dod_increment(&mut growth_tx, &lang_code).await;
        assertions!(dod_val);
    }
}

async fn test_failing_perk(incr: &Incrementor<TestPerk>, dicks: &repo::Dicks) {
    let mut incr = incr.clone();
    incr.set_perks(vec![TestPerk::Add(2), TestPerk::Failing]);

    let mut growth_tx = begin(dicks).await;
    let increment = incr.dod_increment(&mut growth_tx, &LanguageCode::default()).await;
    assert_eq!(increment.base, increment.total);
    assert!(increment.by_perks.is_empty());

    let result = growth_tx.commit_dod(increment.total)
        .await.expect("the growth must still be usable after a perk failed");
    assert!(matches!(result, DickOfDayResult::NoDick | DickOfDayResult::Chosen(_)));
}

async fn test_perk_with_overflow(incr: &Incrementor<TestPerk>, dicks: &repo::Dicks) {
    let mut incr = incr.clone();
    // lengths are i64 now, so only an i64 overflow triggers the fallback
    incr.set_perks(vec![TestPerk::Add(i64::MAX)]);

    let mut growth_tx = begin(dicks).await;
    let increment = incr.dod_increment(&mut growth_tx, &LanguageCode::default()).await;
    assert_eq!(increment.base, increment.total);
    assert!(increment.by_perks.is_empty());
}

async fn test_perks_cannot_cancel_growth(incr: &Incrementor<TestPerk>, dicks: &repo::Dicks) {
    let mut incr = incr.clone();
    incr.config.growth_range = 1..=1;
    incr.set_perks(vec![TestPerk::Add(-1)]);
    let mut growth_tx = begin(dicks).await;
    let positive = incr.growth_increment(&mut growth_tx, DaysCount::new(0), &LanguageCode::default()).await;
    assert_eq!(positive.base.value(), 1);
    assert_eq!(positive.total.value(), 1);

    incr.config.growth_range = -1..=-1;
    incr.config.grow_shrink_ratio = literal!(Ratio = 0.0);
    incr.set_perks(vec![TestPerk::Add(1)]);
    let mut growth_tx = begin(dicks).await;
    let negative = incr.growth_increment(&mut growth_tx, DaysCount::new(2), &LanguageCode::default()).await;
    assert_eq!(negative.base.value(), -1);
    assert_eq!(negative.total.value(), -1);

    incr.config.growth_range = 1..=1;
    let (perk, calls) = TestPerk::cancel_first(3);
    incr.set_perks(vec![perk]);
    let mut growth_tx = begin(dicks).await;
    let rerolled = incr.growth_increment(&mut growth_tx, DaysCount::new(0), &LanguageCode::default()).await;
    assert_eq!(rerolled.total.value(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 4);
}

async fn test_perks_cannot_cancel_dod(incr: &Incrementor<TestPerk>, dicks: &repo::Dicks) {
    let mut incr = incr.clone();
    incr.config.dod_bonus_range = 1..=1;
    incr.set_perks(vec![TestPerk::Add(-1)]);
    let mut growth_tx = begin(dicks).await;
    let cancelled = incr.dod_increment(&mut growth_tx, &LanguageCode::default()).await;
    assert_eq!(cancelled.base.value(), 1);
    assert_eq!(cancelled.total.value(), 1);

    let (perk, calls) = TestPerk::cancel_first(3);
    incr.set_perks(vec![perk]);
    let mut growth_tx = begin(dicks).await;
    let rerolled = incr.dod_increment(&mut growth_tx, &LanguageCode::default()).await;
    assert_eq!(rerolled.total.value(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 4);
}

#[derive(Clone)]
enum TestPerk {
    Add(i64),
    /// Cancels the base increment out completely on its first `times` calls and does nothing after.
    CancelFirst { times: usize, calls: Arc<AtomicUsize> },
    /// Runs a query that fails, which poisons a Postgres transaction unless it is rolled back.
    Failing,
    /// Switched off by its own settings.
    Off,
}

impl TestPerk {
    fn cancel_first(times: usize) -> (Self, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (Self::CancelFirst { times, calls: Arc::clone(&calls) }, calls)
    }
}

impl Perk for TestPerk {
    fn name(&self) -> PerkName {
        match self {
            Self::Add(value) => PerkName::of(format!("add-perk-{value}")).expect("a valid perk name"),
            Self::CancelFirst { times, .. } => PerkName::of(format!("cancel-first-{times}")).expect("a valid perk name"),
            Self::Failing => literal!(PerkName = "failing"),
            Self::Off => literal!(PerkName = "off"),
        }
    }

    async fn apply(&self, ctx: PerkContext<'_>) -> anyhow::Result<PerkOutcome> {
        let change = match self {
            Self::Add(value) => *value,
            Self::CancelFirst { times, calls } if calls.fetch_add(1, Ordering::SeqCst) < *times =>
                -ctx.intent.base_increment.value(),
            Self::CancelFirst { .. } | Self::Off => 0,
            Self::Failing => {
                sqlx::query("SELECT * FROM there_is_no_such_table")
                    .execute(ctx.conn)
                    .await?;
                0
            },
        };
        Ok(AdditionalChange(LengthChange::signed(change)).into())
    }

    fn enabled(&self) -> bool {
        !matches!(self, Self::Off)
    }
}
