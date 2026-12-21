#[cfg(test)]
#[path = "tests/auction.rs"]
mod tests;

use reqwest::Url;
use crate::domain::primitives::{StartParameter, Username};

/// The bot that auctions promo codes, and the link that opens it.
#[derive(Clone, Debug)]
pub struct AuctionLink {
    bot: Username,
    url: Url,
}

impl AuctionLink {
    /// The link passes `start_parameter` as `start`, or opens the bot bare without one.
    pub fn new(bot: Username, start_parameter: Option<StartParameter>) -> Self {
        let name = bot.value();
        let url = match start_parameter {
            Some(start_parameter) => format!("https://t.me/{name}?start={start_parameter}"),
            None => format!("https://t.me/{name}"),
        };
        let url = Url::parse(&url)
            .expect("a username and a start parameter hold nothing a URL would refuse");
        Self { bot, url }
    }

    pub fn bot(&self) -> &Username {
        &self.bot
    }

    pub fn url(&self) -> &Url {
        &self.url
    }
}
