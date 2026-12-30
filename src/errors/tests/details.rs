use anyhow::Context;
use crate::domain::primitives::{Count, LengthChange, LoanPayout, UserId};
use crate::errors::flat::Flatten;
use super::{DetailedContext, Details, ErrorFields};

#[test]
fn the_fields_are_found_under_further_contexts() {
    let error: Box<dyn std::error::Error + Send + Sync> = Err::<(), _>(std::fmt::Error)
        .detailed_context(Details::new("couldn't pay for the loan")
            .payout(LoanPayout::new(5)))
        .user_context(UserId::new(42), "couldn't borrow")
        .context("the outer context")
        .unwrap_err()
        .into();

    let fields = ErrorFields::of(error.as_ref());

    let expected = ErrorFields { subject_uid: Some(UserId::new(42)), payout: Some(LoanPayout::new(5)), ..ErrorFields::default() };
    assert_eq!(fields, expected);
}

#[test]
fn the_outermost_value_wins() {
    let error: Box<dyn std::error::Error + Send + Sync> = Err::<(), _>(std::fmt::Error)
        .user_context(UserId::new(1), "the inner context")
        .user_context(UserId::new(2), "the outer context")
        .unwrap_err()
        .into();

    let fields = ErrorFields::of(error.as_ref());

    assert_eq!(fields.subject_uid, Some(UserId::new(2)));
}

#[test]
fn the_values_stay_out_of_the_text() {
    let error = Err::<(), _>(std::fmt::Error)
        .detailed_context(Details::new("couldn't update the length")
            .subject_uid(UserId::new(42))
            .length_change(LengthChange::signed(-3)))
        .user_context(UserId::new(7), "couldn't borrow")
        .unwrap_err();

    let line = error.flat().to_string();

    assert_eq!(line, "couldn't borrow: couldn't update the length: an error occurred when formatting an argument");
}

#[test]
fn details_without_a_source_are_an_error_of_their_own() {
    let details = Details::new("unexpected count of chats")
        .count(Count::<()>::new(3));
    let error: Box<dyn std::error::Error + Send + Sync> = anyhow::Error::from(details)
        .context("couldn't upsert the chat")
        .into();

    let fields = ErrorFields::of(error.as_ref());
    let line = error.flat().to_string();

    assert_eq!(fields.count, Some(3));
    assert_eq!(line, "couldn't upsert the chat: unexpected count of chats");
}
