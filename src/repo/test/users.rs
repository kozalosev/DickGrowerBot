use sqlx::{Pool, Postgres};
use domain_types::literal;
use domain_types::traits::ApproxInto;
use crate::domain::objects::User;
use crate::domain::primitives::{BonusPercent, DaysCount, LengthChange, Ratio, UserId, Username};
use crate::domain::primitives::chat::{ChatIdKind, ChatIdPartiality, TelegramChatId};
use crate::repo;
use crate::repo::test::{create_another_user_and_dick, create_user_and_dick_2, fresh_db, repos, user_id, CHAT_ID, INACTIVITY_DAYS, NAME, UID,
    USER_ID};

const POOREST_BONUS: BonusPercent = BonusPercent::new(100);
const RECENT_WINS_DAYS: DaysCount = DaysCount::new(5);
/// The χ² of four outcomes (three degrees of freedom) that chance alone exceeds once in a million runs.
const CHI_SQUARED_3_DOF_ONE_IN_A_MILLION: f64 = 30.66;

#[tokio::test]
async fn create_or_update() {
    let db = fresh_db().await;
    let users = repo::Users::new(db.clone());

    let members = users.get_all_users().await
        .expect("couldn't fetch the empty list of members");
    assert_eq!(members.len(), 0);

    let u = users.create_or_update(USER_ID, NAME, Some(&literal!(Username = "Some_Player"))).await
        .expect("creation failed");
    check_user_with_name(&u, NAME);
    let username = username_of(&db, USER_ID).await;
    assert_eq!(username.as_deref(), Some("Some_Player"));

    let members = users.get_all_users().await
        .expect("couldn't fetch the list of members after creation");
    check_member_with_name(&members, NAME);

    const NEW_NAME: &str = "foo_bar";

    let u = users.create_or_update(USER_ID, NEW_NAME, None).await
        .expect("creation failed");
    check_user_with_name(&u, NEW_NAME);
    let username = username_of(&db, USER_ID).await;
    assert_eq!(username, None, "a user who dropped the username");

    let members = users.get_all_users().await
        .expect("couldn't fetch the list of members after update");
    check_member_with_name(&members, NEW_NAME);

    let new_holder = user_id(UID + 1);
    users.create_or_update(USER_ID, NEW_NAME, Some(&literal!(Username = "Some_Player"))).await
        .expect("couldn't give the username back");
    users.create_or_update(new_holder, NAME, Some(&literal!(Username = "some_player"))).await
        .expect("a username seen on another account must move to it");
    let old = username_of(&db, USER_ID).await;
    let new = username_of(&db, new_holder).await;
    assert_eq!(old, None, "the username must be taken off its previous holder, whatever the case");
    assert_eq!(new.as_deref(), Some("some_player"));
}

#[tokio::test]
async fn get_chat_members() {
    let db = fresh_db().await;
    let users = repo::Users::new(db.clone());

    let chat_id = ChatIdKind::ID(TelegramChatId::new(CHAT_ID));
    let members = users.get_chat_members(&chat_id)
        .await.expect("couldn't fetch the empty list of chat members");
    assert_eq!(members.len(), 0);

    create_member(&db).await;

    let members = users.get_chat_members(&chat_id)
        .await.expect("couldn't fetch the list of chat members");
    check_member_with_name(&members, NAME);
}

macro_rules! base_checks {
    ($db:ident, $method:ident) => {
        base_checks!($db, $method,)
    };
    ($db:ident, $method:ident, $($args:tt),*) => {
        let users = repo::Users::new($db.clone());

        let chat_id = ChatIdKind::ID(TelegramChatId::new(CHAT_ID));
        let user = users.$method(&chat_id$(,$args)*)
            .await.expect("couldn't fetch None");
        assert!(user.is_none());

        create_member(&$db).await;

        let user = users.$method(&chat_id$(,$args)*)
            .await
            .expect("couldn't fetch Some(User)")
            .expect("no active member");
        assert_eq!(user.uid, USER_ID);
        assert_eq!(user.name.value(), NAME);

        // check inactive member is not found
        sqlx::query!("UPDATE Dicks SET updated_at = '1997-01-01' WHERE chat_id = (SELECT id FROM Chats WHERE chat_id = $1) AND uid = $2", CHAT_ID, UID)
            .execute(&$db)
            .await.expect("couldn't reset the updated_at column");

        let user = users.$method(&chat_id$(,$args)*)
            .await
            .expect("couldn't fetch Some(User)");
        assert!(user.is_none());

        sqlx::query!("UPDATE Dicks SET updated_at = now() WHERE chat_id = (SELECT id FROM Chats WHERE chat_id = $1) AND uid = $2", CHAT_ID, UID)
            .execute(&$db)
            .await.expect("couldn't rollback the updated_at column");
     };
}

#[tokio::test]
async fn get_random_active_member() {
    let db = fresh_db().await;
    base_checks!(db, get_random_active_member, INACTIVITY_DAYS);
}

