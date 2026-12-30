use domain_types::literal;
use domain_types::traits::SaturatingInto;
use rust_i18n::t;
use sqlx::{Pool, Postgres};
use crate::config::{AppConfig, BattlesFeatureToggles, FeatureToggles};
use crate::domain::primitives::{Bet, Debt, DisplayName, LanguageCode, PayoutRatio};
use crate::repo;
use crate::repo::test::{fresh_db, length_of, repos, seed_two_players, set_length, user_id};
use crate::repo::test::{CHAT_ID, CHAT_ID_KIND, NAME, OPPONENT_NAME, OPPONENT_UID, UID, USER_ID};
use super::super::shared::UserInfo;
use super::{fight, pvp_impl_attack, BattleOutcome, BattleParams};

const BET: Bet = Bet::new(50);

#[tokio::test]
async fn the_winner_takes_the_bet_from_the_loser() {
    let db = fresh_db().await;
    seed_two_players(&db, 100, 100).await;
    for (winner, loser, expected) in [(UID, OPPONENT_UID, (150, 50)), (OPPONENT_UID, UID, (50, 150))] {
        set_length(&db, UID, CHAT_ID, 100).await;
        set_length(&db, OPPONENT_UID, CHAT_ID, 100).await;

        let result = fight(&params(&db, Default::default()), user_id(winner), user_id(loser), &opponent(), BET)
            .await.expect("couldn't fight");
        assert_eq!(lengths(&db).await, expected);
        let winner_name = if winner == UID { NAME } else { OPPONENT_NAME };
        let alert = t!("commands.pvp.results.alert", locale = "en",
            winner_name = winner_name, winner_length = 150, loser_length = 50, bet = BET);
        assert_eq!(result.alert, alert);
    }
}

/// With the stats and the whole top on, the result says where both players stand now and that the
/// loser's streak is gone.
#[tokio::test]
async fn the_result_tells_the_places_and_the_lost_streak() {
    let db = fresh_db().await;
    seed_two_players(&db, 100, 100).await;
    let config = AppConfig { features: FeatureToggles { top_unlimited: true, ..Default::default() }, ..Default::default() };
    let p = BattleParams {
        repos: repo::Repositories::new(&db, &config, Default::default()),
        features: BattlesFeatureToggles { show_stats: true, ..Default::default() },
        ..params(&db, Default::default())
    };
    for _ in 0..2 {
        fight(&p, user_id(OPPONENT_UID), user_id(UID), &opponent(), BET)
            .await.expect("couldn't fight");
    }
    set_length(&db, UID, CHAT_ID, 160).await;

    let result = fight(&p, user_id(UID), user_id(OPPONENT_UID), &opponent(), BET)
        .await.expect("couldn't fight");
    let name = |name: &str| DisplayName::new(name.to_owned()).escaped();
    let first = t!("commands.pvp.results.position.winner", locale = "en", name = name(NAME), pos = 1);
    let second = t!("commands.pvp.results.position.loser", locale = "en", name = name(OPPONENT_NAME), pos = 2);
    assert!(result.text.contains(&format!("{first}\n{second}")), "{}", result.text);
    let lost = t!("commands.pvp.results.stats.lost_win_streak", locale = "en", lost_win_streak = 2);
    assert!(result.text.ends_with(lost.as_ref()), "{}", result.text);
}

#[tokio::test]
async fn an_initiator_short_of_the_bet_ends_the_offer() {
    let db = fresh_db().await;
    seed_two_players(&db, 10, 100).await;

    let outcome = attack(&db, Default::default()).await;
    assert!(matches!(outcome, BattleOutcome::InitiatorShort(_)));
    assert_eq!(lengths(&db).await, (10, 100));
}

