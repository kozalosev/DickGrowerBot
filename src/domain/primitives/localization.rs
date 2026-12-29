//! What the texts of `locales/` are called in the code.

#[cfg(test)]
#[path = "tests/localization.rs"]
mod tests;

use std::borrow::Cow;

/// The path to a text in `locales/*.yml`.
pub type TrKey = &'static str;

/// A text already in the user's language.
pub type LocalizedText = Cow<'static, str>;
