//! Validators must be `const fn` so that the macro-generated `Type::check_literal(...)` can
//! evaluate them while the code is compiled.
//!
//! A string validator takes `&str` rather than `&String`, because a `String` cannot exist in a
//! `const` context. The same function then serves both paths: the literals written in the source
//! and the values arriving from the database, the environment and Telegram.
//!
//! Working on `&str` in a `const fn` means working on bytes — `chars()` is not const — so the ones
//! below walk `as_bytes()` themselves.

const PROMO_CODE_MIN_LENGTH: usize = 3;
const PROMO_CODE_MAX_LENGTH: usize = 16;
const PERK_NAME_MAX_LENGTH: usize = 32;
const START_PARAMETER_MAX_LENGTH: usize = 64;
const USERNAME_MIN_LENGTH: usize = 4;
const USERNAME_MAX_LENGTH: usize = 32;

pub const fn ratio_range_validator(x: &f64) -> bool {
    *x >= 0.0 && *x <= 1.0
}

pub const fn ratio_range_validator_f32(x: &f32) -> bool {
    *x >= 0.0 && *x <= 1.0
}

/// Latin and Cyrillic letters, digits, `_` and `-`, between 3 and 16 characters.
pub const fn promo_code_validator(code: &str) -> bool {
    let bytes = code.as_bytes();
    let mut i = 0;
    let mut length = 0;
    while i < bytes.len() {
        let (c, width) = match char_at(bytes, i) {
            Some(next) => next,
            None => return false,
        };
        if !is_promo_code_char(c) {
            return false
        }
        i += width;
        length += 1;
    }
    length >= PROMO_CODE_MIN_LENGTH && length <= PROMO_CODE_MAX_LENGTH
}

/// Between 1 and 32 ASCII characters. One byte per character is also the count `varchar(32)`
/// makes, so the bound means the same thing here as it does in the column.
///
/// `Perks.name` carries the same rule as a `CHECK`, which is what lets a name read back from it
/// become a `PerkName` without the read being able to fail.
pub const fn perk_name_validator(name: &str) -> bool {
    let length = name.len();
    length > 0 && length <= PERK_NAME_MAX_LENGTH && name.is_ascii()
}

/// Telegram's rule for the `start` of a link: 1 to 64 characters, each a Latin letter, a digit, `_`
/// or `-`. A link that breaks it opens the bot without passing anything.
pub const fn start_parameter_validator(parameter: &str) -> bool {
    let bytes = parameter.as_bytes();
    !bytes.is_empty() && bytes.len() <= START_PARAMETER_MAX_LENGTH && all_start_parameter_bytes(bytes)
}

/// Telegram's rule for a username, written without its `@`: 4 to 32 Latin letters, digits or
/// underscores, starting with a letter, not ending with an underscore and never with two in a row.
/// Four is the length of the shortest collectible ones; an ordinary username takes five.
///
/// `Users.username` carries the same rule as a `CHECK`.
pub const fn username_validator(username: &str) -> bool {
    let bytes = username.as_bytes();
    let length_fits = bytes.len() >= USERNAME_MIN_LENGTH && bytes.len() <= USERNAME_MAX_LENGTH;
    match bytes {
        [first, .., last] => length_fits && first.is_ascii_alphabetic() && *last != b'_' && all_username_bytes(bytes),
        _ => false,
    }
}

/// Iterators aren't const, so the walk is a recursion over the slice.
const fn all_start_parameter_bytes(bytes: &[u8]) -> bool {
    match bytes {
        [] => true,
        [c, rest @ ..] => (c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')) && all_start_parameter_bytes(rest),
    }
}

const fn all_username_bytes(bytes: &[u8]) -> bool {
    match bytes {
        [] => true,
        [b'_', b'_', ..] => false,
        [c, rest @ ..] => (c.is_ascii_alphanumeric() || *c == b'_') && all_username_bytes(rest),
    }
}

const fn is_promo_code_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё')
}

