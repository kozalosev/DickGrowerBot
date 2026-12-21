use sqlx::{Pool, Postgres};
use crate::config::{CacheConfig, CacheMode, DeletionMode, InlineGroups};
use crate::handlers::utils::tghack;
use crate::repo::Chats;
use crate::repo::test::fresh_db;
use super::*;

#[test]
fn reading_time_scales_with_length() {
    // 1000 chars/min => 1000 chars take a minute, 2000 take two.
    assert_eq!(reading_time(CharCount::new(0), 1000), Duration::ZERO);
    assert_eq!(reading_time(CharCount::new(1000), 1000), Duration::from_mins(1));
    assert_eq!(reading_time(CharCount::new(2000), 1000), Duration::from_mins(2));
}

#[test]
fn reading_time_zero_speed_disables_adjustment() {
    assert_eq!(reading_time(CharCount::new(5000), 0), Duration::ZERO);
}

/// The bot opens no group for the placeholder, so only a message it can delete is scheduled.
#[tokio::test]
async fn only_a_deletable_inline_message_ignores_the_placeholder_policy() {
    const CHAT_ID: i64 = -1001100294568;
    let db = fresh_db().await;
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let service = service(&db, &cache);
    let lang_code = LanguageCode::new("en".to_owned());
    let schedule = |id: String| service.schedule_inline(InlineMessageId::new(id), None, MessageGroup::Report,
                                                        CharCount::new(0), &lang_code);

    schedule("AgAAAOEcAABzXwsRJ0Cs2A".to_owned()).await;
    assert_eq!(scheduled(&db).await, 0, "an id that names no chat can only be shrunk");

    schedule(tghack::inline_message_id_of(CHAT_ID)).await;
    assert_eq!(scheduled(&db).await, 1, "a supergroup's message is deleted on the ordinary delay");

    rights::remember_deletion_right(&cache, ChatId(CHAT_ID - 1), false, Duration::from_hours(1)).await;
    schedule(tghack::inline_message_id_of(CHAT_ID - 1)).await;
    assert_eq!(scheduled(&db).await, 1, "a chat known to refuse can only be shrunk");
}

fn service(db: &Pool<Postgres>, cache: &Cache) -> SelfDestructionService {
    let config = SelfDestructionConfig {
        mode: DeletionMode::Enabled,
        report: Duration::from_mins(2),
        inline_groups: InlineGroups::default(),
        ..Default::default()
    };
    let cleanup = CleanupPolicy::new(Chats::new(db.clone(), Default::default()), cache.clone(), Duration::from_hours(1));
    SelfDestructionService::new(config, ScheduledDeletions::new(db.clone()), cleanup, cache.clone(),
                                TeloxideUserId(1), Duration::from_hours(1))
}

async fn scheduled(db: &Pool<Postgres>) -> i64 {
    sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM Scheduled_Message_Deletions"#)
        .fetch_one(db)
        .await.expect("couldn't count the scheduled deletions")
}
