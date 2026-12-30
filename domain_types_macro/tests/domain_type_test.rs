//! Integration tests for the `#[domain_type]` attribute macro.
//!
//! Every type here ends up `sqlx`-embeddable one way or another: signed/float/string inner types
//! `#[sqlx(transparent)]`-derive directly, and unsigned inner types (`u8`/`u16`/`u32`) get hand-written
//! impls bumped to the smallest signed integer that always fits (see `SqlxMode` in `src/lib.rs`) —
//! which is why `sqlx` is a real dev-dependency here now, unlike when these tests opted out via the
//! since-removed `not_database_type` flag.

use std::str::FromStr;
use domain_types::errors::{DivisionByZero, DomainArithmeticError};
use domain_types::literal;
use domain_types_macro::domain_type;

const fn ge_zero(value: &i32) -> bool {
    *value >= 0
}

const fn ge_zero_i64(value: &i64) -> bool {
    *value >= 0
}

const fn ratio_range(value: &f64) -> bool {
    *value >= 0.0 && *value <= 1.0
}

#[domain_type]
struct Id(i64);

#[domain_type(number)]
struct Count(i32);

#[domain_type(number)]
struct Speed(f64);

#[domain_type(
    number,
    validated(ge_zero, error_message("must be greater or equal to zero")),
)]
struct Positive(i32);

#[domain_type(
    number,
    validated(ratio_range, error_message("must be between 0 and 1")),
)]
struct Ratio(f64);

#[domain_type(number, division_result(Ratio))]
struct Wins(i32);

// A validated ID/value type: no `number`, so no arithmetic surface is generated,
// unlike `Positive` above.
#[domain_type(
    validated(ge_zero_i64, error_message("must be greater or equal to zero")),
)]
struct PositiveId(i64);

// Same idea, over a float: a validated value type with no arithmetic surface.
#[domain_type(
    validated(ratio_range, error_message("must be between 0 and 1")),
)]
struct RatioValue(f64);

#[domain_type(number, division_result(Speed))]
struct Meters(u32);

#[domain_type]
struct Login(String);

// `no_auto_display` types must provide Display manually (DomainType requires it).
#[domain_type(features(no_auto_display))]
struct Opaque(i64);

impl std::fmt::Display for Opaque {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "opaque[{}]", self.0)
    }
}

// Unsigned inner types: `SqlxMode::Bumped` for u8/u16/u32 (bumped to i16/i32/i64 respectively —
// see `sqlx_embeddable_for_every_bump_width` below), `SqlxMode::None` for u64 (no signed Postgres
// type wide enough to bump into, so no `sqlx` impls at all — it just can't bind into a query).
// The narrow signed widths, so that their rows of the exact-widening table are compiled too.
#[domain_type(number)]
struct Tiny(i8);

#[domain_type(number)]
struct Small(i16);

#[domain_type(number)]
struct TinyCount(u8);

#[domain_type(number)]
struct MediumCount(u16);

#[domain_type(number)]
struct LargeCount(u32);

#[domain_type(number)]
struct HugeCount(u64);

mod value_basics {
    use super::*;

    #[test]
    fn new_value_deref_display() {
        let id = Id::new(42);
        assert_eq!(*id, 42);
        assert_eq!(id.to_string(), "42");
        assert_eq!(id, 42i64);
        assert!(id > 41);
    }

    #[test]
    fn from_str() {
        let id = Id::from_str("17").unwrap();
        assert_eq!(id, 17);
        assert!(Id::from_str("not a number").is_err());
    }

    #[test]
    fn is_zero() {
        assert!(Id::new(0).is_zero());
        assert!(!Id::new(1).is_zero());
        assert!(Count::new(0).is_zero());
        assert!(Speed::new(0.0).is_zero());
    }
}

mod unvalidated_integer_arithmetic {
    use super::*;

    #[test]
    fn operators_are_infallible() {
        let c = Count::new(2);
        assert_eq!(c + Count::new(3), 5);
        assert_eq!(c - 5, -3);
        assert_eq!(c * 10, 20);
        assert_eq!(-c, -2);

        let mut acc = Count::new(1);
        acc += 4;
        acc *= Count::new(2);
        acc -= 3;
        assert_eq!(acc, 7);
    }

    #[test]
    fn operators_saturate_on_overflow() {
        assert_eq!(Count::new(i32::MAX) + 1, i32::MAX);
        assert_eq!(Count::new(i32::MIN) - 1, i32::MIN);
        assert_eq!(Count::new(i32::MAX) * 2, i32::MAX);
    }

