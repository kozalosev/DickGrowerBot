use std::time::Duration;
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, Utc};
use crate::domain::primitives::DaysCount;
use crate::config::shrink::RegularShrinkConfig;

#[test]
fn a_daily_period_is_due_every_day() {
    let config = config(1);
    assert!(config.is_due(date(2026, 10, 15)));
    assert!(config.is_due(date(2026, 10, 16)));
}

#[test]
fn a_zero_period_is_read_as_daily() {
    assert!(config(0).is_due(date(2026, 10, 15)));
}

#[test]
fn a_weekly_period_falls_on_one_weekday() {
    let config = config(7);
    let due: Vec<_> = (1..=28)
        .map(|day| date(2026, 10, day))
        .filter(|&d| config.is_due(d))
        .collect();
    assert_eq!(due.len(), 4);
    let weekday = due[0].weekday();
    assert!(due.iter().all(|d| d.weekday() == weekday));
}

#[test]
fn a_longer_period_skips_the_days_between() {
    let config = config(30);
    let due = (0..90)
        .map(|offset| date(2026, 1, 1) + chrono::Days::new(offset))
        .filter(|&d| config.is_due(d))
        .count();
    assert_eq!(due, 3);
}

#[test]
fn a_start_still_ahead_is_today() {
    let wait = starting_at(4, 30).till_next_run(at(1, 0));
    assert_eq!(wait, Duration::from_mins(3 * 60 + 30));
}

#[test]
fn a_start_already_passed_is_tomorrow() {
    let wait = starting_at(4, 30).till_next_run(at(5, 0));
    assert_eq!(wait, Duration::from_hours(23) + Duration::from_mins(30));
}

#[test]
fn the_moment_of_the_start_waits_for_the_next_one() {
    let wait = starting_at(4, 30).till_next_run(at(4, 30));
    assert_eq!(wait, Duration::from_hours(24));
}

#[test]
fn the_default_start_is_midnight() {
    let wait = RegularShrinkConfig::default().till_next_run(at(22, 15));
    assert_eq!(wait, Duration::from_mins(105));
}

#[test]
fn a_run_is_scheduled_for_its_own_date() {
    let scheduled = starting_at(4, 30).scheduled_at(date(2026, 10, 15));
    assert_eq!(scheduled, at(4, 30));
}

fn config(period: u32) -> RegularShrinkConfig {
    RegularShrinkConfig { period_days: DaysCount::new(period), ..Default::default() }
}

fn starting_at(hour: u32, minute: u32) -> RegularShrinkConfig {
    let start_time = NaiveTime::from_hms_opt(hour, minute, 0).expect("a valid time");
    RegularShrinkConfig { start_time, ..Default::default() }
}

fn at(hour: u32, minute: u32) -> DateTime<Utc> {
    date(2026, 10, 15).and_hms_opt(hour, minute, 0).expect("a valid time").and_utc()
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("invalid date")
}
