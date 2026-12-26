use serde_json::json;
use crate::config::{CacheConfig, CacheMode, DeletionMode, InlineGroups};
use crate::domain::primitives::{AttemptsCount, LanguageCode};
use crate::domain::primitives::chat::{TelegramChatId, TelegramMessageId};
use crate::fake_telegram::FakeApi;
use crate::handlers::utils::inline_message_id_of;
use crate::repo::test::{fresh_db, repos};
use super::*;

const CHAT_ID: i64 = -1001100294568;
/// Too short to be any of Telegram's formats, so it names no chat.
const UNRESOLVABLE_ID: &str = "AgAAAOEcAABzXwsRJ0Cs2A";

/// A message someone else removed used to be warned first and only found missing a grace
/// period later, at the cost of two requests and a warn-level line for a normal event.
#[test]
fn a_message_gone_before_its_warning_ends_there() {
    let id = ScheduledDeletionId::new(1);
    for gone in [ApiError::MessageToEditNotFound, ApiError::MessageToDeleteNotFound, ApiError::MessageIdInvalid] {
        let outcome = outcome_of_warning(Err(RequestError::Api(gone)), id);
        assert_eq!(outcome, Outcome::RemovedBefore);
    }
}

/// Anything else is transient as far as the warning is concerned: the notice is lost, the
/// deletion is not.
#[test]
fn a_warning_that_merely_failed_still_leads_to_a_deletion() {
    let id = ScheduledDeletionId::new(1);
    assert_eq!(outcome_of_warning(Ok(()), id), Outcome::Warned);

    let transient = RequestError::Api(ApiError::Unknown("Bad Gateway".to_owned()));
    assert_eq!(outcome_of_warning(Err(transient), id), Outcome::Warned);
}

/// A flood wait says nothing about the message, so the warning isn't counted as given.
#[test]
fn a_rate_limited_warning_waits_for_the_flood_wait() {
    let id = ScheduledDeletionId::new(1);
    let outcome = outcome_of_warning(Err(rate_limited(5)), id);
    assert_eq!(outcome, Outcome::RateLimited(Duration::from_secs(5)));
}

/// Only a refusal hands the message over to the placeholder; a transient failure is retried.
#[test]
fn only_a_refused_inline_deletion_falls_back() {
    let deletion = inline_deletion(inline_message_id_of(CHAT_ID), DeletionState::Warned);
    assert_eq!(outcome_of_inline_deletion(Ok(()), &deletion), Some(Outcome::Removed));

    let gone = RequestError::Api(ApiError::MessageToDeleteNotFound);
    assert_eq!(outcome_of_inline_deletion(Err(gone), &deletion), Some(Outcome::RemovedBefore));

    for refused in [ApiError::MessageCantBeDeleted, ApiError::ChatNotFound, ApiError::BotKickedFromSupergroup] {
        assert_eq!(outcome_of_inline_deletion(Err(RequestError::Api(refused)), &deletion), None);
    }

    let transient = RequestError::Api(ApiError::Unknown("Bad Gateway".to_owned()));
    assert_eq!(outcome_of_inline_deletion(Err(transient), &deletion), Some(Outcome::Retry));

    let outcome = outcome_of_inline_deletion(Err(rate_limited(5)), &deletion);
    assert_eq!(outcome, Some(Outcome::RateLimited(Duration::from_secs(5))));
}

/// A message found gone after our own request timed out was most likely deleted by it.
#[test]
fn a_message_gone_after_a_timeout_was_removed_on_retry() {
    let deletion = ScheduledDeletion {
        timed_out: true,
        ..inline_deletion(inline_message_id_of(CHAT_ID), DeletionState::Warned)
    };
    let gone = RequestError::Api(ApiError::MessageToDeleteNotFound);
    assert_eq!(outcome_of_inline_deletion(Err(gone), &deletion), Some(Outcome::RemovedOnRetry));
}

#[test]
fn a_message_that_is_gone_is_not_retried() {
    let gone = RequestError::Api(ApiError::MessageToDeleteNotFound);
    assert!(is_gone(&gone));
    assert!(is_final(&gone));
}

#[test]
fn a_refused_deletion_is_final_but_not_a_success() {
    let refused = RequestError::Api(ApiError::MessageCantBeDeleted);
    assert!(is_refused(&refused));
    assert!(is_final(&refused));
    assert!(!is_gone(&refused));
}

#[test]
fn a_refusal_telegram_words_its_own_way_is_recognized() {
    let refused = RequestError::Api(ApiError::Unknown(
        "Bad Request: not enough rights to delete a message".to_owned()));
    assert!(is_refused(&refused));
    assert!(is_final(&refused));
}

