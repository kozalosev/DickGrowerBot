use num_traits::ToPrimitive;
use sqlx::{Pool, Postgres};
use crate::config::FeatureToggles;
use crate::domain::objects::{DickOfDayResult, GrowthResult};
use crate::domain::primitives::{Bet, DaysCount, Length, LengthChange, Limit, Offset, Position, UserId};
use crate::domain::primitives::chat::{ChatIdKind, ChatIdPartiality};
use crate::repo;
use crate::repo::DickOfDayIntentStatus;
use crate::repo::test::{bonus_attempts_of, fresh_db, get_chat_id_and_dicks, internal_chat_id, repos, seed_aged_dick, user_id, CHAT_ID_KIND, NAME, UID, USER_ID};

const INACTIVITY_DAYS: DaysCount = DaysCount::new(7);

fn increment_of(value: i64) -> LengthChange {
    LengthChange::signed(value)
}

/// Crowns `user_id` and insists the election went through.
async fn elect(
    dicks: &repo::Dicks,
    chat_id: &ChatIdPartiality,
    user_id: UserId,
    increment: i64,
) -> GrowthResult {
    let status = dicks.begin_dod(chat_id, user_id)
        .await.expect("couldn't begin the election");
    let DickOfDayIntentStatus::Vacant(growth_tx) = status else {
        panic!("the day was already won")
    };
    let result = growth_tx.commit_dod(increment_of(increment))
        .await.expect("couldn't elect a winner");
    match result {
        DickOfDayResult::Chosen(growth) => growth,
        DickOfDayResult::NoDick => panic!("the winner hasn't a dick"),
    }
}

async fn set_bonus_attempts(db: &Pool<Postgres>, uid: i64, internal_chat_id: i64, attempts: i32) {
    sqlx::query!("UPDATE Dicks SET bonus_attempts = $3 WHERE uid = $1 AND chat_id = $2",
            uid, internal_chat_id, attempts)
        .execute(db)
        .await
        .expect("couldn't set bonus_attempts");
}

#[tokio::test]
async fn test_all() {
    let db = fresh_db().await;
    let dicks = repo::Dicks::new(db.clone(), Default::default());
    create_user(&db).await;

    let user_id = USER_ID;
    let chat_id = CHAT_ID_KIND;
    let chat_id_partiality = chat_id.clone().into();
    let d = dicks.get_top(&chat_id, Offset::new(0), Limit::new(1), INACTIVITY_DAYS)
        .await.expect("couldn't fetch the empty top");
    assert_eq!(d.len(), 0);

    let increment = 5;
    let growth = dicks.create_or_grow(user_id, &chat_id_partiality, increment_of(increment))
        .await
        .expect("couldn't grow a dick")
        .expect("the first growth of the day must be allowed");
    assert_eq!(growth.pos_in_top, Some(Position::new(1)));
    assert_eq!(growth.new_length, increment);
    check_top(&dicks, &chat_id, increment).await;

    let growth = elect(&dicks, &chat_id_partiality, user_id, increment).await;
    assert_eq!(growth.pos_in_top, Some(Position::new(1)));
    let new_length = 2 * increment;
    assert_eq!(growth.new_length, new_length);
    check_top(&dicks, &chat_id, new_length).await;
}

#[tokio::test]
async fn test_all_with_top_pagination_disabled() {
    let db = fresh_db().await;
    let dicks = {
        let features = FeatureToggles {
            top_unlimited: false,
            ..Default::default()
        };
        repo::Dicks::new(db.clone(), features)
    };
    create_user(&db).await;

    let user_id = USER_ID;
    let chat_id = CHAT_ID_KIND;
    let chat_id_partiality = chat_id.clone().into();
    let d = dicks.get_top(&chat_id, Offset::new(0), Limit::new(1), INACTIVITY_DAYS)
        .await.expect("couldn't fetch the empty top");
    assert_eq!(d.len(), 0);

    let increment = 5;
    let growth = dicks.create_or_grow(user_id, &chat_id_partiality, increment_of(increment))
        .await
        .expect("couldn't grow a dick")
        .expect("the first growth of the day must be allowed");
    assert_eq!(growth.pos_in_top, None);
    assert_eq!(growth.new_length, increment);
    check_top(&dicks, &chat_id, increment).await;

    let growth = elect(&dicks, &chat_id_partiality, user_id, increment).await;
    assert_eq!(growth.pos_in_top, None);
    let new_length = 2 * increment;
    assert_eq!(growth.new_length, new_length);
    check_top(&dicks, &chat_id, new_length).await;
}

