use crate::domain::primitives::LanguageCode;
use super::*;

#[test]
fn get_time_till_next_day_string() {
    let expected = "<b>1</b>h <b>49</b>m.";
    let lang_code = LanguageCode::of("en");
    let actual = date::get_time_till_next_day_string(&lang_code);
    let actual = &actual[actual.len()-expected.len()..];
    assert_eq!(expected, actual)
}

#[test]
fn days_word_ru_declines_by_the_last_two_digits() {
    let cases = [
        (1, "день"), (21, "день"),
        (2, "дня"), (4, "дня"), (24, "дня"),
        (5, "дней"), (0, "дней"), (11, "дней"), (12, "дней"), (14, "дней"), (111, "дней"),
    ];
    for (n, expected) in cases {
        assert_eq!(days_word_ru(DaysCount::new(n)), expected, "n = {n}");
    }
}
