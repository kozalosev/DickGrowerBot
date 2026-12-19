//! Telegram's refusals that mean the bot can't write to the chat at all: it was kicked, blocked or
//! muted, or the chat is gone. Not a failure of the bot, so nothing about them is an error.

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

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use anyhow::Context;
    use teloxide::{ApiError, RequestError};
    use crate::handlers::HandlerResult;
    use super::{find, is_chat_unreachable, is_failure};

    #[test]
    fn known_api_errors_make_a_chat_unreachable() {
        for err in [
            ApiError::BotBlocked,
            ApiError::BotKicked,
            ApiError::BotKickedFromSupergroup,
            ApiError::BotKickedFromChannel,
            ApiError::ChatNotFound,
            ApiError::GroupDeactivated,
            ApiError::UserDeactivated,
            ApiError::NotEnoughRightsToPostMessages,
        ] {
            assert!(is_chat_unreachable(&RequestError::Api(err.clone())), "{err:?} should mark the chat");
        }
    }

    /// The wordings a group really gets: teloxide has no variant for any of them, so they arrive as
    /// `Unknown` and only the text tells them apart from a transient error.
    #[test]
    fn unknown_api_errors_are_matched_by_their_text() {
        for text in [
            "Forbidden: bot was kicked from the group chat",
            "Forbidden: bot is not a member of the group chat",
            "Forbidden: bot is not a member of the supergroup chat",
            "Forbidden: bot is not a member of the channel chat",
            "Bad Request: have no rights to send a message",
            "Bad Request: not enough rights to send text messages to the chat",
            "Bad Request: CHAT_WRITE_FORBIDDEN",
        ] {
            let err = RequestError::Api(ApiError::Unknown(text.to_owned()));
            assert!(is_chat_unreachable(&err), "{text:?} should mark the chat");
        }
    }

    #[test]
    fn transient_errors_leave_the_chat_alone() {
        let unknown = RequestError::Api(ApiError::Unknown("Bad Request: message is too long".to_owned()));
        assert!(!is_chat_unreachable(&unknown));

        let too_long = RequestError::Api(ApiError::MessageIsTooLong);
        assert!(!is_chat_unreachable(&too_long));

        let retry_after = RequestError::RetryAfter(teloxide::types::Seconds::from_seconds(30));
        assert!(!is_chat_unreachable(&retry_after));

        // A migrated chat is alive under its new id; the migration handler repoints its row.
        let migrated = RequestError::MigrateToChatId(teloxide::types::ChatId(-100));
        assert!(!is_chat_unreachable(&migrated));
    }

    #[test]
    fn a_refusal_is_found_however_it_came() {
        let direct: HandlerResult = Err(muted().into());
        assert!(!is_failure(&direct));

        let wrapped: anyhow::Result<()> = Err(muted()).context("couldn't answer");
        assert!(!is_failure(&wrapped));

        let boxed: HandlerResult = wrapped.map_err(Into::into);
        assert!(!is_failure(&boxed));
        let found = boxed.as_ref()
            .err()
            .and_then(|error| find(error.as_ref()));
        assert!(found.is_some());
    }

    #[test]
    fn any_other_error_is_a_failure() {
        let other: HandlerResult = Err(RequestError::Api(ApiError::MessageIsTooLong).into());
        assert!(is_failure(&other));

        let plain: anyhow::Result<()> = Err(anyhow::anyhow!("the database is down"));
        assert!(is_failure(&plain));

        let fine: HandlerResult = Ok(());
        assert!(!is_failure(&fine));
    }

    /// A handler's `#[autometrics]` without `error_if = is_failure` counts a muted chat as
    /// `result="error"`, which is what the alerts read.
    #[test]
    fn every_fallible_handler_counts_failures_with_is_failure() {
        let handlers = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/handlers");
        let offenders: Vec<String> = rust_files(&handlers)
            .into_iter()
            .flat_map(|path| {
                let source = std::fs::read_to_string(&path).expect("couldn't read a handler");
                source.match_indices("#[autometrics")
                    .map(|(at, _)| &source[at..])
                    .filter(|rest| !rest.lines().next().unwrap_or_default().contains("error_if = is_failure"))
                    .filter(|rest| rest.split('{').next().unwrap_or_default().contains("Result"))
                    .map(|rest| {
                        let signature = rest.lines().find(|line| line.contains("fn ")).unwrap_or_default();
                        format!("{}: {}", path.display(), signature.trim())
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(offenders.is_empty(), "add `error_if = is_failure` to:\n{}", offenders.join("\n"));
    }

    fn rust_files(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .expect("couldn't list the handlers")
            .map(|entry| entry.expect("couldn't read a directory entry").path())
            .flat_map(|path| if path.is_dir() {
                rust_files(&path)
            } else {
                path.extension().is_some_and(|ext| ext == "rs").then_some(path).into_iter().collect()
            })
            .collect()
    }

    fn muted() -> RequestError {
        RequestError::Api(ApiError::Unknown("Bad Request: not enough rights to send text messages to the chat".to_owned()))
    }
}
