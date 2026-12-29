use super::*;
use crate::config::{CacheConfig, CacheMode};

/// Two services over one store stand in for two instances of the bot — the case a set held per
/// process could not serve, and the reason the lock moved into the store.
#[tokio::test]
async fn one_battle_is_answered_once_however_many_instances_ask() {
    let (first, second) = two_instances(CacheMode::Local).await;
    let battle = offer(1);

    let guard = first.try_lock(battle.clone()).await;
    assert!(guard.is_some());
    assert!(second.try_lock(battle.clone()).await.is_none());
}

#[tokio::test]
async fn the_battle_is_free_again_once_the_guard_is_dropped() {
    let (first, second) = two_instances(CacheMode::Local).await;
    let battle = offer(2);

    drop(first.try_lock(battle.clone()).await);
    // The guard frees the key from a task of its own, since dropping can't await.
    tokio::time::sleep(Duration::from_millis(100)).await;

    assert!(second.try_lock(battle.clone()).await.is_some());
}

/// Another battle is another key, so an attack on one never blocks the other.
#[tokio::test]
async fn two_battles_do_not_block_each_other() {
    let (locks, _) = two_instances(CacheMode::Local).await;

    let _first = locks.try_lock(offer(3)).await.expect("the first battle must be free");
    assert!(locks.try_lock(offer(4)).await.is_some());
}

/// A refusal is seen by every instance and stays with its message: the same offer on another one
/// stands.
#[tokio::test]
async fn a_refusal_is_remembered_for_its_message_alone() {
    let (first, second) = two_instances(CacheMode::Disabled).await;
    let chat_message = |message_id| DeletionTarget::ChatMessage {
        chat_id: TelegramChatId::new(-1001234567890),
        message_id: TelegramMessageId::new(message_id),
    };
    let inline_message = |id: &str| DeletionTarget::InlineMessage(InlineMessageId::new(id.to_owned()));

    first.remember_refusal(&chat_message(1)).await;
    first.remember_refusal(&inline_message("first")).await;

    assert!(second.is_refused(&chat_message(1)).await);
    assert!(second.is_refused(&inline_message("first")).await);
    assert!(!second.is_refused(&chat_message(2)).await);
    assert!(!second.is_refused(&inline_message("second")).await);
}

/// Turning the caching off must not turn this off with it: a battle answered twice is the bug
/// the lock exists for, not a setting.
#[tokio::test]
async fn a_disabled_cache_still_locks() {
    let (first, second) = two_instances(CacheMode::Disabled).await;
    let battle = offer(5);

    assert!(first.try_lock(battle.clone()).await.is_some());
    assert!(second.try_lock(battle.clone()).await.is_none());
}

fn offer(timestamp: i64) -> OfferKey {
    OfferKey {
        initiator: UserId::new(1),
        bet: Bet::new(5),
        timestamp: NewLayoutValue::Some(timestamp),
    }
}

/// Two services over one store, which is what two instances of the bot amount to.
async fn two_instances(mode: CacheMode) -> (BattleLocks, BattleLocks) {
    let cache = Cache::connect(CacheConfig::without_redis(mode)).await;
    let ttl = Duration::from_secs(30);
    (BattleLocks::new(&cache, ttl), BattleLocks::new(&cache, ttl))
}
