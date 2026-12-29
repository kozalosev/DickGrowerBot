#[cfg(test)]
#[path = "tests/pagination.rs"]
mod tests;

use domain_types::traits::SaturatingInto;
use domain_types_macro::domain_type;
use crate::{error, number};

number!(Offset, i32);
number!(Limit, u16);
number!(Page, u16);

error!(InvalidPage);

impl From<u16> for Offset {
    fn from(value: u16) -> Self {
        Self(i32::from(value))
    }
}

impl From<u8> for Limit {
    fn from(value: u8) -> Self {
        Self(u16::from(value))
    }
}

impl Offset {
    /// Where the page starts. Two `u16` can multiply out to more than an `i32` holds, so the
    /// product is taken in `i64` and cut down to the offset a query can carry.
    pub fn calculate(page: Page, limit: Limit) -> Offset {
        let page = i64::from(page);
        let limit = i64::from(limit);
        Self((page * limit).saturating_into())
    }
}

impl Page {
    pub fn first() -> Self {
        Self(0)
    }
}