    #[test]
    fn explicit_overflowing_methods_report_overflow() {
        let (wrapped, overflowed) = Count::new(i32::MAX).overflowing_add_primitive(1);
        assert!(overflowed);
        assert_eq!(wrapped, i32::MIN);

        let (ok, overflowed) = Count::new(10).overflowing_mul(Count::new(3));
        assert!(!overflowed);
        assert_eq!(ok, 30);
    }

    #[test]
    fn integer_division_methods_return_self() {
        assert_eq!(Count::new(7).saturating_div(Count::new(2)), 3);
        let (rem, overflowed) = Count::new(7).overflowing_rem_primitive(4);
        assert!(!overflowed);
        assert_eq!(rem, 3);
    }
}

mod validated_integer_arithmetic {
    use super::*;

    #[test]
    fn constructor_validates() {
        assert!(Positive::new(5).is_ok());
        assert!(Positive::new(0).is_ok());
        assert!(Positive::new(-1).is_err());
    }

    #[test]
    fn literal_works_in_const_context() {
        const THREE: Positive = literal!(Positive = 3);
        assert_eq!(THREE, 3);
    }

    #[test]
    fn operators_return_results() {
        let p = literal!(Positive = 2);
        assert_eq!((p + literal!(Positive = 3)).unwrap(), 5);
        assert_eq!((p * 4).unwrap(), 8);
        // Subtraction below zero violates the invariant
        let below_zero = p - 5;
        assert!(matches!(below_zero, Err(DomainArithmeticError::AssertionFailed(_))));
    }

    #[test]
    fn overflow_becomes_an_error() {
        let max = literal!(Positive = i32::MAX);
        let overflown = max.overflowing_add_primitive(1);
        assert!(matches!(overflown, Err(DomainArithmeticError::Overflow(_))));
        // The saturating flavor clamps to a still-valid value
        assert_eq!(max.saturating_add_primitive(1).unwrap(), i32::MAX);
    }

    #[test]
    fn a_zero_divisor_is_refused_rather_than_panicking() {
        let p = literal!(Positive = 6);
        assert_eq!(p.saturating_div_primitive(3).unwrap(), 2);

        let quotient = p.saturating_div_primitive(0);
        assert!(matches!(quotient, Err(DomainArithmeticError::ByZero)));
        let quotient = p.overflowing_div_primitive(0);
        assert!(matches!(quotient, Err(DomainArithmeticError::ByZero)));
        let remainder = p.overflowing_rem_primitive(0);
        assert!(matches!(remainder, Err(DomainArithmeticError::ByZero)));
    }

    #[test]
    fn from_str_validates() {
        assert!(Positive::from_str("5").is_ok());
        assert!(Positive::from_str("-1").is_err());
        assert!(Positive::from_str("not a number").is_err());
    }
}

mod validated_value_types {
    use super::*;

    #[test]
    fn constructor_validates() {
        assert!(PositiveId::new(5).is_ok());
        assert!(PositiveId::new(0).is_ok());
        assert!(PositiveId::new(-1).is_err());
    }

    #[test]
    fn literal_works_in_const_context() {
        const ID: PositiveId = literal!(PositiveId = 7);
        assert_eq!(ID, 7);
    }

    #[test]
    #[allow(clippy::disallowed_types, reason = "the derived Hash is checked against the std hasher")]
    fn eq_ord_hash_usable_without_arithmetic() {
        use std::collections::HashSet;

        let a = literal!(PositiveId = 1);
        let b = literal!(PositiveId = 2);
        assert!(a < b);
        assert_ne!(a, b);

        let mut set = HashSet::new();
        set.insert(a);
        set.insert(literal!(PositiveId = 1));
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn from_str_validates() {
        let id = PositiveId::from_str("42").unwrap();
        assert_eq!(id, 42);
        assert!(PositiveId::from_str("-1").is_err());
        assert!(PositiveId::from_str("not a number").is_err());
    }

    // A validated float without `number`: proves `validated` alone (no `number`) validates
    // for float inner types too, not just integers.
    #[test]
    fn float_constructor_validates() {
        assert!(RatioValue::new(0.5).is_ok());
        assert!(RatioValue::new(1.5).is_err());
        assert!(RatioValue::new(-0.1).is_err());
    }

    #[test]
    fn float_from_str_validates() {
        assert!(RatioValue::from_str("0.5").is_ok());
        assert!(RatioValue::from_str("1.5").is_err());
        assert!(RatioValue::from_str("not a number").is_err());
    }
}

mod float_types {
    use super::*;

