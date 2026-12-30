#[cfg(test)]
#[path = "tests/username.rs"]
mod tests;

use std::fmt::{Display, Formatter};
use domain_types_macro::domain_type;
use crate::domain::primitives::validators::username_validator;

/// A Telegram username, kept without its `@` and shown with it.
///
/// `new` takes it with an `@` as well, so what `Display` wrote parses back; `literal!` takes the bare
/// form only.
#[domain_type(
    features(no_auto_display),
    validated(
        username_validator,
        error_message("must be 4 to 32 Latin letters, digits or single underscores, starting with a letter and not ending with an underscore"),
        normalizer(strip_at_sign),
    ),
)]
struct Username(String);

impl Display for Username {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "@{}", self.value())
    }
}

fn strip_at_sign(mut value: String) -> String {
    if value.starts_with('@') {
        value.remove(0);
    }
    value
}
