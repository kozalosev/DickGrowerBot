#[cfg(test)]
#[path = "tests/env.rs"]
mod tests;

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt::Display;
use std::str::FromStr;
use std::time::Duration;
use anyhow::anyhow;
use crate::domain::primitives::chat::TelegramChatId;
use crate::domain::primitives::Ratio;
use crate::errors::flat::flat;

pub(super) fn get_env_mandatory_value<T, E>(key: &str) -> anyhow::Result<T>
where
    T: FromStr<Err = E>,
    E: Error + Send + Sync + 'static
{
    std::env::var(key)?
        .parse()
        .map_err(|e: E| anyhow!(e))
}

pub fn get_env_value_or_default<T, E>(key: &str, default: T) -> T
where
    T: FromStr<Err = E> + Display,
    E: Error + Send + Sync + 'static
{
    std::env::var(key)
        .map_err(|e| {
            tracing::warn!(key = %key, default = %default, "no value was found for an optional environment variable, using the default");
            anyhow!(e)
        })
        .and_then(|v| v.parse()
            .map_err(|e: E| {
                tracing::warn!(key = %key, default = %default, "invalid value of an environment variable, using the default");
                anyhow!(e)
            }))
        .unwrap_or(default)
}

pub(super) fn get_optional_env_value<T>(key: &str) -> T
where
    T: Default + FromStr + Display,
    <T as FromStr>::Err: Error + Send + Sync + 'static
{
    get_env_value_or_default(key, T::default())
}

/// A variable that is set and not empty, which is how an optional integration is switched on. An
/// empty value counts as unset, so a variable left blank in `.env` turns the feature off rather
/// than configuring it with nothing. Nothing is logged: the caller says what the absence means.
pub(super) fn get_optional_env_string(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|value| !value.is_empty())
}

/// [`get_optional_env_string`] parsed into `T`. A value that doesn't parse is logged and counts as
/// unset.
pub(super) fn get_optional_env<T>(key: &str) -> Option<T>
where
    T: FromStr,
    <T as FromStr>::Err: Error,
{
    get_optional_env_string(key)?
        .parse::<T>()
        .inspect_err(|e| tracing::warn!(error = flat!(e), %key, "invalid value of an environment variable, ignoring it"))
        .ok()
}

/// Reads a domain value from an environment variable, with a fallback and a lower bound written as
/// the plain numbers they are.
///
/// Use it through [`env_value!`], which wraps those numbers in the domain type.
///
/// The variable itself is parsed by `T`'s own `FromStr`, so a validated type turns a bad value down
/// exactly as it would anywhere else and the fallback takes over.
pub(super) struct EnvValue<'a, T> {
    key: &'a str,
    default: T,
    min: Option<T>,
}

impl <'a, T, E> EnvValue<'a, T>
where
    T: FromStr<Err = E> + Display + PartialOrd + Default,
    E: Error + Send + Sync + 'static
{
    pub fn of(key: &'a str) -> Self {
        Self { key, default: T::default(), min: None }
    }

    /// What to read when the variable is missing or unparsable. `T::default()` without this call.
    pub fn or(mut self, default: T) -> Self {
        self.default = default;
        self
    }

    /// Raises anything smaller. Without this call nothing is raised, which is not the same as a
    /// bound of zero.
    pub fn at_least(mut self, min: T) -> Self {
        self.min = Some(min);
        self
    }

    pub fn read(self) -> T {
        let value = get_env_value_or_default(self.key, self.default);
        match self.min {
            Some(min) if value < min => min,
            _ => value,
        }
    }
}

/// Reads an environment variable into a domain type, taking the fallback and the lower bound as
/// bare numbers.
///
/// Both go through the type's `new`, so a number too large for the inner type fails the build.
/// Every type used here validates nothing, which is why `new` is enough. A validated type's `new`
/// returns a `Result` and would not compile in this position — that is the signal to write the
/// bound as a `literal!(...)` and hand it over already built.
macro_rules! env_value {
    ($key:literal : $type:ty $(, or = $default:expr)? $(, at_least = $min:expr)?) => {{
        #[allow(unused_mut)]
        let mut value = $crate::config::EnvValue::<$type>::of($key);
        $( value = value.or(<$type>::new($default)); )?
        $( value = value.at_least(<$type>::new($min)); )?
        value.read()
    }};
}

pub(crate) use env_value;

/// A [`Duration`] read from an environment variable that carries its unit in the value.
///
/// **The value says the unit**, as a letter after the number: `15m`, `1h`, `3d`, `30s`. So a knob
/// has one name whatever anyone writes it in, and changing `900` to `15m` is an edit to the value
/// alone — no rename, no code change, and no way for a name and a number to end up disagreeing.
///
/// A bare number is seconds, which is what every value written before this meant.
pub struct EnvDuration<'a> {
    key: &'a str,
    default: Duration,
    min: Option<Duration>,
}

impl<'a> EnvDuration<'a> {
    pub fn new(key: &'a str) -> Self {
        Self { key, default: Duration::ZERO, min: None }
    }

    /// What to read when the variable is missing or unreadable. Zero without this call, which every
    /// optional feature takes to mean "off".
    pub fn or(mut self, default: Duration) -> Self {
        self.default = default;
        self
    }

    /// Raises anything smaller — for the intervals a zero would turn into a busy loop. Without this
    /// call nothing is raised, which is not the same as a bound of zero.
    pub fn at_least(mut self, min: Duration) -> Self {
        self.min = Some(min);
        self
    }

    pub fn read(self) -> Duration {
        let value = get_optional_env_duration(self.key).unwrap_or(self.default);
        self.min.map_or(value, |min| value.max(min))
    }
}