    #[test]
    fn validated_float_constructor_and_ops() {
        assert!(Ratio::new(0.5).is_ok());
        assert!(Ratio::new(1.5).is_err());
        assert!(Ratio::new(-0.1).is_err());

        let half = literal!(Ratio = 0.5);
        assert_eq!((half + 0.25).unwrap(), 0.75);
        assert_eq!((half + half).unwrap(), 1.0);
        assert!((half + 0.75).is_err());
    }

    #[test]
    fn a_validated_float_refuses_a_zero_divisor() {
        let half = literal!(Ratio = 0.5);
        assert_eq!((half / 2.0).unwrap(), 0.25);

        let quotient = half / 0.0;
        assert!(matches!(quotient, Err(DomainArithmeticError::ByZero)));
        let remainder = half % 0.0;
        assert!(matches!(remainder, Err(DomainArithmeticError::ByZero)));
    }

    #[test]
    fn from_str_validates() {
        assert!(Ratio::from_str("0.5").is_ok());
        assert!(Ratio::from_str("1.5").is_err());
        assert!(Ratio::from_str("not a number").is_err());
    }

    #[test]
    fn unvalidated_float_ops() {
        let s = Speed::new(2.5);
        assert_eq!(s + Speed::new(1.5), 4.0);
        assert_eq!(s / 2.0, 1.25);
    }
}

/// The two conversions that lose something. Each generated impl only forwards, so what is proven
/// here is that it reaches the primitive impl — the clamping itself is tested in `domain_types`.
mod lossy_conversions {
    use domain_types::traits::{ApproxInto, SaturatingInto};
    use super::*;

    #[test]
    fn a_value_the_target_can_hold_comes_through_untouched() {
        let value: i64 = HugeCount::new(1234).saturating_into();
        assert_eq!(value, 1234);
    }

    #[test]
    fn a_value_too_large_for_the_target_stops_at_its_top() {
        let value: i64 = HugeCount::new(u64::MAX).saturating_into();
        assert_eq!(value, i64::MAX);
    }

    #[test]
    fn a_negative_value_stops_at_the_bottom_of_an_unsigned_target() {
        let value: u32 = Id::new(-5).saturating_into();
        assert_eq!(value, 0);
    }

    /// An id-like type is not a `number` and has no arithmetic, but it still crosses into foreign
    /// APIs, so it converts like the rest.
    #[test]
    fn an_id_like_type_converts_too() {
        let value: i32 = Id::new(7).saturating_into();
        assert_eq!(value, 7);
    }

    /// An `f64` holds every `i32`, so this one is exact and `ApproxInto` is not implemented for
    /// it — the widening says `From`, like any conversion that loses nothing.
    /// The widenings that lose nothing, so `ApproxInto` and `SaturatingInto` are not implemented
    /// for them at all: the conversion is `From`, taking the domain type itself.
    #[test]
    fn an_exact_widening_is_a_from() {
        assert_eq!(i64::from(Count::new(3)), 3);
        assert_eq!(f64::from(Count::new(3)), 3.0);
        assert_eq!(usize::from(MediumCount::new(7)), 7);
        assert_eq!(i64::from(LargeCount::new(9)), 9);
        assert_eq!(isize::from(Tiny::new(-1)), -1);
        assert_eq!(i32::from(Small::new(-2)), -2);
    }

    /// The narrowing that does lose something: `f32` has 24 bits of mantissa against `f64`'s 53.
    #[test]
    fn a_float_type_narrows_to_the_smaller_float() {
        let exact: f32 = Speed::new(2.5).approx_into();
        assert_eq!(exact, 2.5, "a value both can hold comes through unchanged");

        let rounded: f32 = Speed::new(0.1).approx_into();
        assert_ne!(f64::from(rounded), 0.1, "0.1 is not the same number in the two widths");
        assert_eq!(rounded, 0.1_f32);

        let too_large: f32 = Speed::new(f64::MAX).approx_into();
        assert!(too_large.is_infinite());
    }

    #[test]
    fn a_float_type_reaches_an_integer_by_truncating() {
        let value: i64 = Speed::new(7.9).saturating_into();
        assert_eq!(value, 7);
    }
}

const fn tag_format(value: &str) -> bool {
    let len = value.len();
    len >= 2 && len <= 8
}

#[domain_type(validated(tag_format, error_message("must be 2 to 8 bytes long")))]
struct Tag(String);

/// A string type validates at both ends: `literal!` refuses a bad literal while the code is
/// compiled, and `new` refuses a bad value when it arrives.
mod validated_strings {
    use super::*;

    #[test]
    fn a_literal_the_validator_accepts_is_built() {
        let tag = literal!(Tag = "release");
        assert_eq!(tag.value(), "release");
    }

