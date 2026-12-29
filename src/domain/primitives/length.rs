use std::ops::Add;
use domain_types::errors::{ArithmeticOperation, DomainArithmeticOverflowError as OverflowError};
use domain_types::traits::SaturatingInto;
use domain_types_macro::domain_type;
use crate::domain::primitives::Percentage;
use crate::number;

number!(Length, i64);
number!(LengthIncrement, u64);

number!(Bet, u32);
number!(LoanPayout, u32);

#[domain_type(number, features(no_auto_display))]
struct SignedLengthChange(i64);

impl std::fmt::Display for SignedLengthChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if f.sign_plus() && self.0 >= 0 {
            write!(f, "+{}", self.0)
        } else {
            write!(f, "{}", self.0)
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, derive_more::Display)]
#[display("{_0}")]
pub enum LengthChange {
    Signed(SignedLengthChange),
    Increment(LengthIncrement),
}

impl LengthChange {
    /// Shorthand for `LengthChange::Signed(SignedLengthChange::new(value))`.
    pub fn signed(value: i64) -> Self {
        Self::Signed(SignedLengthChange::new(value))
    }

    /// Signed, because a change can go either way. An increment is unsigned and always fits.
    pub fn value(self) -> i64 {
        match self {
            LengthChange::Signed(value) => value.value(),
            LengthChange::Increment(value) => value.saturating_into()
        }
    }

    pub fn is_zero(self) -> bool {
        self.value() == 0
    }
}

impl From<SignedLengthChange> for LengthChange {
    fn from(value: SignedLengthChange) -> Self {
        Self::Signed(value)
    }
}

impl From<LengthIncrement> for LengthChange {
    fn from(value: LengthIncrement) -> Self {
        Self::Increment(value)
    }
}

impl Add<SignedLengthChange> for LengthChange {
    type Output = Result<LengthChange, OverflowError<i64>>;

    fn add(self, rhs: SignedLengthChange) -> Self::Output {
        self.value().checked_add(rhs.value())
            .map(SignedLengthChange::new)
            .map(LengthChange::Signed)
            .ok_or(OverflowError::new(ArithmeticOperation::Addition, self.value(), rhs.value()))
    }
}

impl Bet {
    pub const MAX: Bet = Bet::new(u32::MAX);

    /// A share of the length, rounded up so that a small one is still a bet. There is nothing to
    /// take from a negative length.
    pub fn share_of(length: Length, share: Percentage) -> Self {
        let length: u64 = length.value().saturating_into();
        let share: u64 = share.value().saturating_into();
        let bet = length.saturating_mul(share).div_ceil(100);
        Self::new(bet.saturating_into())
    }

    pub fn as_length_change_for_winner(&self) -> LengthChange {
        LengthChange::Increment(LengthIncrement::new(self.0.into()))
    }

    pub fn as_length_change_for_loser(&self) -> LengthChange {
        let value: i64 = self.0.into();
        LengthChange::signed(-value)
    }
}
