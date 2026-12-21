use std::time::Duration;
use crate::config::env::*;
use crate::domain::primitives::{AttemptsCount, Limit};

#[test]
fn a_missing_value_falls_back_to_its_type() {
    let value = env_value!("DICK_GROWER_BOT_TEST_VARIABLE_THAT_IS_NEVER_SET": AttemptsCount);
    assert_eq!(value, AttemptsCount::default());
    let value = env_value!("DICK_GROWER_BOT_TEST_VARIABLE_THAT_IS_NEVER_SET": AttemptsCount, or = 3);
    assert_eq!(value, AttemptsCount::new(3));
    let value = env_value!("DICK_GROWER_BOT_TEST_VARIABLE_THAT_IS_NEVER_SET": Limit, or = 10);
    assert_eq!(value, Limit::new(10));
}

#[test]
fn the_lower_bound_lifts_the_fallback_of_a_value_too() {
    let value = env_value!("DICK_GROWER_BOT_TEST_VARIABLE_THAT_IS_NEVER_SET": AttemptsCount, at_least = 1);
    assert_eq!(value, AttemptsCount::new(1));
    // A fallback above the bound is left where it is.
    let value = env_value!("DICK_GROWER_BOT_TEST_VARIABLE_THAT_IS_NEVER_SET": AttemptsCount, or = 3, at_least = 1);
    assert_eq!(value, AttemptsCount::new(3));
    // A fallback below the bound is lifted to it.
    let value = env_value!("DICK_GROWER_BOT_TEST_VARIABLE_THAT_IS_NEVER_SET": AttemptsCount, or = 1, at_least = 2);
    assert_eq!(value, AttemptsCount::new(2));
}

/// What every duration in the configuration is read by, so a wrong answer here is a value out
/// by sixty or by eighty-six thousand.
#[test]
fn a_value_says_its_own_unit() {
    assert_eq!(parse_duration("250ms").ok(), Some(Duration::from_millis(250)));
    assert_eq!(parse_duration("30s").ok(), Some(secs(30)));
    assert_eq!(parse_duration("15m").ok(), Some(mins(15)));
    assert_eq!(parse_duration("1h").ok(), Some(hours(1)));
    assert_eq!(parse_duration("3d").ok(), Some(days(3)));
    // The letters may be shouted, and the value may have been typed with a space around it.
    assert_eq!(parse_duration("15M").ok(), Some(mins(15)));
    assert_eq!(parse_duration(" 1H ").ok(), Some(hours(1)));
    assert_eq!(parse_duration("250MS").ok(), Some(Duration::from_millis(250)));
}

/// `ms` and `m` end in different letters but `ms` and `s` do not, so the only way to read `5ms`
/// as five seconds is to look at the last letter first. A thousandfold error, and a silent one.
#[test]
fn milliseconds_are_not_mistaken_for_seconds_or_minutes() {
    assert_eq!(parse_duration("5ms").ok(), Some(Duration::from_millis(5)));
    assert_ne!(parse_duration("5ms").ok(), Some(secs(5)));
    assert_ne!(parse_duration("5ms").ok(), Some(mins(5)));
    // And the units of one letter still mean what they did.
    assert_eq!(parse_duration("5s").ok(), Some(secs(5)));
    assert_eq!(parse_duration("5m").ok(), Some(mins(5)));
}

/// Every value written before units were understood still means what it did, which is what lets
/// a variable be renamed without its value being touched in the same breath.
#[test]
fn a_bare_number_is_seconds() {
    assert_eq!(parse_duration("900").ok(), Some(secs(900)));
    assert_eq!(parse_duration("0").ok(), Some(Duration::ZERO));
}

#[test]
fn anything_else_is_not_a_duration() {
    for raw in ["", "   ", "5x", "m", "ms", "5m30s", "-5", "1.5h", "five", "5м", "5xs"] {
        assert!(parse_duration(raw).is_err(), "{raw:?} must not read as a duration");
    }
}

/// The log says which mistake it was, because a number too large to hold and a letter nobody
/// knows are different things to go and fix.
#[test]
fn the_reason_is_worth_reading() {
    let too_large = parse_duration("99999999999999999999999s")
        .expect_err("a number that cannot be held must be refused");
    assert!(too_large.to_string().contains("too large"), "got {too_large}");

    let bad_unit = parse_duration("5x").expect_err("x is not a unit");
    assert_eq!(bad_unit.to_string(), "'x' is not a unit — use s, m, h or d");

    let empty = parse_duration("  ").expect_err("nothing is not a duration");
    assert_eq!(empty.to_string(), "it is empty");
}

#[test]
fn a_missing_variable_is_zero_by_default() {
    assert_eq!(env_duration!("DICK_GROWER_BOT_TEST_DURATION"), Duration::ZERO);
}

#[test]
fn the_fallback_is_used_when_nothing_is_set() {
    assert_eq!(env_duration!("DICK_GROWER_BOT_TEST_DURATION", or = mins(15)), secs(900));
}

#[test]
fn the_lower_bound_lifts_the_fallback_too() {
    // Nothing set and no fallback, so the bound is all that is left — which is the interval of
    // zero it exists to prevent.
    let value = env_duration!("DICK_GROWER_BOT_TEST_DURATION", at_least = secs(1));
    assert_eq!(value, secs(1));
    // A fallback above the bound is left where it is.
    let value = env_duration!("DICK_GROWER_BOT_TEST_DURATION", or = secs(30), at_least = secs(1));
    assert_eq!(value, secs(30));
    // And one below it is lifted.
    let value = env_duration!("DICK_GROWER_BOT_TEST_DURATION", or = secs(30), at_least = mins(1));
    assert_eq!(value, mins(1));
}
