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
    assert!(username_validator("some_player"));
    assert!(username_validator("abcd"), "4 characters is the minimum");
    assert!(!username_validator("abc"), "3 is below it");
    assert!(username_validator(&"a".repeat(32)), "32 characters is the limit");
    assert!(!username_validator(&"a".repeat(33)), "33 is past it");
    assert!(username_validator("p_l_a_y"), "single underscores between characters are fine");
    assert!(username_validator("player2"), "a digit may come anywhere but first");
    for username in ["@some_player", "some-player", "some player", "игрок", "2player", "_player", "player_", "some__player"] {
        assert!(!username_validator(username), "{username} breaks the rule");
    }
}
