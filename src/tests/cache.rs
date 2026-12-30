use super::*;
use crate::test_containers::SharedContainer;

const A_MINUTE: Duration = Duration::from_mins(1);

/// Stands in for the real keys, which live with the values they name rather than here.
///
/// Keyed by the process as well as by the test, because the server is **reused between runs**:
/// a key written with a lifetime of a minute is still there when the suite is run again, and
/// the second run would read the first one's values. The per-test databases in
/// [`crate::repo::test`] are named for the same reason.
#[derive(Clone, Copy)]
struct TestKey(u8);

impl Display for TestKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "test:{}:{}", std::process::id(), self.0)
    }
}

impl CacheKey for TestKey {}

static CONTAINER: SharedContainer = SharedContainer::new(
    "cache", "valkey/valkey", "9-alpine", 6379, &["Ready to accept connections"]);

/// Every key carries the bot's own prefix. Nothing else would notice it going missing: a key
/// written and read by the same wrong name still works, and the collision only shows up on a
/// server somebody else is also using.
#[test]
fn a_key_names_the_bot_it_belongs_to() {
    let key = full_key(TestKey(0));
    assert!(key.starts_with("dgb:"), "the key must name the bot, got {key}");
    assert!(key.ends_with(&TestKey(0).to_string()), "and keep what the key type rendered");
}

#[tokio::test]
async fn a_value_survives_a_round_trip() {
    on_both_backends(|cache| async move {
        let key = TestKey(1);

        cache.set_flag(key, true, A_MINUTE).await;
        assert_eq!(cache.get_flag(key).await, Some(true));

        cache.set_flag(key, false, A_MINUTE).await;
        assert_eq!(cache.get_flag(key).await, Some(false));
    }).await;
}

#[tokio::test]
async fn a_structured_value_survives_a_round_trip() {
    on_both_backends(|cache| async move {
        let key = TestKey(2);
        let value = vec!["a".to_owned(), "b".to_owned()];

        cache.set_json(key, &value, A_MINUTE).await;
        assert_eq!(cache.get_json::<Vec<String>>(key).await, Some(value));
    }).await;
}

#[tokio::test]
async fn an_absent_key_is_nothing_known() {
    on_both_backends(|cache| async move {
        assert_eq!(cache.get_flag(TestKey(3)).await, None);
    }).await;
}

#[tokio::test]
async fn a_value_stops_being_known_once_its_time_is_up() {
    on_both_backends(|cache| async move {
        let key = TestKey(4);

        cache.set_flag(key, false, Duration::from_secs(1)).await;
        assert_eq!(cache.get_flag(key).await, Some(false));

        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(cache.get_flag(key).await, None);
    }).await;
}

#[tokio::test]
async fn a_removed_value_is_gone_and_says_it_was_there() {
    on_both_backends(|cache| async move {
        let key = TestKey(5);

        assert!(!cache.remove(key).await);
        cache.set_flag(key, true, A_MINUTE).await;
        assert!(cache.remove(key).await);
        assert_eq!(cache.get_flag(key).await, None);
    }).await;
}

#[tokio::test]
async fn a_lock_is_taken_once_and_freed_by_its_holder() {
    on_both_backends(|cache| async move {
        let key = TestKey(6);

        let token = cache.lock(key, A_MINUTE).await.expect("the key must be free");
        assert_eq!(cache.lock(key, A_MINUTE).await, None);

        assert!(cache.unlock(key, &token).await);
        assert!(cache.lock(key, A_MINUTE).await.is_some());
    }).await;
}

#[tokio::test]
async fn a_lock_frees_itself_when_its_time_is_up() {
    on_both_backends(|cache| async move {
        let key = TestKey(7);

        assert!(cache.lock(key, Duration::from_secs(1)).await.is_some());
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(cache.lock(key, Duration::from_secs(1)).await.is_some());
    }).await;
}

#[tokio::test]
async fn a_counter_counts_its_hits() {
    on_both_backends(|cache| async move {
        let key = TestKey(30);

        assert_eq!(cache.increment(key, A_MINUTE).await, Some(1));
        assert_eq!(cache.increment(key, A_MINUTE).await, Some(2));
        assert_eq!(cache.increment(key, A_MINUTE).await, Some(3));
    }).await;
}

/// The window is fixed: the later hits don't push its end, or a steady stream would never let
/// the counter go.
#[tokio::test]
async fn a_counter_starts_again_once_its_window_is_over() {
    on_both_backends(|cache| async move {
        let key = TestKey(31);

        assert_eq!(cache.increment(key, Duration::from_secs(1)).await, Some(1));
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(cache.increment(key, Duration::from_secs(1)).await, Some(2));
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert_eq!(cache.increment(key, Duration::from_secs(1)).await, Some(1));
    }).await;
}

