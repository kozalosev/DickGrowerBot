use crate::config::{CacheConfig, CacheMode};
use crate::domain::primitives::chat::{ChatIdKind, ChatIdPartiality, TelegramChatId};
use crate::repo::test::{fresh_db, CHAT_ID};
use super::*;

const TTL: Duration = Duration::from_hours(1);

/// What the policy has read stays until it is changed through the policy, which forgets it at once
/// and answers with what the database holds. Handing one group back to the bot leaves the others.
#[tokio::test]
async fn a_change_through_the_policy_is_seen_at_once() {
    use MessageGroup::*;

    let db = fresh_db().await;
    let chats = Chats::new(db.clone(), Default::default());
    let policy = CleanupPolicy::new(chats.clone(), cache().await, TTL);
    let chat = ChatIdPartiality::Specific(ChatIdKind::ID(TelegramChatId::new(CHAT_ID)));
    let kind = chat.kind();

    assert!(policy.settings(&kind).await.is_default());
    chats.set_cleanup_group(&chat, Notice, DelayMinutes::new(0))
        .await.expect("couldn't keep the notices");
    assert!(policy.settings(&kind).await.is_default(), "a change behind the policy waits for the cache");

    let settings = policy.set_group(&chat, Report, DelayMinutes::new(5))
        .await.expect("couldn't set the delay");
    assert_eq!(settings.get(Report), Some(DelayMinutes::new(5)));
    assert_eq!(settings.get(Notice), Some(DelayMinutes::new(0)), "the change behind the policy is read back");
    let settings = policy.set_inline(&chat, true)
        .await.expect("couldn't set the inline switch");
    assert_eq!(settings.compresses_inline(), Some(true));
    assert_eq!(policy.settings(&kind).await, settings);

    let settings = policy.follow_the_bot(&chat, Report)
        .await.expect("couldn't hand the group back");
    assert_eq!(settings.get(Report), None);
    assert_eq!(settings.get(Notice), Some(DelayMinutes::new(0)));
    assert_eq!(settings.compresses_inline(), Some(true));

    let settings = policy.reset(&chat)
        .await.expect("couldn't reset the settings");
    assert!(settings.is_default());
    assert!(policy.settings(&kind).await.is_default());
}

/// A database the bot can't reach leaves the chat's messages as the bot is configured.
#[tokio::test]
async fn a_chat_decided_nothing_while_its_setting_cant_be_read() {
    let db = fresh_db().await;
    let chats = Chats::new(db.clone(), Default::default());
    let chat = ChatIdPartiality::Specific(ChatIdKind::ID(TelegramChatId::new(CHAT_ID)));
    chats.set_cleanup_group(&chat, MessageGroup::Report, DelayMinutes::new(5))
        .await.expect("couldn't set the delay");
    db.close().await;

    let policy = CleanupPolicy::new(chats, cache().await, TTL);
    assert!(policy.settings(&chat.kind()).await.is_default());
}

async fn cache() -> Cache {
    Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await
}
