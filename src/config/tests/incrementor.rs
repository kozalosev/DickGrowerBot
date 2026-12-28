use crate::config::{IncrementorConfig, StreakGrades};
use crate::domain::primitives::DaysCount;

#[test]
fn grades_are_sorted_deduped_and_start_on_the_second_day() {
    let grades: StreakGrades = "8, 2,4,,2,1,0".parse().expect("couldn't parse the grades");
    assert_eq!(grades.to_string(), "2, 4, 8");

    let empty: StreakGrades = "".parse().expect("couldn't parse the grades");
    assert!(empty.is_empty());

    assert!("2,soon".parse::<StreakGrades>().is_err());
}

#[test]
fn a_streak_reaches_every_grade_up_to_its_length() {
    let grades = StreakGrades::default();
    let at = |streak| (grades.reached(DaysCount::new(streak)), grades.next(DaysCount::new(streak)));

    assert_eq!(at(1), (0, Some(DaysCount::new(2))));
    assert_eq!(at(3), (1, Some(DaysCount::new(4))));
    assert_eq!(at(4), (2, Some(DaysCount::new(8))));
    assert_eq!(at(32), (5, None));
    assert_eq!(at(100), (5, None));
}

/// The help shows the range's ends; a range set the wrong way round holds no growth at all, so it
/// shows zeros rather than ends it can never reach.
#[test]
fn the_growth_range_is_shown_by_its_ends() {
    let config = IncrementorConfig { growth_range: -5..=10, ..IncrementorConfig::default() };
    assert_eq!((config.growth_range_min(), config.growth_range_max()), (-5, 10));

    #[allow(clippy::reversed_empty_ranges, reason = "a GROWTH_MIN above GROWTH_MAX builds this range")]
    let config = IncrementorConfig { growth_range: 10..=-5, ..IncrementorConfig::default() };
    assert_eq!((config.growth_range_min(), config.growth_range_max()), (0, 0));
}
