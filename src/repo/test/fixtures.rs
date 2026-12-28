//! The rows, values and shortcuts that tests in more than one file share.

use std::time::Duration;
use chrono::{DateTime, Utc};
use domain_types::traits::SaturatingInto;
use sqlx::{Pool, Postgres};
use teloxide::types::User as TeloxideUser;
use crate::domain::primitives::{DaysCount, Length, LengthChange, Limit, Offset, UserId};
use crate::domain::primitives::chat::{ChatIdPartiality, TelegramChatId, TelegramMessageId};
use crate::repo;
use crate::repo::{ChatIdKind, DeletionTarget};

/// The raw column value, so that a test can do arithmetic on it and hand it to a query. The domain
/// value is [`USER_ID`], and [`user_id`] makes one out of a computed number.
pub const UID: i64 = 12345;
pub const CHAT_ID: i64 = -67890;
pub const NAME: &str = "test";
/// The second player, as [`create_user_and_dick_2`] creates them.
pub const OPPONENT_UID: i64 = UID + 1;
pub const OPPONENT_NAME: &str = "opponent";

pub const USER_ID: UserId = UserId::new(UID as u64);
pub const CHAT_ID_KIND: ChatIdKind = ChatIdKind::ID(TelegramChatId::new(CHAT_ID));

pub const INACTIVITY_DAYS: DaysCount = DaysCount::new(7);

/// A user id a test computes instead of writing down, like `UID + 1` or an id taken from a loop.
/// Such a value is not known while the code is compiled, so `literal!` does not fit.
pub fn user_id(value: i64) -> UserId {
    UserId::new(value.saturating_into())
}

/// The user Telegram would send for [`USER_ID`] or anyone else, with nothing but an id and a name.
pub fn telegram_user(uid: UserId, first_name: &str) -> TeloxideUser {
    TeloxideUser {
        id: uid.into(),
        is_bot: false,
        first_name: first_name.to_owned(),
        last_name: None,
        username: None,
        language_code: None,
        is_premium: false,
        added_to_attachment_menu: false,
    }
}

pub fn increment_of(value: i64) -> LengthChange {
    LengthChange::signed(value)
}

/// A message of the [`CHAT_ID`] chat, as self-destruction addresses it.
pub fn chat_message(message_id: u32) -> DeletionTarget {
    DeletionTarget::ChatMessage {
        chat_id: TelegramChatId::new(CHAT_ID),
        message_id: TelegramMessageId::new(message_id),
    }
}

/// A lease, or any other deadline, far enough out that nothing under test can outlive it.
pub fn far_future() -> DateTime<Utc> {
    Utc::now() + Duration::from_mins(10)
}

/// Every repository over the same database, built the way `main` builds them.
///
/// Meant to be destructured, so a test names the repositories it wants and no more:
/// `let repo::Repositories { users, dicks, .. } = repos(&db);`. A test that needs a repository
/// configured differently — a feature toggle turned on — still builds that one itself.
pub fn repos(db: &Pool<Postgres>) -> repo::Repositories {
    repo::Repositories::new(db, &Default::default(), Default::default())
}

pub fn get_chat_id_and_dicks(db: &Pool<Postgres>) -> (ChatIdKind, repo::Dicks) {
    let dicks = repo::Dicks::new(db.clone(), Default::default());
    let chat_id = ChatIdKind::ID(TelegramChatId::new(CHAT_ID));
    (chat_id, dicks)
}

pub async fn create_user(db: &Pool<Postgres>) {
    let users = repo::Users::new(db.clone());
    users.create_or_update(USER_ID, NAME, None)
        .await.expect("couldn't create a user");
}

pub async fn create_dick(db: &Pool<Postgres>) {
    let (chat_id, dicks) = get_chat_id_and_dicks(db);
    dicks.create_or_grow(USER_ID, &chat_id.into(), increment_of(0))
        .await
        .expect("couldn't create a dick");
}

/// The players of [`UID`] and [`OPPONENT_UID`], each with a dick of the given length in [`CHAT_ID`].
pub async fn seed_two_players(db: &Pool<Postgres>, length: i64, opponent_length: i64) {
    create_user(db).await;
    create_dick(db).await;
    create_user_and_dick_2(db, &CHAT_ID_KIND.into(), OPPONENT_NAME).await;
    set_length(db, UID, CHAT_ID, length).await;
    set_length(db, OPPONENT_UID, CHAT_ID, opponent_length).await;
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
    let n = i64::from(n);

    let repo::Repositories { users, dicks, .. } = repos(db);
    let uid2 = user_id(UID + n - 1);
    users.create_or_update(uid2, name, None)
        .await.unwrap_or_else(|_| panic!("couldn't create a user #{n}"));
    dicks.create_or_grow(uid2, chat_id, increment_of(increment))
        .await.unwrap_or_else(|_| panic!("couldn't create a dick #{n}"));
}

