use super::*;
use crate::config::{CacheConfig, CacheMode};
use crate::handlers::utils::callbacks::InvalidCallbackData;

#[derive(Display)]
#[display("{_0}")]
struct TestCallbackData(u8);

impl TryFrom<String> for TestCallbackData {
    type Error = InvalidCallbackData;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse().map(Self).map_err(|_| InvalidCallbackData::NoData)
    }
}

impl CallbackDataWithPrefix for TestCallbackData {
    fn prefix() -> &'static str {
        "test"
    }
}

/// Two services over one store stand in for two instances of the bot — the case a set held per
/// process could not serve, and the reason the lock moved into the store.
#[tokio::test]
async fn one_battle_is_answered_once_however_many_instances_ask() {
    let (first, second) = two_instances(CacheMode::Local).await;
    let battle = TestCallbackData(1);

    let guard = first.try_lock(&battle).await;
    assert!(guard.is_some());
    assert!(second.try_lock(&battle).await.is_none());
}

#[tokio::test]
async fn the_battle_is_free_again_once_the_guard_is_dropped() {
    let (first, second) = two_instances(CacheMode::Local).await;
    let battle = TestCallbackData(2);

    drop(first.try_lock(&battle).await);
    // The guard frees the key from a task of its own, since dropping can't await.
    tokio::time::sleep(Duration::from_millis(100)).await;

    assert!(second.try_lock(&battle).await.is_some());
}

/// Another battle is another key, so an attack on one never blocks the other.
#[tokio::test]
async fn two_battles_do_not_block_each_other() {
    let (locks, _) = two_instances(CacheMode::Local).await;

    let _first = locks.try_lock(&TestCallbackData(3)).await.expect("the first battle must be free");
    assert!(locks.try_lock(&TestCallbackData(4)).await.is_some());
}

/// Turning the caching off must not turn this off with it: a battle answered twice is the bug
/// the lock exists for, not a setting.
#[tokio::test]
async fn a_disabled_cache_still_locks() {
    let (first, second) = two_instances(CacheMode::Disabled).await;
    let battle = TestCallbackData(5);

    assert!(first.try_lock(&battle).await.is_some());
    assert!(second.try_lock(&battle).await.is_none());
}

/// Two services over one store, which is what two instances of the bot amount to.
async fn two_instances(mode: CacheMode) -> (BattleLocks, BattleLocks) {
    let cache = Cache::connect(CacheConfig::without_redis(mode)).await;
    let ttl = Duration::from_secs(30);
    (BattleLocks::new(&cache, ttl), BattleLocks::new(&cache, ttl))
}
