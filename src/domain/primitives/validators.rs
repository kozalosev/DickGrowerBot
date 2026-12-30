//! Validators must be `const fn` so that the macro-generated `Type::check_literal(...)` can
//! evaluate them while the code is compiled.
//!
//! A string validator takes `&str` rather than `&String`, because a `String` cannot exist in a
//! `const` context. The same function then serves both paths: the literals written in the source
//! and the values arriving from the database, the environment and Telegram.
//!
//! Working on `&str` in a `const fn` means working on bytes — `chars()` is not const — so the ones
//! below walk `as_bytes()` themselves.

#[cfg(test)]
#[path = "tests/validators.rs"]
mod tests;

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