/// A span written as a number and a unit — `250ms`, `30s`, `15m`, `1h`, `3d` — or a bare number,
/// which is seconds. The letters may be upper case.
pub(super) fn parse_duration(raw: &str) -> Result<Duration, InvalidDuration> {
    let raw = raw.trim();
    let last = raw.chars().next_back().ok_or(InvalidDuration::Empty)?;
    // `ms` is the only unit of two letters, and it ends in the same one as `s`, so it has to be
    // tried first — otherwise every millisecond value would quietly read as that many seconds.
    let (number, millis_per_unit) = if let Some(number) = strip_unit(raw, "ms") {
        (number, 1)
    } else {
        // Only the four ASCII letters are ever sliced off, so the cut can't land inside a character.
        match last.to_ascii_lowercase() {
            's' => (&raw[..raw.len() - 1], 1_000),
            'm' => (&raw[..raw.len() - 1], 60 * 1_000),
            'h' => (&raw[..raw.len() - 1], 60 * 60 * 1_000),
            'd' => (&raw[..raw.len() - 1], 60 * 60 * 24 * 1_000),
            other if other.is_alphabetic() => return Err(InvalidDuration::Unit(last)),
            _ => (raw, 1_000),
        }
    };
    let count: u64 = number.trim().parse().map_err(InvalidDuration::Number)?;
    Ok(Duration::from_millis(count.saturating_mul(millis_per_unit)))
}

/// What comes before `unit`, when the value ends with it. `get` refuses a cut inside a character,
/// so a value ending in a multi-byte character simply doesn't match.
fn strip_unit<'a>(raw: &'a str, unit: &str) -> Option<&'a str> {
    let start = raw.len().checked_sub(unit.len())?;
    raw.get(start..)
        .filter(|tail| tail.eq_ignore_ascii_case(unit))
        .map(|_| &raw[..start])
}

/// Why a value isn't a span. Worth telling apart in the log: a number too large to hold is a
/// different mistake from a letter nobody knows, and both read as "not a duration" otherwise.
#[derive(Debug, derive_more::Display)]
pub(super) enum InvalidDuration {
    #[display("it is empty")]
    Empty,
    #[display("'{_0}' is not a unit — use s, m, h or d")]
    Unit(char),
    #[display("{_0}")]
    Number(std::num::ParseIntError),
}

impl Error for InvalidDuration {}

/// The items of a comma-separated list, trimmed, with the empty ones left out.
pub(super) fn list_items(raw: &str) -> impl Iterator<Item = &str> {
    raw.split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
}

/// A comma-separated list of numbers, sorted and without repetitions. An empty value is an empty list.
pub(super) fn parse_sorted_numbers(raw: &str) -> Result<BTreeSet<u32>, std::num::ParseIntError> {
    list_items(raw)
        .map(str::parse)
        .collect()
}

/// The spans a fallback is written in. `Duration::from_days` is still unstable, so one of the four
/// has to be written out — and once one is, the other three earn their place by keeping every
/// fallback in the config the same shape.
pub const fn secs(count: u64) -> Duration {
    Duration::from_secs(count)
}

pub const fn mins(count: u64) -> Duration {
    Duration::from_mins(count)
}

pub const fn hours(count: u64) -> Duration {
    Duration::from_hours(count)
}

pub const fn days(count: u64) -> Duration {
    Duration::from_hours(count * 24)
}

/// Reads a [`Duration`] from a variable that carries its unit in the value, with a fallback and a
/// lower bound. Shaped like [`env_value!`] above.
///
/// A bound of `secs(1)` is the usual one, and what it guards is an interval of zero, which spins.
macro_rules! env_duration {
    ($key:literal $(, or = $default:expr)? $(, at_least = $min:expr)?) => {{
        #[allow(unused_mut)]
        let mut value = $crate::config::EnvDuration::new($key);
        $( value = value.or($default); )?
        $( value = value.at_least($min); )?
        value.read()
    }};
}

pub(crate) use env_duration;

/// The span a variable holds, or nothing when it is unset, empty or unreadable.
///
/// The one place a duration is read. [`EnvDuration`] is this plus a fallback and a floor, and a
/// caller whose default belongs to somebody else — teloxide's own timeouts — takes the `None`
/// instead.
///
/// Both ways of having no value are logged, as [`get_env_value_or_default`] logs its own: what the
/// bot fell back to is worth having in the log of a start, and a variable that was meant to be set
/// and isn't looks the same as one nobody ever set until something says so.
pub(super) fn get_optional_env_duration(key: &str) -> Option<Duration> {
    let raw = get_optional_env_string(key)
        .or_else(|| {
            tracing::warn!(key = %key, "no duration was configured for an optional environment variable");
            None
        })?;
    parse_duration(&raw)
        .inspect_err(|e| tracing::warn!(key = %key, value = raw, error = flat!(e),
            "couldn't read a duration, so it counts as unset"))
        .ok()
}

pub(super) fn get_optional_env_ratio(key: &str) -> Option<Ratio> {
    let value = get_env_value_or_default(key, -1.0);
    Ratio::new(value)
        .inspect_err(|_| tracing::warn!(key = %key, value = %value, "the feature is disabled because of an invalid value"))
        .ok()
}

pub(super) fn get_optional_chat_id(key: &str) -> Option<TelegramChatId> {
    std::env::var(key)
        .ok()
        .filter(|id| !id.is_empty())
        .and_then(|id| id.parse::<i64>()
             .inspect_err(|e| tracing::warn!(key = %key, error = flat!(e), "chat_id is not a number"))
             .ok())
        .map(TelegramChatId::new)
}
