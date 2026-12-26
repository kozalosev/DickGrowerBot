use sqlx::{Pool, Postgres};
use crate::config::IncrementorConfig;
use crate::domain::primitives::chat::{ChatIdKind, ChatIdPartiality, TelegramChatId};
use crate::repo::test::{create_dick, create_user, create_user_and_dick_2, fresh_db, increment_of, repos, set_length};
use crate::repo::test::{telegram_user, CHAT_ID, NAME, UID, USER_ID};
use super::*;

const OTHER_CHAT_ID: i64 = -13579;

/// In a chat, the player sees their length and place there and their battles there; the notice
/// about when the statistics began only where it is turned on.
#[tokio::test]
async fn the_chat_stats_are_of_this_chat_only() {
    let db = fresh_db().await;
    seed(&db).await;
    let repos = repos(&db);
    let incr = Incrementor::new(IncrementorConfig::default(), &repo::PerkStates::new(db.clone()), Vec::new())
        .await.expect("couldn't build the incrementor");
    let from = telegram_user(USER_ID, NAME);
    let chat = chat(CHAT_ID);
    let lang = LanguageCode::new("en".to_owned());
    let stats = |features| chat_stats_impl(&repos, &incr, FromRefs(&from, &chat), features, &lang);

    let text = stats(BattlesFeatureToggles::default())
        .await.expect("couldn't build the stats");
    let expected = [
        "Length: <b>30</b>\nPosition in the top: <b>2</b>",
        "Fights: <b>3</b>", "Wins: <b>2</b>", "Max win streak: <b>2</b>",
        "Acquired length: <b>25 cm</b>", "Lost length: <b>4 cm</b>",
    ];
    for part in expected {
        assert!(text.contains(part), "{part} is missing from {text}");
    }
    let notice = t!("commands.stats.notice", locale = "en");
    assert!(!text.contains(notice.as_ref()));

    let with_notice = BattlesFeatureToggles { show_stats_notice: true, ..Default::default() };
    let text = stats(with_notice)
        .await.expect("couldn't build the stats");
    assert!(text.contains(notice.as_ref()));
}

/// In private, the stats sum up every chat the player plays in.
#[tokio::test]
async fn the_personal_stats_sum_up_every_chat() {
    let db = fresh_db().await;
    seed(&db).await;
    let from = telegram_user(USER_ID, NAME);
    let private = chat(UID);
    let lang = LanguageCode::new("en".to_owned());

    let text = personal_stats_impl(&repos(&db), FromRefs(&from, &private), &lang)
        .await.expect("couldn't build the stats");
    let expected = t!("commands.stats.personal", locale = "en", chats = 2, max_length = 30, total_length = 40);
    assert_eq!(text, expected);
}

/// The player has 30 cm in the test chat, second after another player's 50, and 10 cm in another
/// chat; in the test chat they won two battles of three.
async fn seed(db: &Pool<Postgres>) {
    create_user(db).await;
    create_dick(db).await;
    create_user_and_dick_2(db, &chat(CHAT_ID), "opponent").await;
    set_length(db, UID, CHAT_ID, 30).await;
    set_length(db, UID + 1, CHAT_ID, 50).await;
    repos(db).dicks.create_or_grow(USER_ID, &chat(OTHER_CHAT_ID), increment_of(10))
        .await.expect("couldn't grow in the other chat");
    sqlx::query!(
        "INSERT INTO Battle_Stats (uid, chat_id, battles_total, battles_won, win_streak_current, win_streak_max,
                                   acquired_length, lost_length)
            VALUES ($1, (SELECT id FROM Chats WHERE chat_id = $2), 3, 2, 1, 2, 25, 4)",
        UID, CHAT_ID)
        .execute(db).await.expect("couldn't write the battle stats");
}

fn chat(id: i64) -> ChatIdPartiality {
    ChatIdPartiality::Specific(ChatIdKind::ID(TelegramChatId::new(id)))
}
