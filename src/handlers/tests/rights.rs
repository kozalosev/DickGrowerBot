use super::*;

#[test]
fn a_promotion_that_grants_the_right_is_remembered() {
    let upd = updated(supergroup(), member(), admin(true));
    assert_eq!(right_to_remember(&upd), Some(true));
}

#[test]
fn a_demotion_that_takes_it_away_is_remembered() {
    let upd = updated(supergroup(), admin(true), member());
    assert_eq!(right_to_remember(&upd), Some(false));
}

#[test]
fn an_administrator_who_may_not_delete_counts_as_an_ordinary_member() {
    let upd = updated(supergroup(), member(), admin(false));
    assert_eq!(right_to_remember(&upd), Some(false));
}

/// The one that adds the bot to a legacy group as an administrator: the setup branch consumes
/// this update, so it has to be recorded before the branches rather than by one of them.
#[test]
fn joining_a_group_as_an_administrator_is_remembered() {
    let upd = updated(supergroup(), left(), admin(true));
    assert_eq!(right_to_remember(&upd), Some(true));
}

/// Neither status may delete, so nothing *changed* — but this is the update that says the bot
/// is an ordinary member here, and it arrives before the first command does.
#[test]
fn joining_a_group_as_an_ordinary_member_is_remembered_too() {
    let upd = updated(supergroup(), left(), member());
    assert_eq!(right_to_remember(&upd), Some(false));
}

#[test]
fn being_added_back_lets_the_chat_be_reached_again() {
    let upd = updated(supergroup(), left(), member());
    assert!(may_post_again(&upd));
}

#[test]
fn being_unmuted_lets_the_chat_be_reached_again() {
    let upd = updated(supergroup(), muted(false), muted(true));
    assert!(may_post_again(&upd));
}

/// The mark is only ever taken off, never put on here: losing the right is what the failed send
/// finds out, and guessing at it from a status change would take a chat away on a demotion that
/// says nothing about posting.
#[test]
fn losing_the_right_is_not_a_reason_to_clear_anything() {
    assert!(!may_post_again(&updated(supergroup(), member(), left())));
    assert!(!may_post_again(&updated(supergroup(), muted(true), muted(false))));
}

/// A promotion changes what the bot may do, but it could already post, so nothing about
/// reachability has changed and the mark (if any) was about something else.
#[test]
fn a_promotion_alone_clears_nothing() {
    let upd = updated(supergroup(), member(), admin(true));
    assert!(!may_post_again(&upd));
}

#[test]
fn a_private_chat_is_never_of_interest() {
    let upd = updated(private(), member(), admin(true));
    assert_eq!(right_to_remember(&upd), None);
}

/// A muted bot, which is one of the two ways a chat gets marked unreachable in the first place.
fn muted(can_send: bool) -> serde_json::Value {
    serde_json::json!({
        "status": "restricted",
        "user": bot(),
        "until_date": 0,
        "is_member": true,
        "can_send_messages": can_send,
        "can_send_audios": false,
        "can_send_documents": false,
        "can_send_photos": false,
        "can_send_videos": false,
        "can_send_video_notes": false,
        "can_send_voice_notes": false,
        "can_send_polls": false,
        "can_send_other_messages": false,
        "can_add_web_page_previews": false,
        "can_change_info": false,
        "can_invite_users": false,
        "can_pin_messages": false,
        "can_manage_topics": false,
    })
}

/// Builds the update out of the JSON Telegram itself would have sent: `ChatMemberUpdated` has
/// far more fields than a test wants to name, and the member variants are what is being tested.
fn updated(chat: serde_json::Value, old: serde_json::Value, new: serde_json::Value) -> ChatMemberUpdated {
    serde_json::from_value(serde_json::json!({
        "chat": chat,
        "from": { "id": 1, "is_bot": false, "first_name": "Tester" },
        "date": 0,
        "old_chat_member": old,
        "new_chat_member": new,
    })).expect("couldn't build the update")
}

fn supergroup() -> serde_json::Value {
    serde_json::json!({ "id": -1001234567890i64, "type": "supergroup", "title": "Test" })
}

fn private() -> serde_json::Value {
    serde_json::json!({ "id": 1, "type": "private", "first_name": "Tester" })
}

fn bot() -> serde_json::Value {
    serde_json::json!({ "id": 42, "is_bot": true, "first_name": "Bot", "username": "test_bot" })
}

fn member() -> serde_json::Value {
    serde_json::json!({ "status": "member", "user": bot() })
}

fn left() -> serde_json::Value {
    serde_json::json!({ "status": "left", "user": bot() })
}

/// An administrator, with every right Telegram sends spelled out — `can_delete_messages` is
/// the one being varied.
fn admin(can_delete: bool) -> serde_json::Value {
    serde_json::json!({
        "status": "administrator",
        "user": bot(),
        "can_be_edited": false,
        "is_anonymous": false,
        "can_manage_chat": true,
        "can_delete_messages": can_delete,
        "can_manage_video_chats": false,
        "can_restrict_members": false,
        "can_promote_members": false,
        "can_change_info": false,
        "can_invite_users": false,
        "can_post_stories": false,
        "can_edit_stories": false,
        "can_delete_stories": false,
    })
}