/// The character starting at `i` and how many bytes it took, or `None` for a sequence of three
/// bytes or more.
///
/// `chars()` is not const, so the walk over UTF-8 happens here and the rules above read in
/// characters. No letter any of them allows is wider than two bytes, so a wider one is turned down
/// without being decoded.
#[allow(clippy::cast_lossless, reason = "u32::from is not const; the widening is exact")]
const fn char_at(bytes: &[u8], i: usize) -> Option<(char, usize)> {
    let first = bytes[i];
    let (code, width) = if first < 0x80 {
        (first as u32, 1)
    } else if first < 0xE0 && i + 1 < bytes.len() {
        ((first as u32 & 0x1F) << 6 | (bytes[i + 1] as u32 & 0x3F), 2)
    } else {
        return None
    };
    match char::from_u32(code) {
        Some(c) => Some((c, width)),
        None => None,
    }
}

pub const fn percentage_range_validator(x: &i32) -> bool {
    0 <= *x && *x <= 100
}

pub const fn percentage_range_validator_f64(x: &f64) -> bool {
    *x >= 0.0 && *x <= 100.0
}

#[cfg(test)]
mod test {
    use super::*;

    /// The alphabet came from a regular expression and is matched byte by byte now, so every
    /// letter it has to accept is checked one at a time.
    #[test]
    fn every_letter_of_the_alphabet_is_accepted() {
        let alphabet = ('a'..='z')
            .chain('A'..='Z')
            .chain('0'..='9')
            .chain('а'..='я')
            .chain('А'..='Я')
            .chain(['ё', 'Ё', '_', '-']);
        for letter in alphabet {
            let code = format!("aaa{letter}");
            assert!(promo_code_validator(&code), "{letter} belongs to the alphabet");
        }
    }

    #[test]
    fn anything_outside_the_alphabet_is_refused() {
        for code in ["promo!", "promo code", "promo—code", "прομο", "코드코드"] {
            assert!(!promo_code_validator(code), "{code} does not belong to the alphabet");
        }
    }

    #[test]
    fn a_perk_name_is_short_and_ascii() {
        assert!(perk_name_validator("help-pussies"));
        assert!(perk_name_validator("streak_2"));
        assert!(perk_name_validator(&"a".repeat(32)), "32 characters is the limit");
        assert!(!perk_name_validator(&"a".repeat(33)), "33 is past it");
        assert!(!perk_name_validator(""), "a perk has to be called something");
        assert!(!perk_name_validator("серия"), "a name outside ASCII is refused");
        assert!(!perk_name_validator("🍆"), "and so is anything wider");
    }

    /// A Cyrillic letter is two bytes, so counting bytes would refuse a code of legal length.
    #[test]
    fn a_promo_code_is_measured_in_characters() {
        assert!(promo_code_validator("абвгдеёжзийклмно"), "16 letters is the limit");
        assert!(!promo_code_validator("абвгдеёжзийклмноп"), "17 is past it");
        assert!(promo_code_validator("абв"), "3 letters is the minimum");
        assert!(!promo_code_validator("аб"), "2 is below it");
        assert!(!promo_code_validator(""));
    }

    #[test]
    fn a_start_parameter_follows_telegrams_rule() {
        assert!(start_parameter_validator("utm-dgb"));
        assert!(start_parameter_validator("Promo_2026"));
        assert!(start_parameter_validator(&"a".repeat(64)), "64 characters is the limit");
        assert!(!start_parameter_validator(&"a".repeat(65)), "65 is past it");
        assert!(!start_parameter_validator(""), "an empty one passes nothing");
        for parameter in ["utm:dgb", "utm dgb", "utm=dgb", "промо"] {
            assert!(!start_parameter_validator(parameter), "{parameter} breaks the rule");
        }
    }

    #[test]
    fn a_username_follows_telegrams_rule() {
        assert!(username_validator("DickGrowerBot"));
        assert!(username_validator("kozalo_blog"));
        assert!(username_validator("abcd"), "4 characters is the minimum");
        assert!(!username_validator("abc"), "3 is below it");
        assert!(username_validator(&"a".repeat(32)), "32 characters is the limit");
        assert!(!username_validator(&"a".repeat(33)), "33 is past it");
        assert!(username_validator("k_o_z_a"), "single underscores between characters are fine");
        assert!(username_validator("kozalo2"), "a digit may come anywhere but first");
        for username in ["@kozalo_blog", "kozalo-blog", "kozalo blog", "козало", "2kozalo", "_kozalo", "kozalo_", "kozalo__blog"] {
            assert!(!username_validator(username), "{username} breaks the rule");
        }
    }

}
