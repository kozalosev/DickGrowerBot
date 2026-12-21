use crate::handlers::utils::callbacks::{build_callback_query, CallbackDataWithPrefix};
use super::MentionsCallbackData;

#[test]
fn test_callback_data_wire_format() {
    assert_eq!(MentionsCallbackData::Set(true).to_data_string(), "mentions:on");
    assert_eq!(MentionsCallbackData::Set(false).to_data_string(), "mentions:off");
    assert_eq!(MentionsCallbackData::ToggleHere.to_data_string(), "mentions:here");
}

#[test]
fn test_callback_data_round_trip() {
    for data in [MentionsCallbackData::Set(true), MentionsCallbackData::Set(false), MentionsCallbackData::ToggleHere] {
        let query = build_callback_query(data.to_data_string());
        let parsed = MentionsCallbackData::parse(&query)
            .expect("couldn't parse the callback data");
        assert_eq!(parsed, data);
    }
}
