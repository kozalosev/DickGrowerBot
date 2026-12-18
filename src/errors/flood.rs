//! Telegram's flood waits: a request refused until some seconds have passed. Not a failure of the
//! bot, only a sign that it asked too often.

use std::error::Error;
use std::time::Duration;
use teloxide::payloads::AnswerCallbackQuery;
use teloxide::requests::{HasPayload, Output, Request};
use teloxide::RequestError;

const MIN_WAIT: Duration = Duration::from_secs(1);

/// The flood wait anywhere in the cause chain of `error`, if the chain holds one.
pub fn find(error: &(dyn Error + 'static)) -> Option<Duration> {
    std::iter::successors(Some(error), |&error| error.source())
        .filter_map(|error| error.downcast_ref::<RequestError>())
        .find_map(|error| match error {
            RequestError::RetryAfter(wait) => Some(wait.duration()),
            _ => None,
        })
}

pub trait RetryFloodWait: Request<Err = RequestError> + Send + Sync + Sized
where
    Output<Self>: Send,
{
    /// Sends the request, and sends it again after each flood wait for as long as the waits fit in
    /// `budget`. The wait that doesn't fit comes back as the error.
    fn retrying(self, budget: Duration) -> impl Future<Output = Result<Output<Self>, RequestError>> + Send {
        async move {
            let mut left = budget;
            loop {
                let result = self.send_ref().await;
                let Err(RequestError::RetryAfter(wait)) = &result else {
                    return result
                };
                // a wait of zero would let the loop spin without ever spending the budget
                let wait = wait.duration().max(MIN_WAIT);
                let Some(rest) = left.checked_sub(wait) else {
                    return result
                };
                tracing::info!(retry_after = ?wait, budget_left = ?rest, "waiting out a flood wait");
                tokio::time::sleep(wait).await;
                left = rest;
            }
        }
    }
}

impl<R> RetryFloodWait for R
where
    R: Request<Err = RequestError> + Send + Sync,
    Output<R>: Send,
{}

pub trait FallBackToAlert {
    /// Puts `alert` into the answer to the query when Telegram refused the edit with a flood wait, so
    /// the user still learns the outcome the message couldn't show. Any other result is passed on.
    fn fall_back_to_alert(
        self,
        answer: &mut impl HasPayload<Payload = AnswerCallbackQuery>,
        alert: &str,
    ) -> Result<(), RequestError>;
}

impl FallBackToAlert for Result<(), RequestError> {
    fn fall_back_to_alert(
        self,
        answer: &mut impl HasPayload<Payload = AnswerCallbackQuery>,
        alert: &str,
    ) -> Result<(), RequestError> {
        self.or_else(|error| {
            let RequestError::RetryAfter(wait) = error else {
                return Err(error)
            };
            tracing::warn!(retry_after = ?wait.duration(), "telegram limits the edits in the chat, telling the outcome in an alert");
            let payload = answer.payload_mut();
            payload.show_alert = Some(true);
            payload.text = Some(fit_alert(alert));
            Ok(())
        })
    }
}

/// The text cut to the 200 characters an alert may hold, with an ellipsis where it was cut.
/// Telegram counts them in UTF-16 code units.
fn fit_alert(text: &str) -> String {
    const MAX_ALERT_LENGTH: usize = 200;
    if text.encode_utf16().count() <= MAX_ALERT_LENGTH {
        return text.to_owned()
    }
    let kept: String = text.chars()
        .scan(0, |length, c| {
            *length += c.len_utf16();
            (*length < MAX_ALERT_LENGTH).then_some(c)
        })
        .collect();
    format!("{kept}…")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use anyhow::Context;
    use serde_json::{json, Value};
    use teloxide::requests::Requester;
    use teloxide::types::{ChatId, MessageId, Seconds};
    use teloxide::RequestError;
        use crate::fake_telegram::FakeApi;
    use super::{find, RetryFloodWait, fit_alert};

    #[test]
    fn a_flood_wait_is_found_under_a_context() {
        let error = Err::<(), _>(RequestError::RetryAfter(Seconds::from_seconds(7)))
            .context("couldn't edit the message")
            .expect_err("must fail");
        assert_eq!(find(error.as_ref()), Some(Duration::from_secs(7)));
    }

    #[test]
    fn another_refusal_is_no_flood_wait() {
        let error = RequestError::Api(teloxide::ApiError::MessageCantBeEdited);
        assert_eq!(find(&error), None);
    }

    #[tokio::test]
    async fn a_short_flood_wait_is_waited_out() {
        let api = refusing(1, 1).await;
        let edited = edit(&api, Duration::from_secs(5)).await;
        assert!(edited.is_ok(), "{edited:?}");
        assert_eq!(api.methods().len(), 2);
    }

    #[tokio::test]
    async fn a_flood_wait_longer_than_the_budget_fails_at_once() {
        let api = refusing(1, 30).await;
        let edited = edit(&api, Duration::from_secs(5)).await;
        assert!(matches!(edited, Err(RequestError::RetryAfter(_))), "{edited:?}");
        assert_eq!(api.methods().len(), 1);
    }

    /// Two waits of a second spend a budget of two, so the third refusal is the answer.
    #[tokio::test]
    async fn the_budget_is_spent_across_the_retries() {
        let api = refusing(3, 1).await;
        let edited = edit(&api, Duration::from_secs(2)).await;
        assert!(matches!(edited, Err(RequestError::RetryAfter(_))), "{edited:?}");
        assert_eq!(api.methods().len(), 3);
    }

    #[tokio::test]
    async fn a_zero_budget_never_retries() {
        let api = refusing(1, 1).await;
        let edited = edit(&api, Duration::from_secs(0)).await;
        assert!(matches!(edited, Err(RequestError::RetryAfter(_))), "{edited:?}");
        assert_eq!(api.methods().len(), 1);
    }

    async fn edit(api: &FakeApi, budget: Duration) -> Result<(), RequestError> {
        api.bot.edit_message_text(ChatId(-1001234567890), MessageId(5), "text")
            .retrying(budget)
            .await
            .map(drop)
    }

    /// A fake API that refuses the first `times` requests with a flood wait of `seconds`, and
    /// accepts the rest.
    async fn refusing(times: usize, seconds: u32) -> FakeApi {
        let calls = Arc::new(AtomicUsize::new(0));
        FakeApi::start(move |_| -> Value {
            if calls.fetch_add(1, Ordering::SeqCst) < times {
                json!({"ok": false, "error_code": 429, "description": format!("Too Many Requests: retry after {seconds}"),
                    "parameters": {"retry_after": seconds}})
            } else {
                json!({"ok": true, "result": {
                    "message_id": 5, "date": 1675229140, "text": "text",
                    "chat": {"id": -1001234567890_i64, "title": "chat", "type": "supergroup"},
                }})
            }
        }).await
    }

    #[test]
    fn a_short_text_fits_an_alert_as_it_is() {
        assert_eq!(fit_alert("🏆 tester won 5 cm"), "🏆 tester won 5 cm");
    }

    /// An emoji takes two UTF-16 units, which is how Telegram counts an alert's length.
    #[test]
    fn a_long_text_is_cut_to_the_alert_limit() {
        let text = "🏆".repeat(150);
        let alert = fit_alert(&text);
        assert!(alert.encode_utf16().count() <= 200, "{alert}");
        assert!(alert.ends_with('…'), "{alert}");
    }
}
