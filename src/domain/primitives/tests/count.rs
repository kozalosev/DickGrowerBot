use super::*;


struct Anything;

#[test]
fn a_count_is_the_number_it_was_built_from() {
    assert_eq!(Count::<Anything>::new(3), 3);
    assert_eq!(Count::<Anything>::new(3), 3);
}

#[test]
fn a_count_reads_against_a_limit() {
    let count = Count::<Anything>::new(3);
    assert!(count < RateLimit::new(4));
    assert!(count == Limit::new(3));
    assert!(count > Limit::new(2));
}

#[test]
fn the_default_count_is_zero() {
    assert_eq!(Count::<Anything>::default(), 0);
}

#[test]
fn a_count_converts_back_to_a_signed_number() {
    let value: i64 = Count::<Anything>::new(3).saturating_into();
    assert_eq!(value, 3);

    let clamped: i64 = Count::<Anything>::new(u64::MAX).saturating_into();
    assert_eq!(clamped, i64::MAX);
}