#[tokio::test]
async fn test_top_page() {
    let db = fresh_db().await;
    let dicks = repo::Dicks::new(db.clone(), Default::default());
    let chat_id = CHAT_ID_KIND;
    let chat_id_partiality = chat_id.clone().into();
    let user2_name = format!("{NAME} 2");

    // create user and dick #1
    create_user(&db).await;
    create_dick(&db).await;
    // create user and dick #2
    create_user_and_dick_2(&db, &chat_id_partiality, &user2_name).await;

    let top_with_user2_only = dicks.get_top(&chat_id, Offset::new(0), Limit::new(1), INACTIVITY_DAYS)
        .await.expect("couldn't fetch the top");
    assert_eq!(top_with_user2_only.len(), 1);
    assert_eq!(top_with_user2_only[0].owner_name, user2_name);
    assert_eq!(top_with_user2_only[0].length, 1);

    let top_with_user1_only = dicks.get_top(&chat_id, Offset::new(1), Limit::new(1), INACTIVITY_DAYS)
        .await.expect("couldn't fetch the top");
    assert_eq!(top_with_user1_only.len(), 1);
    assert_eq!(top_with_user1_only[0].owner_name, NAME);
    assert_eq!(top_with_user1_only[0].length, 0);
}

#[tokio::test]
async fn test_hide_inactive_zero_length_from_top() {
    let db = fresh_db().await;
    let dicks = repo::Dicks::new(db.clone(), Default::default()); // toggle is on by default in tests
    let users = repo::Users::new(db.clone());
    let chat_id = CHAT_ID_KIND;
    let chat_id_partiality = chat_id.clone().into();

    // An active player with a positive length — always visible.
    create_user(&db).await;
    dicks.create_or_grow(USER_ID, &chat_id_partiality, increment_of(5))
        .await.expect("couldn't grow the active dick");
    let internal_chat_id = internal_chat_id(&db).await;

    // A stale, zero-length dick (settled there by the shrink job) — hidden by the toggle.
    let stale_uid = UID + 1;
    users.create_or_update(user_id(stale_uid), "stale-zero")
        .await.expect("couldn't create the stale user");
    seed_aged_dick(&db, internal_chat_id, stale_uid, 0, 10).await;

    // A fresh, zero-length dick (just created today) — must stay visible despite length = 0.
    let fresh_uid = UID + 2;
    users.create_or_update(user_id(fresh_uid), "fresh-zero")
        .await.expect("couldn't create the fresh user");
    dicks.create_or_grow(user_id(fresh_uid), &chat_id_partiality, increment_of(0))
        .await.expect("couldn't create the fresh zero-length dick");

    let top = dicks.get_top(&chat_id, Offset::new(0), Limit::new(10), INACTIVITY_DAYS)
        .await.expect("couldn't fetch the top");

    assert_eq!(top.len(), 2, "the stale zero-length dick must be hidden");
    assert_eq!(top[0].owner_name, NAME);
    assert_eq!(top[0].position, Some(Position::new(1)));
    assert_eq!(top[1].owner_name, "fresh-zero");
    assert_eq!(top[1].position, Some(Position::new(2)), "positions must renumber without a gap");
}

#[tokio::test]
async fn test_hide_inactive_zero_length_from_top_disabled() {
    let db = fresh_db().await;
    let dicks = {
        let features = FeatureToggles {
            hide_inactive_zero_length_from_top: false,
            ..Default::default()
        };
        repo::Dicks::new(db.clone(), features)
    };
    let users = repo::Users::new(db.clone());
    let chat_id = CHAT_ID_KIND;
    let chat_id_partiality = chat_id.clone().into();

    create_user(&db).await;
    dicks.create_or_grow(USER_ID, &chat_id_partiality, increment_of(5))
        .await.expect("couldn't grow the active dick");
    let internal_chat_id = internal_chat_id(&db).await;

    let stale_uid = UID + 1;
    users.create_or_update(user_id(stale_uid), "stale-zero")
        .await.expect("couldn't create the stale user");
    seed_aged_dick(&db, internal_chat_id, stale_uid, 0, 10).await;

    let top = dicks.get_top(&chat_id, Offset::new(0), Limit::new(10), INACTIVITY_DAYS)
        .await.expect("couldn't fetch the top");

    assert_eq!(top.len(), 2, "the stale zero-length dick must remain visible when the toggle is off");
}

