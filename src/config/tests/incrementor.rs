use crate::config::StreakGrades;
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