#[tokio::test]
async fn get_random_active_poor_member() {
    let db = fresh_db().await;
    let ratio = Ratio::new(0.9).unwrap();
    base_checks!(db, get_random_active_poor_member, ratio, INACTIVITY_DAYS);

    // create middle-class and rich users and ensure they will never be selected as a winner
    let (users, chat_id) = prepare_for_additional_tests(&db).await;

    for attempt in 1..=10 {
        let user = users.get_random_active_poor_member(&chat_id.kind(), ratio, INACTIVITY_DAYS)
            .await
            .unwrap_or_else(|_| panic!("couldn't fetch poor active user on attempt {attempt}"))
            .unwrap_or_else(| | panic!("nobody has been found on attempt {attempt}"));
        assert_ne!(user.uid, user_id(UID + 2));
    }
}

#[tokio::test]
async fn get_random_active_member_with_poor_in_priority() {
    let db = fresh_db().await;
    base_checks!(db, get_random_active_member_with_poor_in_priority, INACTIVITY_DAYS, POOREST_BONUS, RECENT_WINS_DAYS);

    // Together with the base member (UID, length 0) the lengths are -20, 0, 20, 40.
    let users = repo::Users::new(db.clone());
    let chat_id: ChatIdPartiality = TelegramChatId::new(CHAT_ID).into();
    create_another_user_and_dick(&db, &chat_id, 2, "User-A", -20).await; // UID+1, the poorest
    create_another_user_and_dick(&db, &chat_id, 3, "User-B", 20).await;  // UID+2
    create_another_user_and_dick(&db, &chat_id, 4, "User-C", 40).await;  // UID+3, the richest

    let results = draw_winners(&users, &chat_id.kind(), POOREST_BONUS, RECENT_WINS_DAYS).await;
    let poorest_wins = count(&results, UID+1);  // length -20
    let base_wins = count(&results, UID);       // length   0
    let middle_wins = count(&results, UID+2);   // length  20
    let richest_wins = count(&results, UID+3);  // length  40

    println!("=== DoD wins using the WEIGHTS mode ===");
    println!("Poorest (len -20): {poorest_wins}");
    println!("Base    (len   0): {base_wins}");
    println!("Middle  (len  20): {middle_wins}");
    println!("Richest (len  40): {richest_wins}");

    // With α = 100% the weight is 2 − percent_rank: 2, 5/3, 4/3 and 1 out of 6.
    let expected = [(poorest_wins, 2.0), (base_wins, 5.0 / 3.0), (middle_wins, 4.0 / 3.0), (richest_wins, 1.0)];
    let chi_squared = chi_squared(&expected, results.len());
    assert!(chi_squared < CHI_SQUARED_3_DOF_ONE_IN_A_MILLION,
        "the wins are too far from the weights to be chance: χ² = {chi_squared:.1}");
}

#[tokio::test]
async fn get_random_active_member_with_poor_in_priority_penalizes_recent_winners() {
    let db = fresh_db().await;
    let users = repo::Users::new(db.clone());
    let chat_id: ChatIdPartiality = TelegramChatId::new(CHAT_ID).into();
    create_member(&db).await;
    create_another_user_and_dick(&db, &chat_id, 2, "User-A", 0).await;

    sqlx::query!(
        "INSERT INTO Dick_of_Day (chat_id, winner_uid, created_at)
            SELECT id, $2, current_date - days_ago FROM Chats, unnest(ARRAY[1, 2, 10]) AS days_ago
            WHERE chat_id = $1",
            CHAT_ID, UID)
        .execute(&db)
        .await.expect("couldn't insert the past wins");

    let results = draw_winners(&users, &chat_id.kind(), POOREST_BONUS, RECENT_WINS_DAYS).await;
    let recent_winner_wins = count(&results, UID);
    let other_wins = count(&results, UID+1);
    assert!(recent_winner_wins > 0, "a recent winner must still be chosen occasionally");
    assert!(recent_winner_wins < other_wins / 2, "two recent wins must cut the chance to a third");

    let results = draw_winners(&users, &chat_id.kind(), POOREST_BONUS, DaysCount::new(0)).await;
    let recent_winner_wins = count(&results, UID);
    let other_wins = count(&results, UID+1);
    assert!(recent_winner_wins > other_wins / 2, "past wins must not count when the window is empty");
}

#[tokio::test]
async fn find_chat_member_by_username() {
    let db = fresh_db().await;
    let repo::Repositories { users, dicks, .. } = repos(&db);
    let chat_id = ChatIdKind::ID(TelegramChatId::new(CHAT_ID));
    let other_chat_id = ChatIdKind::ID(TelegramChatId::new(CHAT_ID - 1));

    users.create_or_update(USER_ID, NAME, Some(&literal!(Username = "Some_Player")))
        .await.expect("couldn't create the user");
    let found = users.find_chat_member_by_username(&chat_id, &literal!(Username = "some_player"))
        .await.expect("couldn't look the user up");
    assert!(found.is_none(), "not a member without a dick in the chat");

    dicks.create_or_grow(USER_ID, &chat_id.clone().into(), LengthChange::signed(0))
        .await.expect("couldn't create a dick");
    let found = users.find_chat_member_by_username(&chat_id, &literal!(Username = "some_player"))
        .await.expect("couldn't look the user up")
        .expect("the member must be found whatever the case");
    assert_eq!(found.uid, USER_ID);

    let elsewhere = users.find_chat_member_by_username(&other_chat_id, &literal!(Username = "some_player"))
        .await.expect("couldn't look the user up in another chat");
    assert!(elsewhere.is_none());
}

