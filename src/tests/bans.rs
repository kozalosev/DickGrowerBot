use super::*;
use crate::repo::test::{ban, fresh_db, unban, NAME, USER_ID};

/// How long the listener is given to catch up before the test calls it broken. Generous, and
/// spent only when the test is about to fail: `recv` and the loop below both stop as soon as
/// the ban arrives, and a hanging test says less than a failing one.
const DEADLINE: Duration = Duration::from_secs(10);

/// The ban is written by hand in the database, so the trigger of migration 40 is the only thing
/// that can tell the bot about it before the timer comes round. The timer is deliberately not
/// started here: nothing but the notification may make this pass.
#[tokio::test]
async fn a_ban_written_in_the_database_is_heard_without_the_timer() {
    let db = fresh_db().await;
    let users = Users::new(db.clone());
    users.create_or_update(USER_ID, NAME, None)
        .await.expect("couldn't create the user");

    let list = BanList::load(users).await;
    assert_eq!(list.banned_until(USER_ID), None, "a fresh user must not be banned");

    // Subscribing is what matters, not reading: the ban is written while nothing is polling the
    // connection at all, and has to survive that. What a notification cannot survive is having
    // no LISTEN registered when it is sent — which is why the subscription is taken before the
    // ban, and why the timer still exists for the gap around a reconnect.
    let mut listener = subscribe(&db).await.expect("couldn't subscribe to the ban notifications");

    ban(&db, 7).await;

    let notification = next_notification(&mut listener).await;
    assert_eq!(notification, USER_ID.to_string(), "the payload must name the user");

    // What `consume` does with it, done here so the test can assert without waiting on a task.
    list.refresh().await;
    assert!(list.banned_until(USER_ID).is_some(), "the ban must be in the list");

    unban(&db).await;

    let notification = next_notification(&mut listener).await;
    assert_eq!(notification, USER_ID.to_string(), "lifting a ban must be announced too");
    list.refresh().await;
    assert_eq!(list.banned_until(USER_ID), None, "the ban must be gone from the list");
}

/// The task that listens is what applies a ban at once, with no refresh called by hand.
#[tokio::test]
async fn the_listening_task_applies_a_ban_by_itself() {
    let db = fresh_db().await;
    let users = Users::new(db.clone());
    users.create_or_update(USER_ID, NAME, None)
        .await.expect("couldn't create the user");
    let list = BanList::load(users).await;
    list.spawn_listen_task(db.clone());

    let deadline = tokio::time::Instant::now() + DEADLINE;
    // Banned again each round: a ban written before the task subscribes is heard by nobody.
    loop {
        ban(&db, 7).await;
        if list.banned_until(USER_ID).is_some() {
            break
        }
        assert!(tokio::time::Instant::now() < deadline, "the ban never reached the list");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The timer applies a ban and its end with no notification heard, which is what covers one sent
/// while the listener was reconnecting.
#[tokio::test]
async fn the_timer_applies_a_ban_without_the_listener() {
    let db = fresh_db().await;
    let users = Users::new(db.clone());
    users.create_or_update(USER_ID, NAME, None)
        .await.expect("couldn't create the user");
    let list = BanList::load(users).await;
    list.spawn_refresh_task(Duration::from_millis(50));

    ban(&db, 7).await;
    wait_until(|| list.banned_until(USER_ID).is_some(), "the ban never reached the list").await;
    unban(&db).await;
    wait_until(|| list.banned_until(USER_ID).is_none(), "the end of the ban never reached the list").await;
}

/// A ban whose time is up is no ban, and a list that can't be read again keeps the one it had.
#[tokio::test]
async fn a_ban_ends_on_its_date_and_survives_an_unreachable_database() {
    let db = fresh_db().await;
    let users = Users::new(db.clone());
    users.create_or_update(USER_ID, NAME, None)
        .await.expect("couldn't create the user");
    let other = UserId::new(USER_ID.value() + 1);
    users.create_or_update(other, "other", None)
        .await.expect("couldn't create the other user");
    ban(&db, 7).await;
    sqlx::query!("UPDATE Users SET banned_until = now() + interval '1 second' WHERE uid = $1", other as UserId)
        .execute(&db)
        .await.expect("couldn't ban the other user");

    let list = BanList::load(users).await;
    assert!(list.banned_until(USER_ID).is_some());
    let ends = list.banned_until(other)
        .expect("the other ban ended before the list was read");
    let left = (ends - Utc::now()).to_std().unwrap_or_default();
    tokio::time::sleep(left + Duration::from_millis(10)).await;
    assert_eq!(list.banned_until(other), None, "a ban that has ended");

    db.close().await;
    list.refresh().await;
    assert!(list.banned_until(USER_ID).is_some(), "the previous list is kept");
}

/// The next notification, or a failure saying none came. Waits on the thing itself rather than
/// asking repeatedly whether it has happened yet.
/// Waits for `done` to hold, failing the test past the [`DEADLINE`].
async fn wait_until(done: impl Fn() -> bool, failure: &str) {
    let deadline = tokio::time::Instant::now() + DEADLINE;
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "{failure}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn next_notification(listener: &mut PgListener) -> String {
    tokio::time::timeout(DEADLINE, listener.recv())
        .await.expect("no notification arrived before the deadline")
        .expect("the listener stopped")
        .payload()
        .to_owned()
}