    #[test]
    fn a_runtime_value_is_checked_too() {
        assert!(Tag::new("ok".to_owned()).is_ok());
        assert!(Tag::new("x".to_owned()).is_err());
        assert!(Tag::new("far too long to fit".to_owned()).is_err());
    }

    #[test]
    fn of_carries_the_refusal_as_well() {
        assert!(Tag::of("fine").is_ok());
        assert!(Tag::of("!").is_err());
    }

    #[test]
    fn a_runtime_value_is_normalized_before_the_check() {
        let handle = Handle::new("#release".to_owned()).expect("the # is taken off");
        assert_eq!(handle.value(), "release");
        let parsed: Handle = "#release".parse().expect("parsing goes through new");
        assert_eq!(parsed, handle);
        assert_eq!(literal!(Handle = "release"), handle);
        assert!(Handle::new("#".to_owned()).is_err(), "checked after the normalizer");
    }
}

const fn bare_tag(value: &str) -> bool {
    tag_format(value) && value.as_bytes()[0] != b'#'
}

fn strip_hash(mut value: String) -> String {
    if value.starts_with('#') {
        value.remove(0);
    }
    value
}

#[domain_type(validated(bare_tag, error_message("must be 2 to 8 bytes long, no #"), normalizer(strip_hash)))]
struct Handle(String);

mod division_result {
    use super::*;

    #[test]
    fn division_produces_validated_float_domain_type() {
        let ratio = (Wins::new(1) / Wins::new(2)).unwrap();
        assert_eq!(ratio, 0.5);

        let ratio = (Wins::new(3) / 4i32).unwrap();
        assert_eq!(ratio, 0.75);
    }

    #[test]
    fn a_zero_divisor_is_told_apart_from_a_failed_validation() {
        let quotient = Wins::new(1) / Wins::new(0);
        assert!(matches!(quotient, Err(DomainArithmeticError::ByZero)));
        assert_eq!(quotient.unwrap_err().to_string(), "division by zero");
    }

    #[test]
    fn out_of_range_quotient_fails_validation() {
        let quotient = Wins::new(5) / Wins::new(2);
        assert!(matches!(quotient, Err(DomainArithmeticError::AssertionFailed(_))));
    }

    #[test]
    fn division_produces_unvalidated_float_domain_type() {
        let speed = (Meters::new(10) / Meters::new(4)).unwrap();
        assert_eq!(speed, 2.5);
    }

    #[test]
    fn an_unvalidated_type_refuses_a_zero_divisor_too() {
        let speed: Result<Speed, _> = Meters::new(10) / 0u32;
        assert_eq!(speed, Err(DivisionByZero));
    }
}

mod combined_features {
    use super::*;

    #[test]
    fn no_auto_display_types_use_the_manual_impl() {
        assert_eq!(Opaque::new(1).value(), 1);
        assert_eq!(Opaque::new(1).to_string(), "opaque[1]");
    }
}

mod bumped_unsigned_types {
    use super::*;

    #[test]
    fn value_basics_hold_for_every_width() {
        assert_eq!(TinyCount::new(200), 200);
        assert_eq!(MediumCount::new(60_000), 60_000);
        assert_eq!(LargeCount::new(4_000_000_000), 4_000_000_000);
        assert_eq!(HugeCount::new(10_000_000_000_000_000_000), 10_000_000_000_000_000_000);
    }

    // Compile-time-only proof (no live DB needed) that u8/u16/u32-backed types are directly
    // bindable into a Postgres query via sqlx, each bumped to the smallest signed integer that
    // always fits (i16/i32/i64 respectively).
    fn assert_sqlx_postgres_embeddable<T>()
    where
        T: for<'q> sqlx::Encode<'q, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
    {
    }

    #[test]
    fn sqlx_embeddable_for_every_bump_width() {
        assert_sqlx_postgres_embeddable::<TinyCount>();
        assert_sqlx_postgres_embeddable::<MediumCount>();
        assert_sqlx_postgres_embeddable::<LargeCount>();
        // No matching call for HugeCount (u64) — see the comment above its definition.
    }
}

mod string_types {
    use super::*;

    #[test]
    fn construction_and_access() {
        let login = Login::new("kozalo".to_owned());
        assert_eq!(&*login, "kozalo");
        assert_eq!(login.to_string(), "kozalo");

        let login = Login::of(42);
        assert_eq!(&*login, "42");
    }

    #[test]
    fn equality_and_ordering() {
        let a = Login::of("abc");
        let b = Login::new("abc".to_owned());
        assert_eq!(a, b);
        assert!(a < Login::of("abd"));
    }
}