/// A refused command is how `ENABLED` finds out it may not delete in the chat; a refused reply of
/// the bot's own is news.
#[test]
fn only_a_refused_command_is_expected() {
    let refused = RequestError::Api(ApiError::MessageCantBeDeleted);
    assert!(is_expected_refusal(&refused, MessageKind::Command));
    assert!(!is_expected_refusal(&refused, MessageKind::Reply));

    let transient = RequestError::Api(ApiError::Unknown("Bad Gateway".to_owned()));
    assert!(!is_expected_refusal(&transient, MessageKind::Command));
}

/// The first command of a chat that forbids deletion finds out, and the cache remembers it.
#[tokio::test]
async fn a_refused_command_teaches_the_cache() {
    let (outcome, api, cache) = act_on_command(None).await;

    assert_eq!(outcome, Outcome::Failed);
    assert_eq!(api.methods(), ["DeleteMessage"]);
    let known = rights::cached_deletion_right(&cache, ChatId(CHAT_ID)).await;
    assert_eq!(known, Some(false));
}

/// The commands queued before that refusal aren't sent to be refused again, one by one.
#[tokio::test]
async fn a_command_in_a_chat_known_to_forbid_deletion_is_not_sent() {
    let (outcome, api, _) = act_on_command(Some(false)).await;

    assert_eq!(outcome, Outcome::Failed);
    assert!(api.methods().is_empty());
}

#[tokio::test]
async fn a_command_in_a_chat_known_to_allow_deletion_is_deleted() {
    let (_, api, _) = act_on_command(Some(true)).await;

    assert_eq!(api.methods(), ["DeleteMessage"]);
}

#[test]
fn a_rate_limit_is_worth_another_attempt() {
    let rate_limited = rate_limited(5);
    assert!(!is_final(&rate_limited));
    assert!(!is_refused(&rate_limited));
}

/// A refused deletion waits for as long as Telegram asked, rather than spending an attempt.
#[tokio::test]
async fn a_rate_limited_deletion_waits_for_the_flood_wait() {
    let deletion = chat_deletion(MessageKind::Reply, DeletionState::Warned);
    let flood_wait = json!({
        "ok": false,
        "error_code": 429,
        "description": "Too Many Requests: retry after 23",
        "parameters": { "retry_after": 23 }
    });
    let (outcome, api, _) = act_answered(deletion, "", json!({ "ok": true, "result": true }), None, flood_wait).await;

    assert_eq!(outcome, Outcome::RateLimited(Duration::from_secs(23)));
    assert_eq!(api.methods(), ["DeleteMessage"]);
}

#[tokio::test]
async fn an_unpaced_worker_never_waits() {
    let pacer = Pacer::new(RateLimit::new(0));
    let started = std::time::Instant::now();
    for _ in 0..1000 {
        pacer.ready().await;
    }
    assert!(started.elapsed() < Duration::from_millis(500));
}

/// A second's worth goes at once, and the next request waits for its turn.
#[tokio::test]
async fn a_paced_worker_waits_past_its_rate() {
    let pacer = Pacer::new(RateLimit::new(20));
    let started = std::time::Instant::now();
    for _ in 0..20 {
        pacer.ready().await;
    }
    assert!(started.elapsed() < Duration::from_millis(500));

    pacer.ready().await;
    assert!(started.elapsed() >= Duration::from_millis(40));
}

/// A batch whose paced requests outlast the lease gets a longer one.
#[test]
fn a_paced_batch_is_leased_for_as_long_as_it_takes() {
    let configured = Duration::from_mins(5);

    let unpaced = Pacer::new(RateLimit::new(0));
    assert_eq!(unpaced.lease(Limit::new(500), configured), configured);

    let paced = Pacer::new(RateLimit::new(5));
    assert_eq!(paced.lease(Limit::new(50), configured), configured);

    let slow = Pacer::new(RateLimit::new(1));
    let lease = slow.lease(Limit::new(300), configured);
    assert_eq!(lease, Duration::from_secs(600) + LEASE_MARGIN);
}

/// An inline message the bot may delete is warned first, like any other.
#[tokio::test]
async fn an_inline_message_is_warned_before_it_is_deleted() {
    let (outcome, api, _) = act_on_inline(inline_message_id_of(CHAT_ID), "", DeletionState::Created).await;

    assert_eq!(outcome, Outcome::Warned);
    assert_eq!(api.methods(), ["EditMessageText"]);
    assert_eq!(api.calls()[0].1["text"], warning_text());
}

