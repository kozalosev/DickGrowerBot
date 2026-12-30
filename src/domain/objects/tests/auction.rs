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
