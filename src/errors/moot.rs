//! The failures of a request that leave nothing to do: the outcome it was after is already there,
//! or nobody is waiting for it any more.

#[cfg(test)]
#[path = "tests/moot.rs"]
mod tests;

use teloxide::{ApiError, RequestError};

/// Why a failed request is moot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, strum_macros::IntoStaticStr, strum_macros::VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum Moot {
    /// The callback or inline query is too old to be answered; the user's client has stopped
    /// waiting for it.
    StaleQuery,
    /// The edit would change nothing, which is what a button pressed twice asks for.
    NotModified,
    /// The message is gone, deleted by somebody or by its own self-destruction.
    MessageGone,
}

impl Moot {
    pub fn of(error: &RequestError) -> Option<Self> {
        use RequestError::Api;
        use ApiError::*;

        match error {
            Api(InvalidQueryId) => Some(Self::StaleQuery),
            Api(MessageNotModified) => Some(Self::NotModified),
            Api(MessageToEditNotFound | MessageToDeleteNotFound | MessageIdInvalid) => Some(Self::MessageGone),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        self.into()
    }
}

pub trait IgnoreMoot {
    /// A moot failure as success, so the caller carries on as if nothing had been asked.
    fn ignore_moot(self) -> Result<(), RequestError>;
}

impl<T> IgnoreMoot for Result<T, RequestError> {
    fn ignore_moot(self) -> Result<(), RequestError> {
        self.map(|_| ())
            .or_else(|error| Moot::of(&error)
                .map(|moot| tracing::debug!(moot = moot.label(), "a request turned out to be moot"))
                .ok_or(error))
    }
}
