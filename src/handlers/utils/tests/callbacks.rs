use serde_json::{json, Value};
use teloxide::types::MaybeInaccessibleMessage;
use crate::fake_telegram::FakeApi;
use crate::handlers::mentions::MentionsCallbackData;
use super::*;

const CHAT_ID: i64 = -1001100294568;
const OWNER_ID: u64 = 1253681278;
const NOT_MODIFIED: &str = "Bad Request: message is not modified: specified new message content and reply markup are \
    exactly the same as a current content and reply markup of the message";
const STALE_QUERY: &str = "Bad Request: query is too old and response timeout expired or query id is invalid";

/// A button under a message of a chat edits that message; one under an inline message edits it by
/// its id. An edit that changes nothing, or of a message that is gone, is no failure.
#[tokio::test]
async fn a_press_edits_the_message_its_button_is_under() {
    let in_chat = query_under(Some(chat_message()), None);
    let inline = query_under(None, Some("AgAAAOEcAABzXwsRJ0Cs2A"));
    assert!(get_params_for_message_edit(&build_callback_query(String::new())).is_err());

    let api = FakeApi::start(|_| json!({ "ok": true, "result": chat_message() })).await;
    let params = get_params_for_message_edit(&in_chat).expect("a message of a chat");
    edit_message_text(&api.bot, params, "a page").await.expect("couldn't edit the message");
    let api_inline = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let params = get_params_for_message_edit(&inline).expect("an inline message");
    edit_message_text(&api_inline.bot, params, "a page").await.expect("couldn't edit the message");
    let edits: Vec<Value> = api.calls().into_iter()
        .chain(api_inline.calls())
        .map(|(_, body)| body)
        .collect();
    assert_eq!(edits[0]["chat_id"], CHAT_ID);
    assert_eq!(edits[0]["message_id"], 7);
    assert_eq!(edits[1]["inline_message_id"], "AgAAAOEcAABzXwsRJ0Cs2A");

    let cases = [
        ("not modified", NOT_MODIFIED, true),
        ("gone", "Bad Request: message to edit not found", true),
        ("kicked", "Forbidden: bot was kicked from the supergroup chat", false),
    ];
    for (case, description, succeeds) in cases {
        let api = FakeApi::start(move |_| refusal(description)).await;
        let params = get_params_for_message_edit(&in_chat).expect("a message of a chat");
        let edited = edit_message_text_with_keyboard(&api.bot, params, "a page", None).await;
        assert_eq!(edited.is_ok(), succeeds, "{case}");
    }
}

/// The page is turned even when the query has grown too old to be answered.
#[tokio::test]
async fn a_page_is_turned_whether_the_press_can_be_answered_or_not() {
    let in_chat = query_under(Some(chat_message()), None);
    let params = get_params_for_message_edit(&in_chat).expect("a message of a chat");
    let api = FakeApi::start(|method| match method {
        "AnswerCallbackQuery" => refusal(STALE_QUERY),
        _ => json!({ "ok": true, "result": chat_message() }),
    }).await;
    answer_and_edit_page(&api.bot, &in_chat, &params, "page 2", InlineKeyboardMarkup::default())
        .await.expect("couldn't turn the page");
    let mut methods = api.methods();
    methods.sort();
    assert_eq!(methods, ["AnswerCallbackQuery", "EditMessageText"]);
}

/// Somebody else's button answers with an alert at once; its owner's answer is left to the handler.
#[tokio::test]
async fn only_the_owner_of_a_button_gets_its_answer() {
    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let query = query_under(Some(chat_message()), None);

    let owner = prepare_callback_answer_params(&api.bot, &query, UserId(OWNER_ID))
        .await.expect("couldn't answer the owner");
    assert!(matches!(owner, CallbackAnswerParams::Answer(_)));
    assert!(api.calls().is_empty(), "the owner's answer is left to the handler");

    let stranger = prepare_callback_answer_params(&api.bot, &query, UserId(OWNER_ID + 1))
        .await.expect("couldn't answer somebody else");
    assert!(matches!(stranger, CallbackAnswerParams::AnotherUser));
    let calls = api.calls();
    let [(_, body)] = calls.as_slice() else {
        panic!("one answer was expected: {:?}", api.methods())
    };
    assert_eq!(body["show_alert"], true);
    assert_eq!(body["text"], t!("inline.callback.errors.another_user", locale = "en").as_ref());
}

/// Only a button of another kind is left to the other branches; one of this kind that can't be read
/// is an error of its own.
#[test]
fn an_unreadable_button_isnt_taken_for_another_kind() {
    let pressed = |data: &str| MentionsCallbackData::from_press(build_callback_query(data.to_owned()));

    assert!(matches!(pressed("mentions:on"), Some(Ok(MentionsCallbackData::Set(true)))));
    assert!(matches!(pressed("mentions:oops"), Some(Err(InvalidCallbackData::InvalidFormat { .. }))));
    for other in ["loan:1:refused", "1:grow", "mentions_of:on", "no prefix"] {
        assert!(pressed(other).is_none(), "{other} was taken");
    }

    let without_data = CallbackQuery { data: None, ..build_callback_query(String::new()) };
    assert!(MentionsCallbackData::from_press(without_data).is_none());
}

/// A press by the owner on a button under `message`, or under the inline message `inline_message_id`.
fn query_under(message: Option<Value>, inline_message_id: Option<&str>) -> CallbackQuery {
    let mut query = build_callback_query("page:5:2".to_owned());
    query.from.id = UserId(OWNER_ID);
    query.from.language_code = Some("en".to_owned());
    query.message = message.map(|message| {
        let message = serde_json::from_value(message).expect("couldn't build the message");
        MaybeInaccessibleMessage::Regular(Box::new(message))
    });
    query.inline_message_id = inline_message_id.map(str::to_owned);
    query
}

fn chat_message() -> Value {
    json!({
        "message_id": 7, "date": 1675229140, "text": "a page",
        "chat": { "id": CHAT_ID, "type": "supergroup", "title": "chat" },
        "from": { "id": 6000000001_u64, "is_bot": true, "first_name": "bot" },
    })
}

fn refusal(description: &str) -> Value {
    let code = if description.starts_with("Forbidden") { 403 } else { 400 };
    json!({ "ok": false, "error_code": code, "description": description })
}
