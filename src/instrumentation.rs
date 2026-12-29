//! The attributes that measure a function. rustc can't see the body of a function either of them
//! rewrites (tokio-rs/tracing#2082), so a coverage build takes one that leaves the function as it is.

#[cfg(not(coverage))]
pub use autometrics::autometrics;
#[cfg(not(coverage))]
pub use tracing::instrument as span;
// Only a coverage build takes it; this keeps cargo from reporting the dependency as unused.
#[cfg(not(coverage))]
use tracing_instrument_mock as _;

#[cfg(coverage)]
pub use tracing_instrument_mock::{instrument as autometrics, instrument as span};