#[tokio::test]
async fn test_pvp() {
    let db = fresh_db().await;
    let dicks = repo::Dicks::new(db.clone(), Default::default());
    let chat_id = CHAT_ID_KIND;
    let chat_id_part: &ChatIdPartiality = &chat_id.clone().into();
    let uid = USER_ID;
    {
        let enough = dicks.check_dick(&chat_id_part.kind(), uid, Bet::new(1))
            .await.expect("couldn't check the dick #1");
        assert!(!enough);
    }
    {
        create_user(&db).await;
        dicks.create_or_grow(uid, chat_id_part, increment_of(1))
            .await
            .expect("couldn't create a dick");

        let enough = dicks.check_dick(&chat_id_part.kind(), uid, Bet::new(1))
            .await.expect("couldn't check the dick #2");
        assert!(enough);
    }
    {
        let enough = dicks.check_dick(&chat_id_part.kind(), uid, Bet::new(2))
            .await.expect("couldn't check the dick #3");
        assert!(!enough);
    }
    {
        create_user_and_dick_2(&db, chat_id_part, Default::default()).await;
        let uid2 = user_id(UID + 1);
        let (gr1, gr2) = dicks.move_length(chat_id_part, uid, uid2, Bet::new(1))
            .await.expect("couldn't move the length");

        assert_eq!(gr1.new_length, 0);
        assert_eq!(gr2.new_length, 2);
        assert_eq!(gr2.pos_in_top, Some(Position::new(1)));
        assert_eq!(gr1.pos_in_top, Some(Position::new(2)));
    }
}

pub async fn create_user(db: &Pool<Postgres>) {
    let users = repo::Users::new(db.clone());
    users.create_or_update(USER_ID, NAME)
        .await.expect("couldn't create a user");
}

pub async fn create_user_and_dick_2(db: &Pool<Postgres>, chat_id: &ChatIdPartiality, name: &str) {
    create_another_user_and_dick(db, chat_id, 2, name, 1).await;
}

pub async fn create_another_user_and_dick(
    db: &Pool<Postgres>,
    chat_id: &ChatIdPartiality,
    n: u8,
    name: &str,
    increment: i64,
) {
    assert!(n > 1);
    let n = n.to_i64().expect("couldn't convert n to i64");

    let repo::Repositories { users, dicks, .. } = repos(db);
    let uid2 = user_id(UID + n - 1);
    users.create_or_update(uid2, name)
        .await.unwrap_or_else(|_| panic!("couldn't create a user #{n}"));
    dicks.create_or_grow(uid2, chat_id, increment_of(increment))
        .await.unwrap_or_else(|_| panic!("couldn't create a dick #{n}"));
}

pub async fn create_dick(db: &Pool<Postgres>) {
    let (chat_id, dicks) = get_chat_id_and_dicks(db);
    dicks.create_or_grow(USER_ID, &chat_id.into(), increment_of(0))
        .await
        .expect("couldn't create a dick");
}

pub async fn check_dick(db: &Pool<Postgres>, length: Length) {
    let (chat_id, dicks) = get_chat_id_and_dicks(db);
    let top = dicks.get_top(&chat_id, Offset::new(0), Limit::new(2), INACTIVITY_DAYS)
        .await.expect("couldn't fetch the top");
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].length, length);
    assert_eq!(top[0].owner_name, NAME);
}

async fn check_top(dicks: &repo::Dicks, chat_id: &ChatIdKind, length: i64) {
    let d = dicks.get_top(chat_id, Offset::new(0), Limit::new(1), INACTIVITY_DAYS)
        .await.expect("couldn't fetch the top again");
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].length, length);
    assert_eq!(d[0].owner_uid, USER_ID);
    assert_eq!(d[0].owner_name, NAME);
}

