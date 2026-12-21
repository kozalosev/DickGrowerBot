use super::*;
use crate::repo::test::{fresh_db, NAME, USER_ID};

/// How long the listener is given to catch up before the test calls it broken. Generous, and
/// paid only when something is actually wrong: the loop below returns the moment the list
/// Only ever spent when the test is about to fail: `recv` returns as soon as the notification
/// arrives, and a hanging test says less than a failing one.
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

    sqlx::query!("SELECT ban_user($1, 7)", USER_ID as UserId)
        .execute(&db)
        .await.expect("couldn't ban the user");

    let notification = next_notification(&mut listener).await;
    assert_eq!(notification, USER_ID.to_string(), "the payload must name the user");

    // What `consume` does with it, done here so the test can assert without waiting on a task.
    list.refresh().await;
    assert!(list.banned_until(USER_ID).is_some(), "the ban must be in the list");

    sqlx::query!("SELECT unban_user($1)", USER_ID as UserId)
        .execute(&db)
        .await.expect("couldn't unban the user");

    let notification = next_notification(&mut listener).await;
    assert_eq!(notification, USER_ID.to_string(), "lifting a ban must be announced too");
    list.refresh().await;
    assert_eq!(list.banned_until(USER_ID), None, "the ban must be gone from the list");
}

/// The next notification, or a failure saying none came. Waits on the thing itself rather than
/// asking repeatedly whether it has happened yet.
async fn next_notification(listener: &mut PgListener) -> String {
    tokio::time::timeout(DEADLINE, listener.recv())
        .await.expect("no notification arrived before the deadline")
        .expect("the listener stopped")
        .payload()
        .to_owned()
}
