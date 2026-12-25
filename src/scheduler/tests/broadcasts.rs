use chrono::NaiveDate;
use teloxide::types::Seconds;
use crate::domain::primitives::AttemptsCount;
use crate::domain::primitives::chat::{ChatIdPartiality, InternalChatId, TelegramChatId};
use crate::repo::test::{fresh_db, repos, CHAT_ID};
use super::*;

#[tokio::test]
async fn each_answer_of_telegram_has_its_outcome() {
    use RequestError::{Api, RetryAfter};
    use ApiError::*;

    let db = fresh_db().await;
    let repos = repos(&db);
    let cases = [
        ("accepted", Ok(()), Outcome::Sent),
        // A refusal teloxide has a variant for is final: the same payload would get the same answer.
        ("final", Err(Api(MessageIsTooLong)), Outcome::Failed),
        // Telegram's own 5xx answers arrive as `Unknown`, so they stay worth another attempt.
        ("unknown", Err(Api(Unknown("Internal Server Error".to_owned()))), Outcome::Retry),
        ("flood wait", Err(RetryAfter(Seconds::from_seconds(5))), Outcome::Retry),
    ];
    for (case, result, expected) in cases {
        let outcome = outcome_of(result, &repos, &broadcast(CHAT_ID)).await;
        assert_eq!(outcome, expected, "{case}");
    }
}

#[tokio::test]
async fn only_a_closed_chat_is_marked_unreachable() {
    use ApiError::*;

    let db = fresh_db().await;
    let repos = repos(&db);
    // A muted bot gets a wording teloxide has no variant for, and it still means the chat is closed.
    let muted = "Bad Request: not enough rights to send text messages to the chat".to_owned();
    let cases = [
        ("kicked", BotKicked, Outcome::Unreachable, true),
        ("muted", Unknown(muted), Outcome::Unreachable, true),
        ("final refusal", MessageIsTooLong, Outcome::Failed, false),
    ];
    for (n, (case, error, expected, unreachable)) in (1..).zip(cases) {
        let chat_id = TelegramChatId::new(CHAT_ID - n);
        repos.chats.upsert_chat(&ChatIdPartiality::Specific(chat_id.into()))
            .await.expect("couldn't create the chat");

        let outcome = outcome_of(Err(RequestError::Api(error)), &repos, &broadcast(chat_id.value())).await;
        let chat = repos.chats.get_chat(chat_id.into())
            .await.expect("couldn't fetch the chat")
            .expect("the chat should exist");
        assert_eq!(outcome, expected, "{case}");
        assert_eq!(chat.is_unreachable, unreachable, "{case}");
    }
}

fn broadcast(chat_id: i64) -> ScheduledBroadcast {
    ScheduledBroadcast {
        id: ScheduledBroadcastId::new(1),
        chat_id: TelegramChatId::new(chat_id),
        internal_chat_id: InternalChatId::new(1),
        shrink_date: NaiveDate::from_ymd_opt(2026, 12, 21).expect("a valid date"),
        attempts: AttemptsCount::new(0),
        lang_code: None,
    }
}
