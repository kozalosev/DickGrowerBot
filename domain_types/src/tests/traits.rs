use super::{ApproxInto, SaturatingInto};

/// Every integer pair `SaturatingInto` leaves out, converted with the `From` that is the
/// reason it was left out. A pair listed here that std cannot convert stops the build — which
/// is what keeps the two halves one table rather than two opinions about it.
#[test]
fn the_pairs_left_out_are_the_ones_std_converts() {
    let _ = (u16::from(1u8), u32::from(1u8), u64::from(1u8), usize::from(1u8),
             i16::from(1u8), i32::from(1u8), i64::from(1u8), isize::from(1u8));
    let _ = (u32::from(1u16), u64::from(1u16), usize::from(1u16),
             i32::from(1u16), i64::from(1u16));
    let _ = (u64::from(1u32), i64::from(1u32));
    let _ = (i16::from(1i8), i32::from(1i8), i64::from(1i8), isize::from(1i8));
    let _ = (i32::from(1i16), i64::from(1i16), isize::from(1i16));
    let _ = i64::from(1i32);
}

#[test]
fn a_value_the_target_can_hold_comes_through_untouched() {
    let value: i64 = 1234u64.saturating_into();
    assert_eq!(value, 1234);
}

#[test]
fn an_unsigned_value_too_large_stops_at_the_top() {
    let value: i64 = u64::MAX.saturating_into();
    assert_eq!(value, i64::MAX);
}

/// The reason this is a trait and not a generated `From`: a fallback of "the maximum" would
/// turn a value that was slightly too small into the largest one there is.
#[test]
fn a_negative_value_stops_at_the_bottom_rather_than_the_top() {
    let value: u32 = (-5i64).saturating_into();
    assert_eq!(value, 0);
}

#[test]
fn a_signed_value_too_large_still_stops_at_the_top() {
    let value: u8 = 300i32.saturating_into();
    assert_eq!(value, u8::MAX);
}

#[test]
fn a_float_is_clamped_and_truncated_toward_zero() {
    let rounded_down: i32 = 7.9f64.saturating_into();
    assert_eq!(rounded_down, 7);

    let too_large: i32 = 1e30f64.saturating_into();
    assert_eq!(too_large, i32::MAX);

    let too_small: i32 = (-1e30f64).saturating_into();
    assert_eq!(too_small, i32::MIN);
}

#[test]
fn a_float_that_is_not_a_number_becomes_zero() {
    let value: i64 = f64::NAN.saturating_into();
    assert_eq!(value, 0);
}

#[test]
fn a_number_a_float_can_hold_exactly_stays_exact() {
    let value: f64 = 1234u64.approx_into();
    assert_eq!(value, 1234.0);
}

#[test]
fn a_number_with_more_digits_than_the_float_has_takes_the_nearest() {
    let value: f64 = u64::MAX.approx_into();
    assert_eq!(value, 18446744073709551616.0);
}

#[test]
fn a_magnitude_the_float_cannot_reach_becomes_infinity() {
    let value: f32 = f64::MAX.approx_into();
    assert!(value.is_infinite());
    assert!(value.is_sign_positive());
}
