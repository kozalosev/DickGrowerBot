use serde_json::{json, Value};
use teloxide::types::{CallbackQueryId, ChatId, MessageId};
use crate::domain::primitives::UserId;
use crate::fake_telegram::FakeApi;
use crate::handlers::utils::callbacks::{build_callback_query, EditMessageReqParamsKind};
use crate::repo::test::{ban, create_user, fresh_db, NAME, USER_ID};
use super::*;

const SUPERGROUP_ID: i64 = -1001100294568;

/// In a group, an answer replies to the command it answers, so it is clear whose it is; in private
/// there is nobody else to answer.
#[tokio::test]
async fn an_answer_replies_to_its_command_only_in_a_group() {
    let api = FakeApi::start(|_| json!({ "ok": true, "result": sent() })).await;
    for (case, chat, replies) in [
        ("a supergroup", json!({ "id": SUPERGROUP_ID, "type": "supergroup", "title": "chat" }), true),
        ("a group", json!({ "id": -67890, "type": "group", "title": "chat" }), true),
        ("a private chat", json!({ "id": 12345, "type": "private", "first_name": "tester" }), false),
    ] {
        let before = api.calls().len();
        let command: Message = serde_json::from_value(json!({
            "message_id": 4, "date": 1675229100, "chat": chat, "text": "/grow",
            "from": { "id": 12345, "is_bot": false, "first_name": "tester" },
        })).expect("couldn't build the command");
        reply_html(&api.bot, &command, "an answer")
            .await.expect("couldn't answer");
        let calls = api.calls();
        let body = &calls[before].1;
        assert_eq!(body["parse_mode"], "HTML", "{case}");
        assert_eq!(body["reply_parameters"]["message_id"].as_i64() == Some(4), replies, "{case}");
    }
}

/// A refused press is told in an alert; a button of a feature switched off since also loses its
/// keyboard, which would only lead to the same alert again.
#[tokio::test]
async fn a_refused_press_is_told_in_an_alert() {
    let api = FakeApi::start(|method| match method {
        "AnswerCallbackQuery" => json!({ "ok": true, "result": true }),
        _ => json!({ "ok": true, "result": sent() }),
    }).await;
    let mut query = build_callback_query("pvp:1:10".to_owned());
    query.id = CallbackQueryId("7".to_owned());

    send_error_callback_answer(api.bot.clone(), query.clone(), "commands.pvp.errors.same_person")
        .await.expect("couldn't answer the press");
    let english = LanguageCode::default();
    let params = EditMessageReqParamsKind::Chat(ChatId(SUPERGROUP_ID), MessageId(5));
    answer_callback_feature_disabled(api.bot.clone(), &query, params, english)
        .await.expect("couldn't answer the press");

    assert_eq!(api.methods(), ["AnswerCallbackQuery", "AnswerCallbackQuery", "EditMessageReplyMarkup"]);
    let calls = api.calls();
    let alerts: Vec<&Value> = calls.iter()
        .filter(|(path, _)| path.ends_with("AnswerCallbackQuery"))
        .map(|(_, body)| body)
        .collect();
    assert_eq!(alerts[0]["text"], t!("commands.pvp.errors.same_person", locale = "en").as_ref());
    assert_eq!(alerts[1]["text"], t!("errors.feature_disabled", locale = "en").as_ref());
    assert!(alerts.iter().all(|alert| alert["show_alert"] == true));
    let edit = &calls[2].1;
    assert_eq!(edit["message_id"], 5);
    assert!(edit["reply_markup"].is_null(), "the keyboard is taken off");

    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let params = EditMessageReqParamsKind::Inline {
        chat_instance: "1".to_owned(),
        inline_message_id: "AQID".to_owned(),
    };
    answer_callback_feature_disabled(api.bot.clone(), &query, params, LanguageCode::default())
        .await.expect("couldn't answer the press");
    let edit = api.body_of("EditMessageReplyMarkup").expect("the inline keyboard wasn't taken off");
    assert_eq!(edit["inline_message_id"], "AQID");
    assert!(edit["reply_markup"].is_null(), "the inline keyboard is taken off");
}

/// The database refuses a banned user's row with the date the ban ends, which is what the user is
/// told; any other failure is no ban.
#[tokio::test]
async fn a_refusal_of_a_banned_user_carries_the_end_of_the_ban() {
    let db = fresh_db().await;
    create_user(&db).await;
    ban(&db, 7).await;

    let refusal = repo::Users::new(db.clone())
        .create_or_update(USER_ID, &format!("{NAME} renamed"), None)
        .await.expect_err("a banned user's row must be refused");
    let until = banned_until_of(&refusal).expect("the refusal must carry the end of the ban");
    let stored = sqlx::query_scalar!("SELECT banned_until FROM Users WHERE uid = $1", USER_ID as UserId)
        .fetch_one(&db).await.expect("couldn't read the ban")
        .expect("the user is banned");
    assert_eq!(until, stored.format(BAN_DATE_FORMAT).to_string());

    assert_eq!(banned_until_of(&anyhow::anyhow!("something else")), None);
}

fn sent() -> Value {
    json!({
        "message_id": 5, "date": 1675229140, "text": "an answer",
        "chat": { "id": SUPERGROUP_ID, "type": "supergroup", "title": "chat" },
    })
}
