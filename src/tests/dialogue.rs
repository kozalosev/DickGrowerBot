use super::*;
use crate::config::{CacheConfig, CacheMode};

const A_MINUTE: Duration = Duration::from_mins(1);

#[derive(Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
enum TestState {
    #[default]
    Start,
    Requested(String),
}

#[tokio::test]
async fn a_dialogue_survives_a_round_trip() {
    let storage = storage().await;
    let chat_id = ChatId(1);

    let nothing = Arc::clone(&storage).get_dialogue(chat_id).await
        .expect("reading an absent dialogue must succeed");
    assert_eq!(nothing, None);

    Arc::clone(&storage).update_dialogue(chat_id, TestState::Requested("code".to_owned()))
        .await.expect("couldn't write the dialogue");
    let stored = Arc::clone(&storage).get_dialogue(chat_id).await
        .expect("couldn't read the dialogue");
    assert_eq!(stored, Some(TestState::Requested("code".to_owned())));
}

/// The regression this guards: `enter_dialogue` calls `Dialogue::get_or_default`, which
/// *writes* the default when it finds nothing — and one of the two branches it sits behind
/// matches every message the bot sees. Storing the starting state would be a write per message
/// in every chat, for a conversation nobody has started.
#[tokio::test]
async fn the_starting_state_is_kept_by_keeping_nothing() {
    let storage = storage().await;
    let chat_id = ChatId(2);

    Arc::clone(&storage).update_dialogue(chat_id, TestState::Start)
        .await.expect("couldn't write the dialogue");
    let stored = Arc::clone(&storage).get_dialogue(chat_id).await
        .expect("reading must succeed");
    assert_eq!(stored, None, "the default state must leave no key behind");

    // And it clears a conversation that had started, since absent reads back as the default.
    Arc::clone(&storage).update_dialogue(chat_id, TestState::Requested("code".to_owned()))
        .await.expect("couldn't write the dialogue");
    Arc::clone(&storage).update_dialogue(chat_id, TestState::Start)
        .await.expect("couldn't write the dialogue");
    let stored = Arc::clone(&storage).get_dialogue(chat_id).await
        .expect("reading must succeed");
    assert_eq!(stored, None);
}

/// `Dialogue::exit` is called on a conversation that never started — `/promo <code>` answers
/// straight away — and one that is already over is not an error.
#[tokio::test]
async fn ending_a_dialogue_that_is_not_there_is_fine() {
    let storage = storage().await;
    let chat_id = ChatId(7);

    Arc::clone(&storage).remove_dialogue(chat_id).await
        .expect("ending a dialogue nobody started must succeed");

    Arc::clone(&storage).update_dialogue(chat_id, TestState::Requested("code".to_owned()))
        .await.expect("couldn't write the dialogue");
    Arc::clone(&storage).remove_dialogue(chat_id).await
        .expect("couldn't end the dialogue");

    let gone = Arc::clone(&storage).get_dialogue(chat_id).await
        .expect("reading an ended dialogue must succeed");
    assert_eq!(gone, None);
}

/// Two chats are two conversations, and so are two commands in one chat.
#[tokio::test]
async fn dialogues_of_other_chats_and_commands_are_left_alone() {
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let promo: Arc<CachedDialogueStorage<TestState>> = CachedDialogueStorage::new(&cache, "promo", A_MINUTE);
    let support: Arc<CachedDialogueStorage<TestState>> = CachedDialogueStorage::new(&cache, "support", A_MINUTE);

    Arc::clone(&promo).update_dialogue(ChatId(3), TestState::Start)
        .await.expect("couldn't write the dialogue");

    let other_command = Arc::clone(&support).get_dialogue(ChatId(3)).await
        .expect("reading must succeed");
    assert_eq!(other_command, None);
    let other_chat = Arc::clone(&promo).get_dialogue(ChatId(4)).await
        .expect("reading must succeed");
    assert_eq!(other_chat, None);
}

/// Nothing here owns a clock but us — the store is local and no container is involved — so the
/// waiting is advanced through rather than lived through, and the test can use a lifetime of a
/// realistic length instead of one shortened to keep the suite quick.
#[tokio::test(start_paused = true)]
async fn an_abandoned_dialogue_is_forgotten() {
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let storage: Arc<CachedDialogueStorage<TestState>> =
        CachedDialogueStorage::new(&cache, "promo", A_MINUTE);

    Arc::clone(&storage).update_dialogue(ChatId(5), TestState::Start)
        .await.expect("couldn't write the dialogue");
    tokio::time::sleep(A_MINUTE + Duration::from_secs(1)).await;

    let gone = Arc::clone(&storage).get_dialogue(ChatId(5)).await
        .expect("reading must succeed");
    assert_eq!(gone, None);
}

/// The store an operator switched off keeps dialogues anyway: without one, a command with a
/// second step could never reach it.
#[tokio::test]
async fn a_disabled_store_still_holds_a_dialogue() {
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Disabled)).await;
    let storage: Arc<CachedDialogueStorage<TestState>> =
        CachedDialogueStorage::new(&cache, "promo", A_MINUTE);

    let started = TestState::Requested("code".to_owned());
    Arc::clone(&storage).update_dialogue(ChatId(6), started)
        .await.expect("couldn't write the dialogue");
    let stored = Arc::clone(&storage).get_dialogue(ChatId(6)).await
        .expect("couldn't read the dialogue");
    assert_eq!(stored, Some(TestState::Requested("code".to_owned())));
}

#[tokio::test]
async fn a_group_holds_no_dialogue() {
    let storage = storage().await;
    let group = ChatId(-1001234567890);

    let started = Arc::clone(&storage).update_dialogue(group, TestState::Requested("code".into()))
        .await;
    let forgotten = Arc::clone(&storage).update_dialogue(group, TestState::Start)
        .await;
    let stored = Arc::clone(&storage).get_dialogue(group)
        .await.expect("couldn't read the dialogue");

    assert!(matches!(started, Err(DialogueStorageError::NotPrivate)), "{started:?}");
    assert!(forgotten.is_ok(), "{forgotten:?}");
    assert_eq!(stored, None);
}

async fn storage() -> Arc<CachedDialogueStorage<TestState>> {
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    CachedDialogueStorage::new(&cache, "test", A_MINUTE)
}