/// One winner a day per chat: the second election of the day names the first one's winner and
/// leaves their dick alone.
#[tokio::test]
async fn a_second_election_on_the_same_day_is_refused() {
    let db = fresh_db().await;
    let repo::Repositories { dicks, users, .. } = repos(&db);
    let chat_id = ChatIdPartiality::from(CHAT_ID_KIND);
    users.create_or_update(USER_ID, NAME).await.expect("couldn't create the user");
    dicks.create_or_grow(USER_ID, &chat_id, increment_of(5))
        .await
        .expect("couldn't create the dick")
        .expect("the first growth of the day must be allowed");

    let growth = elect(&dicks, &chat_id, USER_ID, 5).await;
    assert_eq!(growth.new_length, 10);

    let refused = dicks.begin_dod(&chat_id, USER_ID)
        .await.expect("the second election must be refused, not fail");
    let DickOfDayIntentStatus::AlreadyChosen(name) = refused else {
        panic!("the second election of the day must be refused")
    };
    assert_eq!(name.value(), NAME);

    let length = dicks.fetch_length(USER_ID, &CHAT_ID_KIND).await.expect("couldn't fetch the length");
    assert_eq!(length, 10, "a refused election must grow nobody");
}

/// The once-a-day rule itself: the growth `create_or_grow` refuses is the one it answers `None` to.
#[tokio::test]
async fn a_second_growth_on_the_same_day_is_refused() {
    let db = fresh_db().await;
    let repo::Repositories { dicks, users, .. } = repos(&db);
    users.create_or_update(USER_ID, NAME).await.expect("couldn't create the user");

    dicks.create_or_grow(USER_ID, &CHAT_ID_KIND.into(), increment_of(5))
        .await
        .expect("couldn't grow the dick")
        .expect("the first growth of the day must be allowed");

    let refused = dicks.create_or_grow(USER_ID, &CHAT_ID_KIND.into(), increment_of(5))
        .await.expect("the second growth must be refused, not fail");
    assert!(refused.is_none(), "the second growth of the day must be refused");
}

/// The other half of the rule: a bought attempt pays for a second growth, and is spent doing so.
#[tokio::test]
async fn a_bonus_attempt_pays_for_a_second_growth() {
    let db = fresh_db().await;
    let repo::Repositories { dicks, users, .. } = repos(&db);
    users.create_or_update(USER_ID, NAME).await.expect("couldn't create the user");
    dicks.create_or_grow(USER_ID, &CHAT_ID_KIND.into(), increment_of(5))
        .await
        .expect("couldn't create the dick")
        .expect("the first growth of the day must be allowed");
    let chat_id = internal_chat_id(&db).await;
    set_bonus_attempts(&db, UID, chat_id, 1).await;

    dicks.create_or_grow(USER_ID, &CHAT_ID_KIND.into(), increment_of(5))
        .await
        .expect("couldn't grow the dick")
        .expect("a bonus attempt must pay for the second growth");

    assert_eq!(bonus_attempts_of(&db, UID, chat_id).await, 0, "the attempt must be spent");
}

/// An attempt is bought to grow twice in a day, so the day's first growth must not take one. It is
/// free whatever the caller has in store.
#[tokio::test]
async fn the_first_growth_of_the_day_spends_no_bonus_attempt() {
    let db = fresh_db().await;
    let repo::Repositories { dicks, users, .. } = repos(&db);
    users.create_or_update(USER_ID, NAME).await.expect("couldn't create the user");
    dicks.create_or_grow(USER_ID, &CHAT_ID_KIND.into(), increment_of(5))
        .await
        .expect("couldn't create the dick")
        .expect("the first growth of the day must be allowed");
    let chat_id = internal_chat_id(&db).await;
    set_bonus_attempts(&db, UID, chat_id, 2).await;
    // Back to yesterday, so the next growth is the first of its day and needs no attempt.
    sqlx::query!("UPDATE Dicks SET updated_at = current_timestamp - make_interval(days => 1) \
            WHERE uid = $1 AND chat_id = $2", UID, chat_id)
        .execute(&db)
        .await
        .expect("couldn't age the dick");

    dicks.create_or_grow(USER_ID, &CHAT_ID_KIND.into(), increment_of(5))
        .await
        .expect("couldn't grow the dick")
        .expect("the first growth of the day must be allowed");

    assert_eq!(bonus_attempts_of(&db, UID, chat_id).await, 2,
        "the day's first growth must not spend an attempt");
}

