#[cfg(test)]
#[path = "tests/ratio.rs"]
mod tests;

use domain_types::traits::SaturatingInto;
use domain_types_macro::domain_type;
use crate::domain::primitives::validators::{ratio_range_validator, ratio_range_validator_f32, percentage_range_validator, percentage_range_validator_f64};

#[domain_type(
    number,
    validated(
        ratio_range_validator,
        error_message("must be between 0 and 1")
    )
)]
pub struct Ratio(f64);

/// The share of a loan paid back out of each growth.
///
/// An `f32` because that is what it is everywhere it leaves the process: the `payout_ratio` column
/// is a `real`, and the confirmation button carries the value through a callback string. Keeping it
/// at that width means neither boundary converts, and a share of a growth needs nothing like the
/// seven digits it still has.
#[domain_type(
    number,
    validated(
        ratio_range_validator_f32,
        error_message("must be between 0 and 1")
    )
)]
pub struct PayoutRatio(f32);

/// What every coefficient validated into 0.0..=1.0 can do.
///
/// The implementors differ in one thing only — the width they are kept at — so that is the only
/// thing each has to say. Everything below follows from the range, which is why the conversions
/// can be infallible.
pub trait Coefficient: Copy {
    /// The value at the width the arithmetic below is done in. Widening an `f32` is exact.
    fn as_f64(self) -> f64;

    /// Scales an arbitrary magnitude, e.g. a coefficient applied to a length. The result is a
    /// plain `f64`, not another coefficient: unlike `Mul<f64>` (which validates the product back
    /// into 0.0..=1.0), `magnitude` isn't bounded to that range, so the product generally isn't a
    /// valid coefficient either.
    fn scale(self, magnitude: f64) -> f64 {
        self.as_f64() * magnitude
    }

    /// The source is in 0.0..=1.0, so the product is in 0.0..=100.0, and rounding a value already
    /// inside a range can't take it out.
    fn percentage(self) -> Percentage {
        let percentage: i32 = (self.as_f64() * 100.0).round().saturating_into();
        Percentage::new(percentage)
            .expect("a correct ratio must be convertible to percentage")
    }

    fn float_percentage(self) -> FloatPercentage {
        FloatPercentage::new(self.as_f64() * 100.0)
            .expect("a correct ratio must be convertible to a float percentage")
    }
}

impl Coefficient for Ratio {
    fn as_f64(self) -> f64 {
        self.value()
    }
}

impl Coefficient for PayoutRatio {
    fn as_f64(self) -> f64 {
        f64::from(self.value())
    }
}

#[domain_type(
    number,
    validated(
        percentage_range_validator,
        error_message("must be between 0 and 100")
    ),
    features(no_auto_display)
)]
pub struct Percentage(i32);

impl std::fmt::Display for Percentage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}%", self.value())
    }
}

#[domain_type(
    number,
    validated(
        percentage_range_validator_f64,
        error_message("must be between 0.0 and 100.0")
    ),
    features(no_auto_display)
)]
pub struct FloatPercentage(f64);

impl std::fmt::Display for FloatPercentage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:.2}%", self.value())
    }
}

impl From<Ratio> for Percentage {
    fn from(ratio: Ratio) -> Self {
        ratio.percentage()
    }
}

impl From<Ratio> for FloatPercentage {
    fn from(ratio: Ratio) -> Self {
        ratio.float_percentage()
    }
}

impl From<PayoutRatio> for FloatPercentage {
    fn from(ratio: PayoutRatio) -> Self {
        ratio.float_percentage()
    }
}
