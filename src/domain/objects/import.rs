#[cfg(test)]
#[path = "tests/import.rs"]
mod tests;

use std::str::FromStr;
use domain_types::literal;
use strum::IntoEnumIterator;
use crate::domain::primitives::Username;

const PIPISA_NAME_LENGTH: usize = 13;
const ELLIPSIS: &str = "...";
const PIPISA_MARKS: [&str; 2] = ["🍆", "🤥"];

#[derive(Debug, PartialEq, Eq, Clone, Copy, strum_macros::EnumIter)]
pub enum CompetitorBotKind {
    Pipisa,
    Kraft28,
}

impl From<CompetitorBotKind> for Username {
    fn from(kind: CompetitorBotKind) -> Self {
        match kind {
            CompetitorBotKind::Pipisa => literal!(Username = "pipisabot"),
            CompetitorBotKind::Kraft28 => literal!(Username = "kraft28_bot"),
        }
    }
}

impl CompetitorBotKind {
    /// Whether a leaderboard of this bot, which shows `shown_name`, may mean a user whose name is
    /// `full_name`.
    ///
    /// Pipisa shows a name of up to 13 characters whole. A longer one is cut to 13 characters and
    /// gets the ellipsis. The first place of a leaderboard is marked with 🍆 and the last one with 🤥,
    /// whatever the length of the name; the mark goes before the ellipsis. Kraft28 shows the first
    /// name only.
    pub fn matches_name(&self, full_name: &str, shown_name: &str) -> bool {
        match self {
            CompetitorBotKind::Pipisa => {
                full_name == shown_name
                    || full_name == strip_mark(shown_name)
                    || shown_name.strip_suffix(ELLIPSIS).is_some_and(|cut| {
                        full_name.chars().count() > PIPISA_NAME_LENGTH
                            && full_name.chars().take(PIPISA_NAME_LENGTH).eq(strip_mark(cut).chars())
                    })
            },
            CompetitorBotKind::Kraft28 => {
                full_name == shown_name
                    || full_name.strip_prefix(shown_name).is_some_and(|rest| rest.starts_with(' '))
            }
        }
    }
}

fn strip_mark(name: &str) -> &str {
    PIPISA_MARKS.iter()
        .find_map(|mark| name.strip_suffix(mark))
        .unwrap_or(name)
}

impl FromStr for CompetitorBotKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value.parse::<Username>()
            .ok()
            .and_then(|username| Self::iter().find(|&kind| Username::from(kind) == username))
            .ok_or_else(|| "Unknown CompetitorBotKind".to_owned())
    }
}