/// A holder that outran its lifetime has already lost the lock. Freeing it then must leave the
/// hold that replaced it alone, or a third caller gets in while the second is still working —
/// which is the whole failure a lock is taken against.
#[tokio::test]
async fn a_stale_holder_cannot_free_somebody_else_s_lock() {
    on_both_backends(|cache| async move {
        let key = TestKey(14);

        let stale = cache.lock(key, Duration::from_secs(1)).await.expect("the key must be free");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let fresh = cache.lock(key, A_MINUTE).await.expect("the lifetime must have run out");

        assert!(!cache.unlock(key, &stale).await, "the stale token must free nothing");
        assert_eq!(cache.lock(key, A_MINUTE).await, None, "the fresh hold must have survived");
        assert!(cache.unlock(key, &fresh).await);
    }).await;
}

#[tokio::test]
async fn a_hit_never_reaches_the_loader() {
    on_both_backends(|cache| async move {
        let key = TestKey(8);
        // `read_through` takes a counter pair rather than naming one, and which pair is nothing
        // to this test: it asserts on what the loader was asked for, not on what was counted.
        // So it borrows a real one instead of making `metrics` expose its constructor.
        let counters = &metrics::CHAT_TOPICS;

        let loaded = cache.read_through(key, A_MINUTE, counters, || async { 42u8 }).await;
        assert_eq!(loaded, 42);

        let cached: u8 = cache.read_through(key, A_MINUTE, counters, || async {
            panic!("the loader must not be called for a value that is cached")
        }).await;
        assert_eq!(cached, 42);

        // Forgetting the value is what sends the next lookup back to the loader.
        cache.remove(key).await;
        let reloaded = cache.read_through(key, A_MINUTE, counters, || async { 43u8 }).await;
        assert_eq!(reloaded, 43);
    }).await;
}

#[tokio::test]
async fn a_disabled_cache_knows_nothing_and_keeps_nothing() {
    let cache = disabled();

    cache.set_flag(TestKey(9), true, A_MINUTE).await;
    assert_eq!(cache.get_flag(TestKey(9)).await, None);

    // Nothing is held, so nothing is ever locked either.
    assert!(cache.lock(TestKey(10), A_MINUTE).await.is_some());
    assert!(cache.lock(TestKey(10), A_MINUTE).await.is_some());
}

/// The two tenants that can't work without somewhere to put a value get one anyway.
#[tokio::test]
async fn a_disabled_cache_still_lends_a_local_one() {
    let cache = disabled().or_local();

    cache.set_flag(TestKey(11), true, A_MINUTE).await;
    assert_eq!(cache.get_flag(TestKey(11)).await, Some(true));

    assert!(cache.lock(TestKey(12), A_MINUTE).await.is_some());
    assert_eq!(cache.lock(TestKey(12), A_MINUTE).await, None);
}

#[tokio::test]
async fn an_unreachable_server_leaves_a_working_local_store() {
    // Port 1 is never a Redis; the bot must run anyway.
    let cache = Cache::connect(CacheConfig::redis("redis://localhost:1/".to_owned())).await;

    cache.set_flag(TestKey(13), true, A_MINUTE).await;
    assert_eq!(cache.get_flag(TestKey(13)).await, Some(true));
}

/// `RedisHealth::record` must hand back exactly what it was given — every Redis arm relies on
/// chaining `.inspect_err`/`.ok`/`.is_ok_and` onto its result unchanged.
#[test]
fn redis_health_record_passes_the_result_through() {
    let health = RedisHealth::new();
    assert_eq!(health.record::<u8, &str>(Ok(5)), Ok(5));
    assert_eq!(health.record::<u8, &str>(Err("boom")), Err("boom"));
}

#[test]
fn redis_health_falls_back_on_the_first_failure_and_recovers_on_one_success() {
    let health = RedisHealth::new();
    assert!(!health.is_degraded());

    let _ = health.record::<(), ()>(Err(()));
    assert!(health.is_degraded(), "one failure must be enough to trip it");

    let _ = health.record::<(), ()>(Ok(()));
    assert!(!health.is_degraded(), "one success must undo it");
}