#[tokio::test]
async fn find_player_by_username() {
    let db = fresh_db().await;
    let repo::Repositories { users, dicks, .. } = repos(&db);
    let chat_id = ChatIdKind::ID(TelegramChatId::new(CHAT_ID));

    users.create_or_update(USER_ID, NAME, Some(&literal!(Username = "Some_Player")))
        .await.expect("couldn't create the user");
    let found = users.find_player_by_username(&literal!(Username = "some_player"))
        .await.expect("couldn't look the user up");
    assert!(found.is_none(), "not a player without a dick anywhere");

    dicks.create_or_grow(USER_ID, &chat_id.into(), LengthChange::signed(0))
        .await.expect("couldn't create a dick");
    let found = users.find_player_by_username(&literal!(Username = "some_player"))
        .await.expect("couldn't look the user up")
        .expect("the player must be found whatever the case");
    assert_eq!(found.uid, USER_ID);

    let nobody = users.find_player_by_username(&literal!(Username = "somebody"))
        .await.expect("couldn't look an unknown username up");
    assert!(nobody.is_none());
}

#[tokio::test]
async fn the_username_column_follows_the_username_rule() {
    let db = fresh_db().await;
    let users = repo::Users::new(db.clone());
    users.create_or_update(USER_ID, NAME, None)
        .await.expect("couldn't create the user");

    for sample in ["abcd", "p_l_a_y", "Some_Player2", "abc", "2player", "_player", "player_", "some__player", "some-player"] {
        let stored = sqlx::query!("UPDATE Users SET username = $1 WHERE uid = $2", sample, USER_ID as UserId)
            .execute(&db)
            .await;
        let valid = Username::new(sample.to_owned()).is_ok();
        assert_eq!(stored.is_ok(), valid, "the column and the type must agree on {sample}");
    }
}

async fn draw_winners(
    users: &repo::Users,
    chat_id: &ChatIdKind,
    poorest_bonus: BonusPercent,
    recent_wins_days: DaysCount,
) -> Vec<UserId> {
    const ATTEMPTS: usize = 1000;
    let mut results = Vec::with_capacity(ATTEMPTS);
    for attempt in 1..=ATTEMPTS {
        let user = users.get_random_active_member_with_poor_in_priority(chat_id, INACTIVITY_DAYS, poorest_bonus, recent_wins_days)
            .await
            .unwrap_or_else(|_| panic!("couldn't fetch a weighted active member on attempt {attempt}"))
            .unwrap_or_else(| | panic!("nobody has been found on attempt {attempt}"));
        results.push(user.uid);
    }
    results
}

async fn prepare_for_additional_tests(db: &Pool<Postgres>) -> (repo::Users, ChatIdPartiality) {
    let users = repo::Users::new(db.clone());
    let chat_id = TelegramChatId::new(CHAT_ID).into();
    create_user_and_dick_2(db, &chat_id, "User-2").await;
    create_another_user_and_dick(db, &chat_id, 3, "User-3", 10).await;
    (users, chat_id)
}

/// Pearson's χ² of the observed counts against the shares their weights give.
fn chi_squared(observed_and_weights: &[(usize, f64)], draws: usize) -> f64 {
    let total_weight: f64 = observed_and_weights.iter().map(|(_, weight)| weight).sum();
    let draws: f64 = draws.approx_into();
    observed_and_weights.iter()
        .map(|&(observed, weight)| {
            let expected = draws * weight / total_weight;
            let observed: f64 = observed.approx_into();
            (observed - expected).powi(2) / expected
        })
        .sum()
}

fn count(v: &[UserId], uid: i64) -> usize {
    let uid = user_id(uid);
    v.iter()
        .filter(|u| **u == uid)
        .count()
}

async fn username_of(db: &Pool<Postgres>, uid: UserId) -> Option<String> {
    sqlx::query_scalar!("SELECT username FROM Users WHERE uid = $1", uid as UserId)
        .fetch_one(db)
        .await.expect("couldn't read the username")
}

fn check_user_with_name(user: &User, name: &str) {
    assert_eq!(user.uid, USER_ID);
    assert_eq!(user.name.value(), name);
}

fn check_member_with_name(members: &[User], name: &str) {
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].uid, USER_ID);
    assert_eq!(members[0].name.value(), name);
}

async fn create_member(db: &Pool<Postgres>) {
    let repo::Repositories { users, dicks, .. } = repos(db);

    let chat_id = ChatIdKind::ID(TelegramChatId::new(CHAT_ID));
    let uid = USER_ID;

    users.create_or_update(uid, NAME, None)
        .await.expect("couldn't create a user");
    dicks.create_or_grow(uid, &chat_id.into(), LengthChange::signed(0))
        .await.expect("couldn't create a dick");
}
