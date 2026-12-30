use serde_json::json;
use teloxide::types::Message;
use crate::domain::primitives::{Bet, DisplayName, UserId};
use crate::handlers::utils::callbacks::CallbackDataWithPrefix;
use crate::test_bot::{bot_message_json, Chat};
use super::{is_centimeters, offer_initiator, with_ascii_digits, without_centimeters, BattleAction, BattleCallbackData, Digits, UserInfo};

#[test]
fn the_button_carries_the_opponent_when_there_is_one() {
    let open = BattleCallbackData::new(UserId::new(1), Bet::new(5), None);
    let parsed = BattleCallbackData::try_from(open.to_string())
        .expect("couldn't parse an open challenge");
    assert_eq!(parsed.opponent, None);

    let targeted = BattleCallbackData::new(UserId::new(1), Bet::new(5), Some(UserId::new(2)));
    let parsed = BattleCallbackData::try_from(targeted.to_string())
        .expect("couldn't parse a targeted challenge");
    assert_eq!(parsed.initiator, UserId::new(1));
    assert_eq!(parsed.bet, Bet::new(5));
    assert_eq!(parsed.opponent, Some(UserId::new(2)));

    let widest_uid = UserId::new(u64::from(u32::MAX) << 20);
    let widest = BattleCallbackData::new(widest_uid, Bet::new(u32::MAX), Some(widest_uid));
    let data = widest.to_data_string();
    assert!(data.len() <= 64, "Telegram takes up to 64 bytes of callback data, got {}: {data}", data.len());
}

/// A button posted before the opponent, or before the timestamp, still parses, and so does one
/// whose missing timestamp was written back as `OLDVER`.
#[test]
fn an_old_button_without_the_opponent_still_parses() {
    let cases = [
        ("before targeted challenges", "1:5:12345"),
        ("before the timestamp", "1:5"),
        ("written back", "1:5:OLDVER"),
    ];
    for (case, data) in cases {
        let parsed = BattleCallbackData::try_from(data.to_owned())
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        assert_eq!((parsed.initiator, parsed.bet, parsed.opponent), (UserId::new(1), Bet::new(5), None), "{case}");
    }
    assert!(BattleCallbackData::try_from("1:x".to_owned()).is_err(), "a malformed bet");
}

/// The button that calls an offer off names the same offer as the one that accepts it, so the two can't
/// be answered at once.
#[test]
fn both_buttons_name_the_same_offer() {
    let widest_uid = UserId::new(u64::from(u32::MAX) << 20);
    for opponent in [None, Some(widest_uid)] {
        let accept = BattleCallbackData::new(widest_uid, Bet::new(u32::MAX), opponent);
        let data = accept.refusal().to_data_string();
        assert!(data.len() <= 64, "Telegram takes up to 64 bytes of callback data, got {}: {data}", data.len());

        let refuse = BattleCallbackData::from_data_string(&data)
            .expect("couldn't parse a refusal");
        assert_eq!((refuse.initiator, refuse.opponent, refuse.action), (widest_uid, opponent, BattleAction::Refuse));
        assert_eq!(refuse.offer_key().to_string(), accept.offer_key().to_string());

        let accept = BattleCallbackData::from_data_string(&accept.to_data_string())
            .expect("couldn't parse an offer");
        assert_eq!(accept.action, BattleAction::Accept);
    }
}

/// The name comes from the user, so its markup must not reach the message.
#[test]
fn a_mention_links_to_the_user_by_an_escaped_name() {
    let user = UserInfo { uid: UserId::new(42), name: DisplayName::new("<b>Bob</b> & Co".to_owned()) };
    assert_eq!(user.mention(), "<a href=\"tg://user?id=42\">\u{200e}&lt;b&gt;Bob&lt;/b&gt; &amp; Co\u{200e}</a>");
}

#[test]
fn every_spelling_of_centimeters_is_known_apart_and_joined() {
    let units = ["cm", "Cm", "CM", "см", "См", "СМ", "سانتی\u{200c}متر", "سانتیمتر", "سانت", "厘米", "公分", "釐米"];
    for unit in units {
        assert!(is_centimeters(unit), "{unit}");
        assert_eq!(without_centimeters(&format!("10{unit}")), "10", "{unit}");
    }
    for word in ["10", "10km", "10%"] {
        assert!(!is_centimeters(word), "{word}");
        assert_eq!(without_centimeters(word), word);
    }
}

#[test]
fn the_digits_are_those_of_the_first_number_outside_a_username() {
    let cases = [
        ("/pvp 10", Some(Digits::Ascii)),
        ("pvp ۱۰ سانت", Some(Digits::Persian)),
        ("@player_1 ٥", Some(Digits::EasternArabic)),
        ("/pvp １０％", Some(Digits::FullWidth)),
        ("@player_1", None),
        ("/pvp", None),
    ];
    for (text, digits) in cases {
        assert_eq!(Digits::of(text), digits, "{text}");
    }
}

#[test]
fn digits_of_other_keyboards_become_ascii_ones() {
    let cases = [
        ("۰۱۲۳۴۵۶۷۸۹", "0123456789"),
        ("٠١٢٣٤٥٦٧٨٩", "0123456789"),
        ("０１２３４５６７８９", "0123456789"),
        ("-۵", "-5"),
        ("10", "10"),
        ("متر", "متر"),
        ("厘米", "厘米"),
    ];
    for (word, expected) in cases {
        assert_eq!(with_ascii_digits(word), expected, "{word}");
    }
}

/// The initiator of an offer is read off its button, whoever it is aimed at; a message with no
/// battle button has none.
#[test]
fn the_initiator_of_an_offer_is_read_off_its_button() {
    let message = |button_data: Option<String>| -> Message {
        serde_json::from_value(bot_message_json(Chat::Group, 50, button_data.as_deref()))
            .expect("couldn't build the message")
    };
    let open = BattleCallbackData::new(UserId::new(1), Bet::new(5), None);
    let targeted = BattleCallbackData::new(UserId::new(1), Bet::new(5), Some(UserId::new(2)));
    assert_eq!(offer_initiator(&message(Some(open.to_data_string()))), Some(UserId::new(1)));
    assert_eq!(offer_initiator(&message(Some(targeted.to_data_string()))), Some(UserId::new(1)));
    assert_eq!(offer_initiator(&message(Some("top:2".to_owned()))), None);
    assert_eq!(offer_initiator(&message(None)), None);

    let mut with_a_link = bot_message_json(Chat::Group, 50, None);
    with_a_link["reply_markup"] = json!({ "inline_keyboard": [[{ "text": "a link", "url": "https://t.me/" }]] });
    let with_a_link: Message = serde_json::from_value(with_a_link).expect("couldn't build the message");
    assert_eq!(offer_initiator(&with_a_link), None);
}