/// After that first failure, a call stops trying Redis altogether and starts working again
/// against [`RedisState::fallback`] — this is what makes the real fallback more than a fast
/// miss: a lock or a dialogue kept during the outage actually means what it says.
/// [`spawn_redis_health_check`] is what notices Redis is back, lets calls use it again, and
/// syncs what the outage wrote into the fallback into Redis before `Backend::route` stops
/// reading from it — see [`sync_fallback_to_redis`].
///
/// Paused rather than stopped: Docker Desktop hands a *stopped* container a new host port on
/// its next start, which would leave `cache` pointed at a port nothing listens on any more and
/// make recovery untestable for a reason that has nothing to do with this file. A paused
/// container keeps its port and freezes instead, which the client sees as a server that stopped
/// answering — the same thing a live outage looks like. A container of its own, not
/// [`CONTAINER`]: pausing the one every other test in this file shares would break them.
#[tokio::test]
async fn a_sustained_outage_falls_back_to_a_working_store_and_recovers_on_its_own() {
    let (container, cache) = a_cache_with_its_own_container().await;
    let Backend::Redis(state) = &cache.backend else { panic!("must have connected to Redis") };
    let key = TestKey(16);

    container.pause().await.expect("couldn't pause the container");
    let result = tokio::time::timeout(Duration::from_secs(5), cache.get_flag(key)).await
        .expect("a call against a dead server must fail on its own, not hang until this timeout");
    assert_eq!(result, None, "a call against a dead server is a miss, like every other failure here");
    assert!(state.health.is_degraded(), "the failure must have tripped the fallback");

    let started = Instant::now();
    cache.set_flag(key, true, A_MINUTE).await;
    assert_eq!(cache.get_flag(key).await, Some(true),
        "a degraded backend must actually work against its fallback store, not just miss");
    assert!(started.elapsed() < Duration::from_millis(200),
        "and must not even try the dead server while degraded");

    container.unpause().await.expect("couldn't unpause the container");
    tokio::time::timeout(REDIS_HEALTH_CHECK_INTERVAL * 6, async {
        while state.health.is_degraded() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }).await.expect("the health check must notice Redis answers again");

    assert_eq!(cache.get_flag(key).await, Some(true),
        "what the outage wrote must have been synced into Redis, not left behind in the fallback");
    assert!(state.fallback.entries().is_empty(), "and the fallback must have been drained of it");
}

/// Two more properties of a healthy `Redis`, each seeded directly rather than paid for with a
/// real outage — that end-to-end path is the test above. They share one container, since
/// neither ever pauses or stops it the way that one does.
#[tokio::test]
async fn a_healthy_redis_syncs_a_seeded_fallback_and_stops_its_idle_sweeper() {
    let (_container, cache) = a_cache_with_its_own_container().await;
    let Backend::Redis(state) = &cache.backend else { panic!("must have connected to Redis") };

    // sync_fallback_to_redis: two entries, not one — sync sends every entry as a single
    // pipeline, and this is what proves more than one command in it actually lands.
    let (first, second) = (TestKey(18), TestKey(19));
    state.fallback.insert(&full_key(first), TRUE.to_vec(), A_MINUTE);
    state.fallback.insert(&full_key(second), FALSE.to_vec(), A_MINUTE);
    sync_fallback_to_redis(state).await;
    assert_eq!(cache.get_flag(first).await, Some(true), "the first synced value must be readable");
    assert_eq!(cache.get_flag(second).await, Some(false), "and the second, from the same pipeline");
    assert!(state.fallback.entries().is_empty(), "and both gone from the fallback");

    // The idle-sweeper teardown: seed a running sweeper directly rather than paying for
    // another outage to start one, and ask spawn_redis_health_check for a short idle_timeout.
    *lock(&state.fallback_sweeper) = Some(state.fallback.spawn_sweeper());
    assert!(!state.health.is_degraded(), "healthy since connect, with nothing having failed");
    spawn_redis_health_check(state.clone(), Duration::from_millis(50));
    tokio::time::timeout(REDIS_HEALTH_CHECK_INTERVAL * 2, async {
        while lock(&state.fallback_sweeper).is_some() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.expect("an idle sweeper must be stopped once Redis has been healthy long enough");
}

/// A Valkey container of its own, not [`CONTAINER`]: stopping the one every other test in this
/// file shares would break them.
async fn a_cache_with_its_own_container() -> (testcontainers::ContainerAsync<testcontainers::GenericImage>, Cache) {
    use testcontainers::GenericImage;
    use testcontainers::core::{IntoContainerPort, WaitFor};
    use testcontainers::runners::AsyncRunner;

    let container = GenericImage::new("valkey/valkey", "9-alpine")
        .with_exposed_port(6379.tcp())
        .with_wait_for(WaitFor::message_on_stdout("Ready to accept connections"))
        .start().await.expect("couldn't start a Valkey container of its own");
    let port = container.get_host_port_ipv4(6379).await.expect("couldn't fetch its port");
    let cache = Cache::connect(CacheConfig::redis(format!("redis://localhost:{port}/"))).await;
    (container, cache)
}

/// Runs the scenario against both live backends, so that every assertion above holds for
/// either.
///
/// The two run **at once** rather than one after the other: a scenario that waits for a
/// lifetime to run out then waits once instead of twice, and the two stores share no state to
/// race over — the local one is built here and belongs to this test, and the keys are a test's
/// own. The whole test binary shares one server, which is why a test that needs isolation asks
/// for a key of its own.
async fn on_both_backends<F, Fut>(scenario: F)
where
    F: Fn(Cache) -> Fut,
    Fut: Future<Output = ()>,
{
    let port = CONTAINER.port().await;
    let redis = Cache::connect(CacheConfig::redis(format!("redis://localhost:{port}/"))).await;
    let local = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    tokio::join!(scenario(redis), scenario(local));
}

fn disabled() -> Cache {
    Cache { backend: Backend::Disabled(LocalStore::default()) }
}