pub async fn check_dick(db: &Pool<Postgres>, length: Length) {
    let (chat_id, dicks) = get_chat_id_and_dicks(db);
    let top = dicks.get_top(&chat_id, Offset::new(0), Limit::new(2), INACTIVITY_DAYS)
        .await.expect("couldn't fetch the top");
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].length, length);
    assert_eq!(top[0].owner_name, NAME);
}

/// The `Chats.id` of [`CHAT_ID`], which is what every other table's `chat_id` column points at.
pub async fn internal_chat_id(db: &Pool<Postgres>) -> i64 {
    sqlx::query_scalar!("SELECT id FROM Chats WHERE chat_id = $1", CHAT_ID)
        .fetch_one(db)
        .await
        .expect("couldn't resolve the internal chat id")
}

/// A chat with nothing but a Telegram id, for the tests that need a second one or a chat without
/// any of the rows `create_or_grow` would bring with it.
pub async fn create_chat(db: &Pool<Postgres>, telegram_id: i64) -> i64 {
    sqlx::query_scalar!("INSERT INTO Chats (chat_id) VALUES ($1) RETURNING id", telegram_id)
        .fetch_one(db)
        .await
        .expect("couldn't create the chat")
}

/// A dick inserted directly, with a length and an age of the test's choosing.
///
/// A direct `INSERT` is the only way to give one an age: every write in the repositories stamps
/// `updated_at` with the current time or leaves it where it is.
pub async fn seed_aged_dick(db: &Pool<Postgres>, internal_chat_id: i64, uid: i64, length: i64, days_ago: i32) {
    sqlx::query!(
        "INSERT INTO Dicks (uid, chat_id, length, updated_at) \
            VALUES ($1, $2, $3, current_timestamp - make_interval(days => $4))",
        uid, internal_chat_id, length, days_ago)
        .execute(db)
        .await
        .expect("couldn't seed an aged dick");
}

/// Sets the length directly, the way no growth would: a negative one to borrow against, say.
pub async fn set_length(db: &Pool<Postgres>, uid: i64, chat_id: i64, length: i64) {
    sqlx::query!("UPDATE Dicks SET length = $3 WHERE uid = $1 AND chat_id = (SELECT id FROM Chats WHERE chat_id = $2)",
            uid, chat_id, length)
        .execute(db)
        .await
        .expect("couldn't set the dick length directly");
}

pub async fn length_of(db: &Pool<Postgres>, uid: i64, chat_id: i64) -> i64 {
    sqlx::query_scalar!("SELECT length FROM Dicks WHERE uid = $1 AND chat_id = (SELECT id FROM Chats WHERE chat_id = $2)",
            uid, chat_id)
        .fetch_one(db)
        .await
        .expect("couldn't read the dick length")
}

pub async fn count_dicks(db: &Pool<Postgres>) -> i64 {
    sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM Dicks"#)
        .fetch_one(db)
        .await.expect("couldn't count the dicks")
}

pub async fn count_scheduled_deletions(db: &Pool<Postgres>) -> i64 {
    sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM Scheduled_Message_Deletions"#)
        .fetch_one(db)
        .await.expect("couldn't count the scheduled deletions")
}

/// Moves every dick's last growth a day back, so that the next one is allowed.
pub async fn move_growths_to_yesterday(db: &Pool<Postgres>) {
    sqlx::query!("UPDATE Dicks SET updated_at = updated_at - interval '1 day'")
        .execute(db)
        .await
        .expect("couldn't move the last growth to yesterday");
}

pub async fn bonus_attempts_of(db: &Pool<Postgres>, uid: i64, internal_chat_id: i64) -> i32 {
    sqlx::query_scalar!("SELECT bonus_attempts FROM Dicks WHERE uid = $1 AND chat_id = $2", uid, internal_chat_id)
        .fetch_one(db)
        .await
        .expect("couldn't read bonus_attempts")
}

/// Bans [`USER_ID`] for `days` days, the way an operator does.
pub async fn ban(db: &Pool<Postgres>, days: i32) {
    sqlx::query!("SELECT ban_user($1, $2)", USER_ID as UserId, days)
        .execute(db)
        .await.expect("couldn't ban the user");
}

pub async fn unban(db: &Pool<Postgres>) {
    sqlx::query!("SELECT unban_user($1)", USER_ID as UserId)
        .execute(db)
        .await.expect("couldn't unban the user");
}
