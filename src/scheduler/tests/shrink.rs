use domain_types::literal;
use sqlx::{Pool, Postgres};
use crate::config::AppConfig;
use crate::domain::primitives::{DaysCount, Limit, Ratio};
use crate::repo::test::{create_chat, create_user, fresh_db, repos, seed_aged_dick, UID};
use super::run_regular_shrink;

const GROUP_ID: i64 = -1001234567890;

/// A run expires the summary an earlier day left behind, shrinks the dick nobody grew for a month,
/// and queues the chat's summary of today. A chat whose dicks are all fresh is neither shrunk nor
/// owed anything.
#[tokio::test]
async fn a_run_shrinks_the_neglected_and_owes_only_today_s_summary() {
    let db = fresh_db().await;
    create_user(&db).await;
    let neglected = create_chat(&db, GROUP_ID).await;
    let fresh = create_chat(&db, GROUP_ID - 1).await;
    seed_aged_dick(&db, neglected, UID, 100, 30).await;
    seed_aged_dick(&db, fresh, UID, 100, 0).await;
    sqlx::query!(
            "INSERT INTO Scheduled_Shrink_Broadcasts (chat_id, shrink_date, created_at)
                VALUES ($1, current_date - 3, current_timestamp - interval '3 days')",
            neglected)
        .execute(&db)
        .await.expect("couldn't queue the old summary");

    let mut config = AppConfig::default();
    config.regular_shrink.ratio = literal!(Ratio = 0.1);
    config.regular_shrink.inactivity_days = DaysCount::new(7);
    config.regular_shrink.batch_size = Limit::new(1);
    config.regular_shrink.expiry_batch_size = Limit::new(1);
    run_regular_shrink(repos(&db), config)
        .await.expect("the run failed");

    assert!(length_in(&db, neglected).await < 100, "the neglected dick wasn't shrunk");
    assert_eq!(length_in(&db, fresh).await, 100, "a fresh dick was shrunk");
    let summaries = sqlx::query!(
            r#"SELECT chat_id, shrink_date = current_date AS "today!", state::text AS "state!"
                FROM Scheduled_Shrink_Broadcasts ORDER BY shrink_date"#)
        .fetch_all(&db)
        .await.expect("couldn't read the summaries")
        .into_iter()
        .map(|row| (row.chat_id, row.today, row.state))
        .collect::<Vec<_>>();
    assert_eq!(summaries, [
        (neglected, false, "expired".to_owned()),
        (neglected, true, "created".to_owned()),
    ]);
}

async fn length_in(db: &Pool<Postgres>, internal_chat_id: i64) -> i64 {
    sqlx::query_scalar!("SELECT length FROM Dicks WHERE uid = $1 AND chat_id = $2", UID, internal_chat_id)
        .fetch_one(db)
        .await.expect("couldn't read the length")
}