/// The deletion is refused, so the message is edited into the placeholder, and the bot
/// remembers that it may not delete messages there.
#[tokio::test]
async fn an_inline_message_that_cant_be_deleted_is_shrunk_instead() {
    let (outcome, api, cache) = act_on_inline(inline_message_id_of(CHAT_ID), "report", DeletionState::Warned).await;

    assert_eq!(outcome, Outcome::Removed);
    assert_eq!(api.methods(), ["DeleteMessage", "EditMessageText"]);
    let calls = api.calls();
    assert_eq!(calls[0].1["chat_id"], CHAT_ID);
    assert_eq!(calls[0].1["message_id"], 42);
    assert_eq!(calls[1].1["inline_message_id"], inline_message_id_of(CHAT_ID));
    assert_eq!(calls[1].1["text"], placeholder_text());
    let known = rights::cached_deletion_right(&cache, ChatId(CHAT_ID)).await;
    assert_eq!(known, Some(false));
}

/// An earlier attempt timed out after putting the placeholder there, so Telegram finds nothing
/// to change the second time.
#[tokio::test]
async fn a_placeholder_put_in_place_by_a_timed_out_request_is_removed_on_retry() {
    let deletion = ScheduledDeletion {
        timed_out: true,
        ..inline_deletion(inline_message_id_of(CHAT_ID), DeletionState::Warned)
    };
    let (outcome, api, _) = act_on_inline_answered(deletion, "report", not_modified()).await;

    assert_eq!(outcome, Outcome::RemovedOnRetry);
    assert_eq!(api.methods(), ["DeleteMessage", "EditMessageText"]);
}

/// With no timeout behind it, the placeholder can only have been there already.
#[tokio::test]
async fn a_placeholder_already_in_place_is_a_success() {
    let deletion = inline_deletion(inline_message_id_of(CHAT_ID), DeletionState::Warned);
    let (outcome, _, _) = act_on_inline_answered(deletion, "report", not_modified()).await;

    assert_eq!(outcome, Outcome::Removed);
}

/// A group the placeholder is not allowed for keeps its message when the deletion is refused.
#[tokio::test]
async fn an_inline_message_that_may_not_be_shrunk_is_left_alone() {
    let (outcome, api, _) = act_on_inline(inline_message_id_of(CHAT_ID), "", DeletionState::Warned).await;

    assert_eq!(outcome, Outcome::Failed);
    assert_eq!(api.methods(), ["DeleteMessage"]);
}

/// An id that names no chat can only be shrunk, and it is warned about first all the same.
#[tokio::test]
async fn an_inline_message_is_warned_before_it_is_shrunk() {
    let (outcome, api, _) = act_on_inline(UNRESOLVABLE_ID.to_owned(), "report", DeletionState::Created).await;
    assert_eq!(outcome, Outcome::Warned);
    assert_eq!(api.methods(), ["EditMessageText"]);
    assert_eq!(api.calls()[0].1["text"], warning_text());

    let (outcome, api, _) = act_on_inline(UNRESOLVABLE_ID.to_owned(), "report", DeletionState::Warned).await;
    assert_eq!(outcome, Outcome::Removed);
    assert_eq!(api.methods(), ["EditMessageText"]);
    assert_eq!(api.calls()[0].1["text"], placeholder_text());
}

/// A message that will be neither deleted nor shrunk isn't warned about either.
#[tokio::test]
async fn an_inline_message_that_will_stay_is_not_warned_about() {
    let (outcome, api, _) = act_on_inline(UNRESOLVABLE_ID.to_owned(), "", DeletionState::Created).await;

    assert_eq!(outcome, Outcome::Failed);
    assert!(api.methods().is_empty());
}

/// Runs one inline `Report` message through [`Cleaner::act`] against an API that refuses every
/// deletion, with `inline_groups` deciding whether a placeholder is allowed.
async fn act_on_inline(
    inline_message_id: String,
    inline_groups: &str,
    state: DeletionState,
) -> (Outcome, FakeApi, Cache) {
    let deletion = inline_deletion(inline_message_id, state);
    act_on_inline_answered(deletion, inline_groups, json!({ "ok": true, "result": true })).await
}

/// The same, with `edit` as Telegram's answer to every edit.
async fn act_on_inline_answered(
    deletion: ScheduledDeletion,
    inline_groups: &str,
    edit: serde_json::Value,
) -> (Outcome, FakeApi, Cache) {
    act(deletion, inline_groups, edit, None).await
}

