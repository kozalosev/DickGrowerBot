use teloxide::types::{InlineQuery, InlineQueryId, User, UserId};
use domain_types::literal;
use crate::domain::primitives::PromoCode;
use crate::handlers::utils::callbacks::{build_callback_query, CallbackDataWithPrefix};
use super::{promo_inline_filter, PromoCallbackData};

/// Every answer survives the button, and the longest code still fits Telegram's 64 bytes.
#[test]
fn callback_data_round_trip() {
    let longest = literal!(PromoCode = "промокодпромокод");
    for data in [PromoCallbackData::Confirm(longest), PromoCallbackData::Cancel] {
        let wire = data.to_data_string();
        assert!(wire.len() <= 64, "{wire} is too long for a button");
        let parsed = PromoCallbackData::parse(&build_callback_query(wire))
            .expect("couldn't parse the callback data");
        assert_eq!(parsed, data);
    }
}

/// The inline button is offered for what the type would accept, and for nothing else.
#[test]
fn only_a_well_formed_code_is_offered() {
    for accepted in ["TESTPROMO", "test-11_1", "промо-код", "тест1234", "T34"] {
        assert!(promo_inline_filter(query(accepted)), "{accepted} should be offered");
    }
    for refused in ["T3", "PROMO!", "VERYVERYLONGLONGPROMOCODE"] {
        assert!(!promo_inline_filter(query(refused)), "{refused} should not be offered");
    }
}

fn query(text: &str) -> InlineQuery {
    InlineQuery {
        id: InlineQueryId("1".to_owned()),
        from: User {
            id: UserId(1),
            is_bot: false,
            first_name: "test".to_owned(),
            last_name: None,
            username: None,
            language_code: None,
            is_premium: false,
            added_to_attachment_menu: false,
        },
        query: text.to_owned(),
        offset: String::default(),
        chat_type: None,
        location: None,
    }
}
