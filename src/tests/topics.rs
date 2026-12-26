use crate::config::{CacheConfig, CacheMode};
use crate::domain::primitives::chat::{ChatIdKind, ChatIdPartiality, TelegramChatId, TopicId};
use crate::repo::test::{fresh_db, CHAT_ID};
use super::*;

const TTL: Duration = Duration::from_hours(1);

/// What the policy has read stays until it is changed through the policy, which forgets it at once
/// and answers with what the database holds.
#[tokio::test]
async fn a_change_through_the_policy_is_seen_at_once() {
    let db = fresh_db().await;
    let chats = Chats::new(db.clone(), Default::default());
    let policy = TopicPolicy::new(chats.clone(), cache().await, TTL);
    let chat = ChatIdPartiality::Specific(ChatIdKind::ID(TelegramChatId::new(CHAT_ID)));
    let kind = chat.kind();
    let (general, games, news) = (TopicId::GENERAL, TopicId::new(42), TopicId::new(43));

    assert!(policy.allowed(&kind).await.is_unrestricted());
    chats.allow_topic(&chat, general)
        .await.expect("couldn't allow the topic");
    assert!(policy.allowed(&kind).await.is_unrestricted(), "a change behind the policy waits for the cache");

    let topics = policy.allow_topic(&chat, games)
        .await.expect("couldn't allow the topic");
    assert_eq!(topics.count(), 2, "the change behind the policy is read back with its own");
    assert!(policy.allows(&kind, games).await);
    assert!(!policy.allows(&kind, news).await);

    let topics = policy.forbid_topic(&chat, games)
        .await.expect("couldn't forbid the topic");
    assert!(topics.allows(general) && !topics.allows(games));
    assert!(!policy.allows(&kind, games).await);

    let topics = policy.allow_all_topics(&chat)
        .await.expect("couldn't allow every topic");
    assert!(topics.is_unrestricted());
    assert!(policy.allows(&kind, news).await);
}

/// A database the bot can't reach doesn't lock the chat out.
#[tokio::test]
async fn a_chat_is_unrestricted_while_its_setting_cant_be_read() {
    let db = fresh_db().await;
    let chats = Chats::new(db.clone(), Default::default());
    let chat = ChatIdPartiality::Specific(ChatIdKind::ID(TelegramChatId::new(CHAT_ID)));
    chats.allow_topic(&chat, TopicId::new(42))
        .await.expect("couldn't allow the topic");
    db.close().await;

    let policy = TopicPolicy::new(chats, cache().await, TTL);
    assert!(policy.allows(&chat.kind(), TopicId::new(43)).await);
}

async fn cache() -> Cache {
    Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await
}
