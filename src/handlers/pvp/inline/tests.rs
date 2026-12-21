use teloxide::types::InlineQueryResultsButtonKind;
use crate::domain::primitives::{Bet, LanguageCode, StartParameter};
use super::{inline_offer, inline_refusal_explanation, InlineOffer, InlineRefusal};

const DEFAULT: Bet = Bet::new(10);

#[test]
fn an_inline_bet_is_a_number_alone_or_after_pvp() {
    let accepted = [
        ("100", 100),
        ("pvp 100", 100),
        ("Pvp 100", 100),
        ("PVP   100 ", 100),
        ("battle 100", 100),
        ("Attack 100", 100),
        ("fight 100", 100),
        (" 5", 5),
    ];
    for (query, bet) in accepted {
        let offer = inline_offer(query, DEFAULT);
        assert_eq!(offer, Some(InlineOffer { bet: Bet::new(bet), opponent: None }), "{query:?}");
    }
}

#[test]
fn the_command_alone_takes_the_default_bet() {
    for query in ["pvp", "Pvp ", " FIGHT"] {
        let offer = inline_offer(query, DEFAULT);
        assert_eq!(offer, Some(InlineOffer { bet: DEFAULT, opponent: None }), "{query:?}");
    }
}

#[test]
fn an_inline_offer_may_name_its_opponent_anywhere() {
    let accepted = [
        ("pvp 100 @some_player", 100),
        ("pvp @some_player 100", 100),
        ("@some_player pvp 100", 100),
        ("100 @some_player", 100),
        ("@some_player 100", 100),
        ("pvp @some_player", DEFAULT.value()),
        ("@some_player", DEFAULT.value()),
    ];
    for (query, bet) in accepted {
        let offer = inline_offer(query, DEFAULT);
        let expected = InlineOffer { bet: Bet::new(bet), opponent: Some("@some_player") };
        assert_eq!(offer, Some(expected), "{query:?}");
    }
}

#[test]
fn an_opponent_is_kept_as_typed() {
    let offer = inline_offer("pvp 10 @ko", DEFAULT);
    assert_eq!(offer, Some(InlineOffer { bet: Bet::new(10), opponent: Some("@ko") }));
}

#[test]
fn a_refusal_button_leads_back_to_its_reason() {
    let lang_code = LanguageCode::new("en".to_owned());
    for refusal in [InlineRefusal::Unknown("@some_player".to_owned()), InlineRefusal::SamePerson] {
        let InlineQueryResultsButtonKind::StartParameter(param) = refusal.button(&lang_code).kind else {
            panic!("the button must open the bot")
        };
        assert!(StartParameter::new(param.clone()).is_ok(), "Telegram must take {param}");
        assert!(inline_refusal_explanation(&param, &lang_code).is_some(), "{param}");
    }
    for param in ["", "pvp", "pvp-rejected-", "pvp-rejected-not_enough_initiator", "promo-abc"] {
        assert!(inline_refusal_explanation(param, &lang_code).is_none(), "{param}");
    }
}

#[test]
fn anything_else_holds_no_bet() {
    let refused = ["", "pvp100", "pvp 100 200", "pvp abc", "grow 100", "grow", "-5", "abc",
        "pvp 100 @some_player @other", "grow @some_player", "abc @some_player"];
    for query in refused {
        assert_eq!(inline_offer(query, DEFAULT), None, "{query:?}");
    }
}
