//! Telegram's refusals that mean the bot can't write to the chat at all: it was kicked, blocked or
//! muted, or the chat is gone. Not a failure of the bot, so nothing about them is an error.

#[cfg(test)]
#[path = "tests/unreachable.rs"]
mod tests;

use std::error::Error;
use std::ops::Deref;
use teloxide::{ApiError, RequestError};
use super::flood;

/// The wordings teloxide has no variant for, in the form Telegram actually sends them, compared
/// lower-cased. The first two are what a modern group returns instead of [`ApiError::BotKicked`],
/// the second for a group, a supergroup or a channel alike; the rest are a bot that is still a
/// member but may not send messages there.
const UNREACHABLE_ERROR_TEXTS: [&str; 5] = [
    "bot was kicked from the group chat",
    "bot is not a member of the",
    "have no rights to send a message",
    "not enough rights to send",
    "chat_write_forbidden",
];

/// Whether a failed request means the bot can't post to that chat at all, as opposed to a hiccup
/// worth retrying.
///
/// Rate limits, timeouts and network errors are all transient, so they never count. Neither does
/// [`RequestError::MigrateToChatId`]: the chat is alive and well under its new id.
pub fn is_chat_unreachable(error: &RequestError) -> bool {
    let RequestError::Api(api_err) = error else {
        return false
    };
    match api_err {
        ApiError::BotBlocked
        | ApiError::BotKicked
        | ApiError::BotKickedFromSupergroup
        | ApiError::BotKickedFromChannel
        | ApiError::ChatNotFound
        | ApiError::GroupDeactivated
        | ApiError::UserDeactivated
        | ApiError::NotEnoughRightsToPostMessages => true,
        // Telegram keeps adding wordings teloxide doesn't know yet, and the ones a group hits most
        // often are among them, so the raw text is the only thing left to look at.
        ApiError::Unknown(text) => {
            let text = text.to_lowercase();
            UNREACHABLE_ERROR_TEXTS.iter().any(|known| text.contains(known))
        }
        _ => false
    }
}

/// The refusal anywhere in the cause chain of `error`, if the chain holds one.
pub fn find<'a>(error: &'a (dyn Error + 'static)) -> Option<&'a RequestError> {
    std::iter::successors(Some(error), |&error| error.source())
        .filter_map(|error| error.downcast_ref::<RequestError>())
        .find(|error| is_chat_unreachable(error))
}

/// Whether `result` is a failure worth the name: an error, and neither one of the refusals above
/// nor a flood wait. The `error_if` of a handler's `#[autometrics]`.
pub fn is_failure<T, E>(result: &Result<T, E>) -> bool
where
    E: Deref<Target = dyn Error + Send + Sync + 'static>,
{
    result.as_ref()
        .err()
        .is_some_and(|error| find(error.deref()).is_none() && flood::find(error.deref()).is_none())
}