/// A run claims what is due and leaves each row in the state Telegram's answer means: a success or a
/// message already gone ends it, a failure worth repeating spends an attempt until none are left, and
/// a flood wait only moves it.
#[tokio::test]
async fn each_answer_to_a_deletion_leaves_its_row_in_the_state_it_means() {
    let db = fresh_db().await;
    let rows = [
        (1, 0, json!({ "ok": true, "result": true })),
        (2, 0, refusal(400, "Bad Request: message to delete not found")),
        (3, 0, refusal(500, "Internal Server Error")),
        (4, 1, refusal(500, "Internal Server Error")),
        (5, 0, json!({ "ok": false, "error_code": 429, "description": "Too Many Requests: retry after 30",
                       "parameters": { "retry_after": 30 } })),
        (6, 0, refusal(403, "Forbidden: bot was kicked from the supergroup chat")),
    ];
    for (message_id, attempts, _) in &rows {
        sqlx::query!(
            "INSERT INTO Scheduled_Message_Deletions (chat_id, message_id, message_kind, message_group, lang_code,
                                                      fire_after, attempts)
                VALUES ($1, $2, 'reply', 'report', 'en', now() - interval '1 second', $3)",
            CHAT_ID, message_id, attempts)
            .execute(&db).await.expect("couldn't schedule the deletion");
    }
    let answers: Vec<_> = rows.iter().map(|(id, _, answer)| (*id, answer.clone())).collect();
    let api = FakeApi::answering(move |_, body| answers.iter()
        .find(|(id, _)| body["message_id"] == *id)
        .map(|(_, answer)| answer.clone())
        .expect("a deletion of a scheduled message")).await;
    let repos = repos(&db);
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    let cleanup = CleanupPolicy::new(repos.chats.clone(), cache.clone(), Duration::from_hours(1));
    let config = SelfDestructionConfig {
        mode: DeletionMode::Enabled,
        report: Duration::from_mins(2),
        batch_size: Limit::new(10),
        concurrency: Limit::new(3),
        lease: Duration::from_mins(1),
        retry_delay: Duration::from_mins(1),
        max_retry_delay: Duration::from_mins(10),
        max_attempts: AttemptsCount::new(2),
        ..Default::default()
    };
    run_pending_deletions(&api.bot, &Pacer::new(RateLimit::new(0)), &repos, &cache, &cleanup, &config,
                          Duration::from_hours(1))
        .await.expect("couldn't run the deletions");

    let states = sqlx::query!(
        r#"SELECT state::text AS "state!", attempts FROM Scheduled_Message_Deletions ORDER BY message_id"#)
        .fetch_all(&db).await.expect("couldn't read the deletions")
        .into_iter()
        .map(|row| (row.state, row.attempts))
        .collect::<Vec<_>>();
    let state = |state: &str, attempts| (state.to_owned(), attempts);
    assert_eq!(states, [
        state("removed", 0),
        state("removed_before", 0),
        state("created", 1),
        state("failed", 2),
        state("created", 0),
        state("failed", 0),
    ]);
    assert_eq!(api.methods().len(), rows.len());
}

/// A message older than Telegram lets the bot delete is finished as expired without a request, and
/// a finished row is removed only once it has been kept for the retention.
#[tokio::test]
async fn an_old_message_expires_and_a_finished_row_is_kept_for_the_retention() {
    let db = fresh_db().await;
    let ago = |hours| Utc::now() - Duration::from_hours(hours);
    let rows = [
        (1, DeletionState::Created, ago(49), None),
        (2, DeletionState::Created, ago(0), None),
        (3, DeletionState::Removed, ago(72), Some(ago(72))),
        (4, DeletionState::Removed, ago(72), Some(ago(1))),
    ];
    for (message_id, state, created_at, finished_at) in rows {
        sqlx::query!(
            "INSERT INTO Scheduled_Message_Deletions (chat_id, message_id, message_kind, message_group, lang_code,
                                                      fire_after, state, created_at, finished_at)
                VALUES ($1, $2, 'reply', 'report', 'en', now() + interval '1 hour', $3, $4, $5)",
            CHAT_ID, message_id, state as DeletionState, created_at, finished_at)
            .execute(&db).await.expect("couldn't schedule the deletion");
    }
    let repos = repos(&db);
    let config = SelfDestructionConfig { expiry_batch_size: Limit::new(10), ..Default::default() };

    expire_stale(&repos, &config).await;
    clean_finished_deletions(&repos, Duration::from_hours(24))
        .await.expect("couldn't clean the finished deletions up");

    let left = sqlx::query!(
        r#"SELECT message_id AS "message_id!", state::text AS "state!" FROM Scheduled_Message_Deletions
            ORDER BY message_id"#)
        .fetch_all(&db).await.expect("couldn't read the deletions")
        .into_iter()
        .map(|row| (row.message_id, row.state))
        .collect::<Vec<_>>();
    let row = |id, state: &str| (id, state.to_owned());
    assert_eq!(left, [row(1, "expired"), row(2, "created"), row(4, "removed")]);
}

