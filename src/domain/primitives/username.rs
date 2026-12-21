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

#[cfg(test)]
mod tests {
    use domain_types::literal;
    use super::Username;

    #[test]
    fn a_username_is_shown_with_its_at_sign() {
        let username = literal!(Username = "some_player");
        assert_eq!(username.to_string(), "@some_player");
        assert_eq!(username.value(), "some_player");
    }

    #[test]
    fn a_username_is_taken_with_or_without_its_at_sign() {
        let expected = literal!(Username = "some_player");
        let with_at = Username::new("@some_player".to_owned()).expect("with the @");
        let without_at = Username::new("some_player".to_owned()).expect("without the @");
        let parsed: Username = expected.to_string().parse().expect("what Display wrote");
        assert_eq!(with_at, expected);
        assert_eq!(without_at, expected);
        assert_eq!(parsed, expected);
        assert!(Username::new("@@some_player".to_owned()).is_err(), "only one @ is taken off");
    }
}
