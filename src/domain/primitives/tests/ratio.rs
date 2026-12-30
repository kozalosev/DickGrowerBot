use domain_types::literal;
use super::Coefficient;
use super::{FloatPercentage, Percentage, Ratio};

#[test]
fn percentage_display() {
    assert_eq!(literal!(Percentage = 0).to_string(), "0%");
    assert_eq!(literal!(Percentage = 33).to_string(), "33%");
    assert_eq!(literal!(Percentage = 100).to_string(), "100%");
}

#[test]
fn float_percentage_display() {
    assert_eq!(literal!(FloatPercentage = 0.0).to_string(), "0.00%");
    assert_eq!(literal!(FloatPercentage = 10.0).to_string(), "10.00%");
    assert_eq!(literal!(FloatPercentage = 33.333).to_string(), "33.33%");
}

#[test]
fn ratio_scale() {
    assert_eq!(literal!(Ratio = 0.1).scale(50.0), 5.0);
    assert_eq!(literal!(Ratio = 0.0).scale(50.0), 0.0);
    assert_eq!(literal!(Ratio = 1.0).scale(50.0), 50.0);
}

#[test]
fn ratio_percentage_conversions() {
    let ratio = literal!(Ratio = 0.1);
    assert_eq!(Percentage::from(ratio), literal!(Percentage = 10));
    assert_eq!(FloatPercentage::from(ratio), literal!(FloatPercentage = 10.0));
}

#[test]
fn ratio_percentage_lower_bound() {
    assert_eq!(Percentage::from(literal!(Ratio = 0.0)), literal!(Percentage = 0));
    assert_eq!(FloatPercentage::from(literal!(Ratio = 0.0)), literal!(FloatPercentage = 0.0));
}

#[test]
fn ratio_percentage_upper_bound() {
    assert_eq!(Percentage::from(literal!(Ratio = 1.0)), literal!(Percentage = 100));
    assert_eq!(FloatPercentage::from(literal!(Ratio = 1.0)), literal!(FloatPercentage = 100.0));
}

#[test]
fn ratio_percentage_rounds_half_away_from_zero() {
    // 0.125 and 100 are both exactly representable in f64, so the product (12.5) is exact
    // too - no floating-point drift to worry about in this assertion.
    assert_eq!(Percentage::from(literal!(Ratio = 0.125)), literal!(Percentage = 13));
}

#[test]
fn ratio_percentage_rounds_toward_each_bound_without_panicking() {
    // Values close enough to 0/1 that rounding lands exactly on the boundary - this is
    // what the old clamping `match` in `percentage()` used to guard against; make sure
    // dropping it didn't reintroduce a panic at the edges.
    assert_eq!(Percentage::from(literal!(Ratio = 0.001)), literal!(Percentage = 0));
    assert_eq!(Percentage::from(literal!(Ratio = 0.999)), literal!(Percentage = 100));
}
