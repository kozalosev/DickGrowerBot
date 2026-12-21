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

#[cfg(test)]
mod tests {
    use domain_types::literal;
    use crate::domain::primitives::{StartParameter, Username};
    use super::AuctionLink;

    #[test]
    fn the_link_passes_the_start_parameter() {
        let link = AuctionLink::new(
            literal!(Username = "DickAuctionBot"),
            Some(literal!(StartParameter = "utm-dgb")),
        );
        assert_eq!(link.url().as_str(), "https://t.me/DickAuctionBot?start=utm-dgb");
        assert_eq!(link.bot().to_string(), "@DickAuctionBot");
    }

    #[test]
    fn the_link_is_bare_without_a_start_parameter() {
        let link = AuctionLink::new(literal!(Username = "DickAuctionBot"), None);
        assert_eq!(link.url().as_str(), "https://t.me/DickAuctionBot");
    }
}
