use crate::domain::primitives::{Bet, UserId};
use crate::handlers::utils::callbacks::CallbackDataWithPrefix;
use super::BattleCallbackData;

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