/// Runs a user's command in [`CHAT_ID`] through [`Cleaner::act`] against an API that refuses
/// every deletion, with `known` as what the cache knows about the bot's right there.
async fn act_on_command(known: Option<bool>) -> (Outcome, FakeApi, Cache) {
    let deletion = chat_deletion(MessageKind::Command, DeletionState::Created);
    act(deletion, "", json!({ "ok": true, "result": true }), known).await
}

async fn act(
    deletion: ScheduledDeletion,
    inline_groups: &str,
    edit: serde_json::Value,
    known: Option<bool>,
) -> (Outcome, FakeApi, Cache) {
    let refusal = json!({
        "ok": false,
        "error_code": 400,
        "description": "Bad Request: message can't be deleted"
    });
    act_answered(deletion, inline_groups, edit, known, refusal).await
}

/// The same, with `delete` as Telegram's answer to every deletion.
async fn act_answered(
    deletion: ScheduledDeletion,
    inline_groups: &str,
    edit: serde_json::Value,
    known: Option<bool>,
    delete: serde_json::Value,
) -> (Outcome, FakeApi, Cache) {
    let api = FakeApi::start(move |method| match method {
        "DeleteMessage" => delete.clone(),
        _ => edit.clone(),
    }).await;
    let db = fresh_db().await;
    let repos = repos(&db);
    let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
    if let Some(may_delete) = known {
        rights::remember_deletion_right(&cache, ChatId(CHAT_ID), may_delete, Duration::from_hours(1)).await;
    }
    let cleanup = CleanupPolicy::new(repos.chats.clone(), cache.clone(), Duration::from_hours(1));
    let config = SelfDestructionConfig {
        mode: DeletionMode::Enabled,
        report: Duration::from_mins(2),
        warning: Duration::from_secs(15),
        inline_groups: inline_groups.parse::<InlineGroups>().expect("couldn't parse the groups"),
        ..Default::default()
    };
    let pacer = Pacer::new(RateLimit::new(0));
    let cleaner = Cleaner {
        bot: &api.bot, pacer: &pacer, repos: &repos, cache: &cache, cleanup: &cleanup, config: &config,
        bot_admin_ttl: Duration::from_hours(1),
    };

    let outcome = cleaner.act(deletion).await;
    (outcome, api, cache)
}

fn rate_limited(seconds: u32) -> RequestError {
    RequestError::RetryAfter(teloxide::types::Seconds::from_seconds(seconds))
}

fn not_modified() -> serde_json::Value {
    json!({
        "ok": false,
        "error_code": 400,
        "description": "Bad Request: message is not modified: specified new message content and reply markup are exactly the same as a current content and reply markup of the message"
    })
}

fn inline_deletion(inline_message_id: String, state: DeletionState) -> ScheduledDeletion {
    ScheduledDeletion {
        id: ScheduledDeletionId::new(1),
        target: DeletionTarget::InlineMessage(InlineMessageId::new(inline_message_id)),
        kind: MessageKind::Inline,
        group: MessageGroup::Report,
        lang_code: LanguageCode::new("en".to_owned()),
        state,
        created_at: Utc::now(),
        attempts: AttemptsCount::new(0),
        timed_out: false,
    }
}

/// Message 42 of [`CHAT_ID`].
fn chat_deletion(kind: MessageKind, state: DeletionState) -> ScheduledDeletion {
    ScheduledDeletion {
        target: DeletionTarget::ChatMessage {
            chat_id: TelegramChatId::from(ChatId(CHAT_ID)),
            message_id: TelegramMessageId::from(MessageId(42)),
        },
        kind,
        ..inline_deletion(inline_message_id_of(CHAT_ID), state)
    }
}

fn warning_text() -> String {
    t!("self_destruction.warning", locale = "en", seconds = 15).into_owned()
}

fn placeholder_text() -> String {
    t!("self_destruction.placeholder", locale = "en").into_owned()
}

fn refusal(code: u16, description: &str) -> serde_json::Value {
    json!({ "ok": false, "error_code": code, "description": description })
}