/// With the check, an acceptor short of the bet leaves the offer open for someone else. Without it,
/// the acceptor may go below zero, so the battle is fought either way, and the bet only changes
/// hands.
#[tokio::test]
async fn an_acceptor_short_of_the_bet_fights_only_without_the_check() {
    let db = fresh_db().await;
    seed_two_players(&db, 100, 10).await;

    let outcome = attack(&db, checking_the_acceptor()).await;
    assert!(matches!(outcome, BattleOutcome::AcceptorShort(_)));
    assert_eq!(lengths(&db).await, (100, 10));

    let outcome = attack(&db, Default::default()).await;
    assert!(matches!(outcome, BattleOutcome::Fought(_)));
    let lengths = lengths(&db).await;
    assert!([(150, -40), (50, 60)].contains(&lengths), "{lengths:?} isn't the bet changing hands");
}

/// The winner's loan takes its share of the award, which is the payout ratio of it.
#[tokio::test]
async fn the_winners_loan_takes_its_share_of_the_award() {
    let db = fresh_db().await;
    seed_two_players(&db, 0, 100).await;
    take_loan(&db, Debt::new(100), literal!(PayoutRatio = 0.1)).await;
    set_length(&db, UID, CHAT_ID, 100).await;

    let result = fight(&params(&db, Default::default()), USER_ID, user_id(OPPONENT_UID), &opponent(), BET)
        .await.expect("couldn't fight");
    assert_eq!(lengths(&db).await, (145, 50));
    assert_eq!(debt(&db).await, Some(Debt::new(95)));
    let withheld = t!("commands.pvp.results.withheld", locale = "en", payout = 5);
    assert!(result.text.contains(withheld.as_ref()));
}

/// A share larger than the debt takes only the debt, and the loan is paid off.
#[tokio::test]
async fn the_winners_loan_takes_no_more_than_the_debt() {
    let db = fresh_db().await;
    seed_two_players(&db, 0, 100).await;
    take_loan(&db, Debt::new(10), literal!(PayoutRatio = 0.5)).await;
    set_length(&db, UID, CHAT_ID, 100).await;

    fight(&params(&db, Default::default()), USER_ID, user_id(OPPONENT_UID), &opponent(), BET)
        .await.expect("couldn't fight");
    assert_eq!(lengths(&db).await, (140, 50));
    assert_eq!(debt(&db).await, None);
}

async fn attack(db: &Pool<Postgres>, features: BattlesFeatureToggles) -> BattleOutcome {
    pvp_impl_attack(params(db, features), USER_ID, opponent(), BET)
        .await.expect("couldn't attack")
}

fn params(db: &Pool<Postgres>, features: BattlesFeatureToggles) -> BattleParams {
    BattleParams {
        repos: repos(db),
        features,
        chat_id: CHAT_ID_KIND.into(),
        lang_code: LanguageCode::default(),
    }
}

fn checking_the_acceptor() -> BattlesFeatureToggles {
    BattlesFeatureToggles { check_acceptor_length: true, ..Default::default() }
}

fn opponent() -> UserInfo {
    UserInfo {
        uid: user_id(OPPONENT_UID),
        name: DisplayName::new(OPPONENT_NAME.to_owned()),
    }
}

/// The lengths of the initiator and the opponent, in that order.
async fn lengths(db: &Pool<Postgres>) -> (i64, i64) {
    (length_of(db, UID, CHAT_ID).await, length_of(db, OPPONENT_UID, CHAT_ID).await)
}

/// A loan of the initiator, taken the only way there is: from below zero.
async fn take_loan(db: &Pool<Postgres>, debt: Debt, loan_payout_ratio: PayoutRatio) {
    let length: i64 = debt.saturating_into();
    set_length(db, UID, CHAT_ID, -length).await;
    let config = AppConfig { loan_payout_ratio, ..Default::default() };
    let result = repo::Loans::new(db.clone(), &config)
        .borrow(USER_ID, &CHAT_ID_KIND, debt)
        .await.expect("couldn't take a loan");
    assert_eq!(result, repo::BorrowResult::Granted);
}

async fn debt(db: &Pool<Postgres>) -> Option<Debt> {
    repos(db).loans.get_active_loan(USER_ID, &CHAT_ID_KIND)
        .await.expect("couldn't fetch the loan")
        .map(|loan| loan.debt)
}
