use teloxide::{ApiError, RequestError};
use super::{IgnoreMoot, Moot};

#[test]
fn the_failures_that_leave_nothing_to_do_are_moot() {
    use ApiError::*;
    use Moot::*;

    let cases = [
        (InvalidQueryId, StaleQuery),
        (MessageNotModified, NotModified),
        (MessageToEditNotFound, MessageGone),
        (MessageToDeleteNotFound, MessageGone),
        (MessageIdInvalid, MessageGone),
    ];
    for (api, moot) in cases {
        assert_eq!(Moot::of(&RequestError::Api(api)), Some(moot));
    }
}

#[test]
fn a_refusal_is_not_moot() {
    use ApiError::*;

    for api in [MessageCantBeEdited, BotBlocked, Unknown("Bad Gateway".to_owned())] {
        let result: Result<(), _> = Err(RequestError::Api(api));
        assert!(result.ignore_moot().is_err());
    }
}

#[test]
fn a_moot_failure_is_ignored() {
    let result: Result<(), _> = Err(RequestError::Api(ApiError::InvalidQueryId));
    let ignored = result.ignore_moot();
    assert!(ignored.is_ok(), "a moot failure must not be an error");
}
