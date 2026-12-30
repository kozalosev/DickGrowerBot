//! Telegram's flood waits: a request refused until some seconds have passed. Not a failure of the
//! bot, only a sign that it asked too often.

#[cfg(test)]
#[path = "tests/flood.rs"]
mod tests;

use std::error::Error;
use std::time::Duration;
use teloxide::payloads::AnswerCallbackQuery;
use teloxide::requests::HasPayload;
use teloxide::RequestError;
use crate::metrics;

/// The flood wait anywhere in the cause chain of `error`, if the chain holds one.
pub fn find(error: &(dyn Error + 'static)) -> Option<Duration> {
    std::iter::successors(Some(error), |&error| error.source())
        .filter_map(|error| error.downcast_ref::<RequestError>())
        .find_map(|error| match error {
            RequestError::RetryAfter(wait) => Some(wait.duration()),
            _ => None,
        })
}

/// Where the user was shown the outcome of a request that changes a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShownIn {
    Message,
    /// Telegram refused the edit with a flood wait, so the answer to the query carries the outcome.
    Answer,
}

/// The answers given in place of an edit Telegram refused with a flood wait. The `Display` strings
/// are the values of the `answer` label of `flood_wait_answers_total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum_macros::Display, strum_macros::EnumIter)]
#[strum(serialize_all = "snake_case")]
pub enum FloodWaitAnswer {
    /// The outcome in an alert, the first time it couldn't be shown.
    ResultAlert,
    /// A stored outcome in a notification, on a later press that couldn't show it either.
    ResultNotification,
    /// A stored outcome finally put on its message by a later press.
    ResultShownLater,
    /// `errors.flood_wait`, for a handler that had no outcome of its own to tell.
    Apology,
}

pub trait FallBackToAlert {
    /// Puts `alert` into the answer to the query when Telegram refused the edit with a flood wait, so
    /// the user still learns the outcome the message couldn't show. Any other error is passed on.
    fn fall_back_to_alert(
        self,
        answer: &mut impl HasPayload<Payload = AnswerCallbackQuery>,
        alert: &str,
    ) -> Result<ShownIn, RequestError>;

    /// The same, as a notification that disappears by itself.
    fn fall_back_to_notification(
        self,
        answer: &mut impl HasPayload<Payload = AnswerCallbackQuery>,
        text: &str,
    ) -> Result<ShownIn, RequestError>;
}

impl FallBackToAlert for Result<(), RequestError> {
    fn fall_back_to_alert(
        self,
        answer: &mut impl HasPayload<Payload = AnswerCallbackQuery>,
        alert: &str,
    ) -> Result<ShownIn, RequestError> {
        fall_back(self, answer, alert, FloodWaitAnswer::ResultAlert)
    }

    fn fall_back_to_notification(
        self,
        answer: &mut impl HasPayload<Payload = AnswerCallbackQuery>,
        text: &str,
    ) -> Result<ShownIn, RequestError> {
        fall_back(self, answer, text, FloodWaitAnswer::ResultNotification)
    }
}

fn fall_back(
    edited: Result<(), RequestError>,
    answer: &mut impl HasPayload<Payload = AnswerCallbackQuery>,
    text: &str,
    kind: FloodWaitAnswer,
) -> Result<ShownIn, RequestError> {
    match edited {
        Ok(()) => Ok(ShownIn::Message),
        Err(RequestError::RetryAfter(wait)) => {
            tracing::warn!(retry_after = ?wait.duration(), answer = %kind,
                "telegram limits the edits in the chat, telling the outcome in the answer");
            metrics::FLOOD_WAIT_ANSWERS.record(kind);
            let payload = answer.payload_mut();
            payload.show_alert = (kind == FloodWaitAnswer::ResultAlert).then_some(true);
            payload.text = Some(fit_alert(text));
            Ok(ShownIn::Answer)
        },
        Err(error) => Err(error),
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
