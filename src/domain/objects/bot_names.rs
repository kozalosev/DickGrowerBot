#[cfg(test)]
#[path = "tests/bot_names.rs"]
mod tests;

use std::fmt::{Display, Formatter};
use std::sync::Arc;
use itertools::Itertools;
use teloxide::utils::command::BotCommands;
use crate::domain::primitives::Username;

/// Every username the bot answers to, the one `getMe` returns first.
#[derive(Clone, Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub struct BotNames(Arc<[Username]>);

impl BotNames {
    pub fn new(primary: Username, others: impl IntoIterator<Item = Username>) -> Self {
        let names = std::iter::once(primary)
            .chain(others)
            .unique_by(|name| name.value().to_ascii_lowercase())
            .collect();
        Self(names)
    }

    pub fn is_ours(&self, name: &str) -> bool {
        self.0.iter().any(|known| known.value().eq_ignore_ascii_case(name))
    }

    /// The command, if the text is one addressed to nobody or to one of our names.
    pub fn parse<C: BotCommands>(&self, text: &str) -> Option<C> {
        let addressee = text.split_whitespace()
            .next()
            .and_then(|word| word.split_once('@'))
            .map(|(_, name)| name)
            .filter(|name| self.is_ours(name));
        C::parse(text, addressee.unwrap_or_else(|| self.primary())).ok()
    }

    fn primary(&self) -> &str {
        self.0[0].value()
    }
}

impl Display for BotNames {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let names = self.0.iter()
            .map(Username::to_string)
            .join(", ");
        f.write_str(&names)
    }
}
