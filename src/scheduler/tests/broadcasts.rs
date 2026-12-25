use chrono::NaiveDate;
use teloxide::types::Seconds;
use crate::domain::primitives::AttemptsCount;
use crate::domain::primitives::chat::{ChatIdPartiality, InternalChatId, TelegramChatId};
use crate::repo::test::{fresh_db, repos, CHAT_ID};
use super::*;

#[tokio::test]
async fn an_accepted_summary_is_sent() {
    let outcome = outcome(Ok(())).await;
    assert_eq!(outcome, Outcome::Sent);
}

/// A refusal teloxide has a variant for is final: the same payload would get the same answer.
#[tokio::test]
async fn a_final_refusal_is_not_retried() {
    let outcome = outcome(Err(RequestError::Api(ApiError::MessageIsTooLong))).await;
    assert_eq!(outcome, Outcome::Failed);
}

/// Telegram's own 5xx answers arrive as `Unknown`, so it stays worth another attempt.
#[tokio::test]
async fn an_unknown_refusal_is_retried() {
    let error = RequestError::Api(ApiError::Unknown("Internal Server Error".to_owned()));
    let outcome = outcome(Err(error)).await;
    assert_eq!(outcome, Outcome::Retry);
}

#[tokio::test]
async fn a_flood_wait_is_retried() {
    let outcome = outcome(Err(RequestError::RetryAfter(Seconds::from_seconds(5)))).await;
    assert_eq!(outcome, Outcome::Retry);
}

#[tokio::test]
async fn a_kicked_bot_marks_the_chat_unreachable() {
    let (outcome, unreachable) = outcome_in_known_chat(RequestError::Api(ApiError::BotKicked)).await;
    assert_eq!(outcome, Outcome::Unreachable);
    assert!(unreachable);
}

/// A muted bot gets a wording teloxide has no variant for, and it still means the chat is closed.
#[tokio::test]
async fn a_muted_bot_marks_the_chat_unreachable_too() {
    let text = "Bad Request: not enough rights to send text messages to the chat".to_owned();
    let (outcome, unreachable) = outcome_in_known_chat(RequestError::Api(ApiError::Unknown(text))).await;
    assert_eq!(outcome, Outcome::Unreachable);
    assert!(unreachable);
}

#[tokio::test]
async fn a_final_refusal_leaves_the_chat_reachable() {
    let error = RequestError::Api(ApiError::MessageIsTooLong);
    let (outcome, unreachable) = outcome_in_known_chat(error).await;
    assert_eq!(outcome, Outcome::Failed);
    assert!(!unreachable);
}

async fn outcome(result: Result<(), RequestError>) -> Outcome {
    let db = fresh_db().await;
    outcome_of(result, &repos(&db), &broadcast()).await
}

/// The outcome of `error` for a chat the database knows, and whether the chat was marked after it.
async fn outcome_in_known_chat(error: RequestError) -> (Outcome, bool) {
    let db = fresh_db().await;
    let repos = repos(&db);
    let chat_id = TelegramChatId::new(CHAT_ID);
    repos.chats.upsert_chat(&ChatIdPartiality::Specific(chat_id.into()))
        .await.expect("couldn't create the chat");

    let outcome = outcome_of(Err(error), &repos, &broadcast()).await;
    let chat = repos.chats.get_chat(chat_id.into())
        .await.expect("couldn't fetch the chat")
        .expect("the chat should exist");
    (outcome, chat.is_unreachable)
}

fn broadcast() -> ScheduledBroadcast {
    ScheduledBroadcast {
        id: ScheduledBroadcastId::new(1),
        chat_id: TelegramChatId::new(CHAT_ID),
        internal_chat_id: InternalChatId::new(1),
        shrink_date: NaiveDate::from_ymd_opt(2026, 12, 21).expect("a valid date"),
        attempts: AttemptsCount::new(0),
        lang_code: None,
    }
}