/// A write that is not a growth leaves the counter of bought attempts alone: only `create_or_grow`
/// spends one.
#[tokio::test]
async fn a_write_that_is_not_a_growth_spends_no_bonus_attempt() {
    let db = fresh_db().await;
    let repo::Repositories { dicks, users, .. } = repos(&db);
    users.create_or_update(USER_ID, NAME).await.expect("couldn't create the user");
    dicks.create_or_grow(USER_ID, &CHAT_ID_KIND.into(), increment_of(100))
        .await
        .expect("couldn't create the dick")
        .expect("the first growth of the day must be allowed");
    let chat_id = internal_chat_id(&db).await;
    set_bonus_attempts(&db, UID, chat_id, 2).await;

    dicks.grow_no_attempts_check(&CHAT_ID_KIND, USER_ID, increment_of(7))
        .await.expect("couldn't grow without the attempts check");

    assert_eq!(bonus_attempts_of(&db, UID, chat_id).await, 2,
        "a write that is not a growth must not spend an attempt");
}

/// A non-growth write moves neither `updated_at` nor the day with it, so the rule still holds after
/// one. Without this the day would reopen on every lost battle.
#[tokio::test]
async fn a_write_that_is_not_a_growth_does_not_reopen_the_day() {
    let db = fresh_db().await;
    let repo::Repositories { dicks, users, .. } = repos(&db);
    users.create_or_update(USER_ID, NAME).await.expect("couldn't create the user");
    dicks.create_or_grow(USER_ID, &CHAT_ID_KIND.into(), increment_of(100))
        .await
        .expect("couldn't create the dick")
        .expect("the first growth of the day must be allowed");

    dicks.grow_no_attempts_check(&CHAT_ID_KIND, USER_ID, increment_of(-10))
        .await.expect("couldn't apply the non-growth change");

    let refused = dicks.create_or_grow(USER_ID, &CHAT_ID_KIND.into(), increment_of(5))
        .await.expect("the growth must be refused, not fail");
    assert!(refused.is_none(), "the day must still be closed");
}

#[tokio::test]
async fn ochko_payouts_are_atomic_and_recheck_stakes_under_lock() {
    let db = fresh_db().await;
    let repo::Repositories { users, dicks, .. } = repos(&db);
    let mut players = Vec::new();
    for (id, length) in [(UID, 10), (UID + 1, 10), (UID + 2, 9)] {
        let uid = user_id(id);
        users.create_or_update(uid, NAME).await.unwrap();
        dicks.create_or_grow(uid, &CHAT_ID_KIND.clone().into(), increment_of(length)).await.unwrap();
        players.push(uid);
    }
    let [blackjack, winner, short] = players.try_into().unwrap();
    let payouts = vec![(blackjack, increment_of(15)), (winner, increment_of(10)), (short, increment_of(-10))];
    let bet = Bet::new(10);

    assert!(!dicks.settle_ochko(&CHAT_ID_KIND, bet, payouts.clone()).await.unwrap());
    assert_eq!(dicks.fetch_length(winner, &CHAT_ID_KIND).await.unwrap(), Length::new(10));
    assert_eq!(dicks.fetch_length(blackjack, &CHAT_ID_KIND).await.unwrap(), Length::new(10));
    assert_eq!(dicks.fetch_length(short, &CHAT_ID_KIND).await.unwrap(), Length::new(9));

    dicks.grow_no_attempts_check(&CHAT_ID_KIND, short, increment_of(1)).await.unwrap();
    let (first, second) = tokio::join!(
        dicks.settle_ochko(&CHAT_ID_KIND, bet, payouts.clone()),
        dicks.settle_ochko(&CHAT_ID_KIND, bet, payouts),
    );
    assert_ne!(first.unwrap(), second.unwrap());
    assert_eq!(dicks.fetch_length(winner, &CHAT_ID_KIND).await.unwrap(), Length::new(20));
    assert_eq!(dicks.fetch_length(blackjack, &CHAT_ID_KIND).await.unwrap(), Length::new(25));
    assert_eq!(dicks.fetch_length(short, &CHAT_ID_KIND).await.unwrap(), Length::new(0));
}
