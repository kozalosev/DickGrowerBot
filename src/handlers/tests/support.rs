use chrono::Utc;
use serde_json::{Value, json};
use teloxide::types::Update;
use crate::config::AppConfig;
use crate::fake_telegram::FakeApi;
use crate::repo::test::NAME;
use crate::test_bot::{self, Chat, TestBot};
use super::*;

const SUPPORT_CHAT: i64 = -1001234567890;
const BOT_ID: u64 = 777;
const USER_ID: i64 = 123;
const TICKET_ID: i32 = 10;

/// `/support` asks for the request, and asks again for anything but text. The request goes to the
/// support chat, and the next one within a minute is refused. A command in its place cancels it.
/// Without a support chat the command is refused.
#[tokio::test]
async fn a_request_goes_through_the_dialogue_to_the_support_chat() {
    let bot = TestBot::start(AppConfig {
        support_chat_id: Some(TelegramChatId::new(SUPPORT_CHAT)),
        ..AppConfig::default()
    }).await;

    let request = t!("commands.support.request", locale = "en").to_string();
    let answer = bot.send(test_bot::message(Chat::Private, "/support")).await;
    assert_eq!(test_bot::texts(&answer), std::slice::from_ref(&request));
    let answer = bot.send(sticker()).await;
    assert_eq!(test_bot::texts(&answer), [request]);
    let answer = bot.send(test_bot::message(Chat::Private, "it doesn't grow")).await;
    let [(_, relayed), (_, reply)] = answer.as_slice() else {
        panic!("not a relay and a reply: {answer:?}")
    };
    assert_eq!(relayed["chat_id"], SUPPORT_CHAT);
    assert!(relayed["text"].as_str().is_some_and(|text| text.contains("it doesn't grow")), "{relayed}");
    assert_eq!(reply["text"], t!("commands.support.sent", locale = "en").as_ref());

    let answer = bot.send(test_bot::message(Chat::Private, "/support it still doesn't")).await;
    assert_eq!(test_bot::texts(&answer), [t!("commands.support.too_often", locale = "en").to_string()]);

    bot.send(test_bot::message(Chat::Private, "/support")).await;
    let answer = bot.send(test_bot::message(Chat::Private, "/grow")).await;
    assert_eq!(test_bot::texts(&answer), [t!("commands.support.cancelled", locale = "en").to_string()]);

    let bot = TestBot::start(AppConfig::default()).await;
    let answer = bot.send(test_bot::message(Chat::Private, "/support")).await;
    assert_eq!(test_bot::texts(&answer), [t!("errors.feature_disabled", locale = "en").to_string()]);
}

/// The button under an answer asks for the user's reply, which goes to the support chat under the
/// ticket it answers.
#[tokio::test]
async fn a_reply_to_an_answer_goes_under_its_ticket() {
    let bot = TestBot::start(AppConfig {
        support_chat_id: Some(TelegramChatId::new(SUPPORT_CHAT)),
        ..AppConfig::default()
    }).await;

    let answer = bot.send(test_bot::press(Chat::Private, &format!("support:{TICKET_ID}"))).await;
    assert_eq!(test_bot::methods(&answer), ["AnswerCallbackQuery", "SendMessage"]);
    assert_eq!(test_bot::texts(&answer), [t!("commands.support.request", locale = "en").to_string()]);

    let answer = bot.send(test_bot::message(Chat::Private, "thanks, it grows now")).await;
    let [(_, relayed), (_, reply)] = answer.as_slice() else {
        panic!("not a relay and a reply: {answer:?}")
    };
    assert_eq!(relayed["chat_id"], SUPPORT_CHAT);
    assert_eq!(relayed["reply_parameters"]["message_id"], TICKET_ID);
    assert_eq!(reply["text"], t!("commands.support.sent", locale = "en").as_ref());
}

/// An answer to a ticket in the support chat is copied to its author, with a button to reply.
#[tokio::test]
async fn an_answer_in_the_support_chat_reaches_the_user() {
    let bot = TestBot::start(AppConfig {
        support_chat_id: Some(TelegramChatId::new(SUPPORT_CHAT)),
        ..AppConfig::default()
    }).await;
    let mut answer = reply_message();
    answer["date"] = json!(Utc::now().timestamp());
    answer["reply_to_message"]["from"]["id"] = json!(test_bot::BOT_ID);

    let calls = bot.send(test_bot::update(json!({ "message": answer }))).await;
    let [(_, copied)] = calls.as_slice() else {
        panic!("not a single copy: {calls:?}")
    };
    assert_eq!(test_bot::methods(&calls), ["CopyMessage"]);
    assert_eq!(copied["chat_id"], USER_ID);
    assert_eq!(copied["from_chat_id"], SUPPORT_CHAT);
    let button = &copied["reply_markup"]["inline_keyboard"][0][0];
    assert_eq!(button["callback_data"], format!("support:{TICKET_ID}"));
}

#[test]
fn routes_text_and_photo_replies_to_the_user() {
    let message = reply_message();
    let to = recipient_chat(message.clone(), Some(SUPPORT_CHAT));
    assert_eq!(to, Some(ChatId(USER_ID)));

    let mut mention = message.clone();
    mention["reply_to_message"]["entities"][0] = json!({
        "type": "text_mention", "offset": 3, "length": 4,
        "user": { "id": USER_ID, "is_bot": false, "first_name": "Name" }
    });
    let to = recipient_chat(mention, Some(SUPPORT_CHAT));
    assert_eq!(to, Some(ChatId(USER_ID)));

    let mut photo = message;
    photo.as_object_mut().unwrap().remove("text");
    photo["photo"] = json!([{
        "file_id": "photo", "file_unique_id": "unique", "width": 1, "height": 1
    }]);
    let to = recipient_chat(photo, Some(SUPPORT_CHAT));
    assert_eq!(to, Some(ChatId(USER_ID)));
}

#[test]
fn ignores_unrelated_or_untrusted_replies() {
    let message = reply_message();
    let to = recipient_chat(message.clone(), None);
    assert_eq!(to, None);
    let to = recipient_chat(message.clone(), Some(-1009876));
    assert_eq!(to, None);

    let mut unrelated = message.clone();
    unrelated.as_object_mut().unwrap().remove("reply_to_message");
    let to = recipient_chat(unrelated, Some(SUPPORT_CHAT));
    assert_eq!(to, None);

    let mut other_sender = message.clone();
    other_sender["reply_to_message"]["from"]["id"] = json!(999);
    let to = recipient_chat(other_sender, Some(SUPPORT_CHAT));
    assert_eq!(to, None);

    let mut forged_name = message;
    forged_name["reply_to_message"]["text"] = json!("🆘 Name\n999 · en\n\nQuestion");
    let to = recipient_chat(forged_name, Some(SUPPORT_CHAT));
    assert_eq!(to, Some(ChatId(USER_ID)));
}

#[test]
fn reads_the_ticket_and_the_language_of_its_author() {
    let mut message = reply_message();
    message["reply_to_message"]["text"] = json!("🆘 Name\n123 · ru\n\nQuestion");

    let recipient = recipient(message, Some(SUPPORT_CHAT))
        .expect("a recipient");
    assert_eq!(recipient.ticket, SupportTicket(MessageId(TICKET_ID)));
    assert_eq!(recipient.lang_code, LanguageCode::new("ru".to_owned()));
}

#[test]
fn falls_back_to_the_default_language_without_the_code_line() {
    let mut message = reply_message();
    message["reply_to_message"]["entities"].as_array_mut().unwrap().pop();

    let recipient = recipient(message, Some(SUPPORT_CHAT))
        .expect("a recipient");
    assert_eq!(recipient.lang_code, LanguageCode::default());
}

#[test]
fn a_ticket_survives_its_callback_data() {
    let ticket = SupportTicket(MessageId(TICKET_ID));
    let data = ticket.to_data_string();
    assert_eq!(data, "support:10");

    let parsed = SupportTicket::from_data_string(&data).ok();
    assert_eq!(parsed, Some(ticket));
    let parsed = SupportTicket::from_data_string("shrink:10").ok();
    assert_eq!(parsed, None);
}

#[test]
fn a_replying_dialogue_survives_the_store() {
    let state = SupportCommandState::Replying(SupportTicket(MessageId(TICKET_ID)));
    let stored = serde_json::to_string(&state)
        .expect("couldn't serialize the state");
    let restored: SupportCommandState = serde_json::from_str(&stored)
        .expect("couldn't deserialize the state");
    assert!(restored == state);
}

#[test]
fn finds_the_ticket_a_private_reply_answers() {
    struct TestCase {
        case: &'static str,
        change: fn(&mut Value),
        expected_result: Option<SupportTicket>,
    }

    impl TestCase {
        fn new(case: &'static str, change: fn(&mut Value), expected_result: SupportTicket) -> Self {
            TestCase { case, change, expected_result: Some(expected_result) }
        }

        fn with_none_result(case: &'static str, change: fn(&mut Value)) -> Self {
            TestCase { case, change, expected_result: None }
        }
    }

    let cases: [TestCase; 5] = [
        TestCase::new("an answer", |_| {}, SupportTicket(MessageId(TICKET_ID))),
        TestCase::with_none_result("a command", |msg| msg["text"] = json!("/help")),
        TestCase::with_none_result("in a group", |msg| {
            msg["chat"] = json!({ "id": SUPPORT_CHAT, "type": "supergroup", "title": "Support" });
        }),
        TestCase::with_none_result("no button", |msg| {
            msg["reply_to_message"].as_object_mut().unwrap().remove("reply_markup");
        }),
        TestCase::with_none_result("someone else's message", |msg| {
            msg["reply_to_message"]["from"]["id"] = json!(999);
        }),
    ];
    for TestCase { case, change, expected_result } in cases {
        let mut message = answer_reply_message();
        change(&mut message);
        let ticket = answered_ticket(message);
        assert_eq!(ticket, expected_result, "{case}");
    }
}

#[tokio::test]
async fn delivers_the_reply_with_a_button_to_answer_it() {
    let api = fake_api(true).await;
    let msg: Message = serde_json::from_value(reply_message()).unwrap();
    let recipient = recipient(reply_message(), Some(SUPPORT_CHAT))
        .expect("a recipient");

    support_reply_handler(api.bot.clone(), msg, recipient)
        .await.unwrap();

    let calls = api.calls();
    assert_eq!(calls.len(), 1);
    let (path, body) = &calls[0];
    assert_eq!(path, "/bot123:token/CopyMessage");
    let data = &body["reply_markup"]["inline_keyboard"][0][0]["callback_data"];
    assert_eq!(data, "support:10");
}

#[tokio::test]
async fn reports_a_copy_failure_in_the_support_chat() {
    let api = fake_api(false).await;
    let msg: Message = serde_json::from_value(reply_message()).unwrap();
    let recipient = recipient(reply_message(), Some(SUPPORT_CHAT))
        .expect("a recipient");

    support_reply_handler(api.bot.clone(), msg, recipient)
        .await.unwrap();

    assert_eq!(api.methods(), ["CopyMessage", "SendMessage"]);
}

#[tokio::test]
async fn a_group_the_bot_may_post_in_is_usable() {
    let api = chat_api(chat_answer(SUPPORT_CHAT, "supergroup"), member_answer("member")).await;
    let result = support_chat_usable(&api.bot, TelegramChatId::new(SUPPORT_CHAT), &me()).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(api.methods(), ["GetChat", "GetChatMember"]);
}

#[tokio::test]
async fn a_group_the_bot_is_muted_in_is_not() {
    let api = chat_api(chat_answer(SUPPORT_CHAT, "supergroup"), muted_answer()).await;

    let result = support_chat_usable(&api.bot, TelegramChatId::new(SUPPORT_CHAT), &me()).await;
    assert!(matches!(result, Err(Unusable::CannotPost)), "{result:?}");
}

#[tokio::test]
async fn an_unknown_chat_disables_support() {
    let not_found = json!({ "ok": false, "error_code": 400, "description": "Bad Request: chat not found" });
    let api = chat_api(not_found, member_answer("member")).await;

    let result = support_chat_usable(&api.bot, TelegramChatId::new(SUPPORT_CHAT), &me()).await;
    assert!(matches!(result, Err(Unusable::Unknown(_))), "{result:?}");
}

#[tokio::test]
async fn a_migrated_group_names_its_new_id() {
    let migrated = json!({
        "ok": false,
        "error_code": 400,
        "description": "Bad Request: group chat was upgraded to a supergroup chat",
        "parameters": { "migrate_to_chat_id": SUPPORT_CHAT }
    });
    let api = chat_api(migrated, member_answer("member")).await;

    let result = support_chat_usable(&api.bot, TelegramChatId::new(-4242), &me()).await;
    assert!(matches!(result, Err(Unusable::Migrated(ChatId(SUPPORT_CHAT)))), "{result:?}");
}

#[tokio::test]
async fn a_private_chat_needs_no_membership() {
    let api = chat_api(chat_answer(USER_ID, "private"), member_answer("left")).await;
    let result = support_chat_usable(&api.bot, TelegramChatId::new(USER_ID), &me()).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(api.methods(), ["GetChat"]);
}

/// The only test that reports to the gauge, since the tests share it and run in parallel.
#[tokio::test]
async fn the_check_reports_its_outcome() {
    let usable = chat_api(chat_answer(SUPPORT_CHAT, "supergroup"), member_answer("member")).await;
    let chat = check(&usable, SUPPORT_CHAT).await;
    assert_eq!(chat, Some(TelegramChatId::new(SUPPORT_CHAT)));
    assert_verification(0);

    let unusable = chat_api(chat_answer(SUPPORT_CHAT, "supergroup"), muted_answer()).await;
    let chat = check(&unusable, SUPPORT_CHAT).await;
    assert_eq!(chat, None);
    assert_verification(1);
}

#[tokio::test]
async fn an_unset_chat_asks_nothing() {
    let api = chat_api(chat_answer(SUPPORT_CHAT, "supergroup"), member_answer("member")).await;
    let chat = check_support_chat(&api.bot, None, &me()).await;
    assert_eq!(chat, None);
    assert!(api.methods().is_empty());
}

/// A request goes to the support chat with its author's name and text escaped, as a reply to the
/// ticket it follows up; the same author is turned away for a minute after, anybody else is not.
#[tokio::test]
async fn a_request_reaches_the_support_chat_at_most_once_a_minute_unless_disabled() {
    let api = fake_api(true).await;
    let support = SupportService::new(Some(TelegramChatId::new(SUPPORT_CHAT)));
    let lang_code = LanguageCode::new("uk".to_owned());
    let bob = author(USER_ID, "<b>Bob</b>");
    let ticket = Some(SupportTicket(MessageId(TICKET_ID)));

    let relayed = support.relay(&api.bot, &bob, &lang_code, "a <script>", ticket)
        .await.expect("couldn't relay the request");
    assert_eq!(relayed, Relayed::Sent);
    let calls = api.calls();
    let [(_, body)] = calls.as_slice() else {
        panic!("one request was expected: {:?}", api.methods())
    };
    assert_eq!(body["chat_id"], SUPPORT_CHAT);
    assert_eq!(body["reply_parameters"]["message_id"], TICKET_ID);
    let name = "\u{200e}&lt;b&gt;Bob&lt;/b&gt;\u{200e}";
    let header = format!("🆘 <a href=\"tg://user?id={USER_ID}\">{name}</a>\n<code>{USER_ID}</code> · uk");
    let expected = format!("{header}\n\na &lt;script&gt;");
    assert_eq!(body["text"], expected);

    let again = support.relay(&api.bot, &bob, &lang_code, "again", None)
        .await.expect("couldn't relay the request");
    assert_eq!(again, Relayed::TooOften);
    let another = support.relay(&api.bot, &author(USER_ID + 1, "Carol"), &lang_code, "hi", None)
        .await.expect("couldn't relay the request");
    assert_eq!(another, Relayed::Sent);
    assert_eq!(api.methods(), ["SendMessage", "SendMessage"]);

    let disabled = SupportService::new(None)
        .relay(&api.bot, &bob, &lang_code, "hi", None)
        .await.expect("couldn't relay the request");
    assert_eq!(disabled, Relayed::Disabled);
    assert_eq!(api.methods().len(), 2, "nothing is sent while support is off");
}

/// A sticker from the player in the private chat: a message with no text.
fn sticker() -> Update {
    let mut message = test_bot::message_json(Chat::Private, "", Utc::now(), NAME);
    message.as_object_mut().expect("a message is an object").remove("text");
    message["sticker"] = json!({
        "file_id": "sticker", "file_unique_id": "sticker", "type": "regular",
        "width": 512, "height": 512, "is_animated": false, "is_video": false,
    });
    test_bot::update(json!({ "message": message }))
}

fn reply_message() -> Value {
    json!({
        "message_id": 20,
        "date": 0,
        "chat": { "id": SUPPORT_CHAT, "type": "supergroup", "title": "Support" },
        "from": { "id": 456, "is_bot": false, "first_name": "Helper" },
        "text": "Answer",
        "reply_to_message": {
            "message_id": TICKET_ID,
            "date": 0,
            "chat": { "id": SUPPORT_CHAT, "type": "supergroup", "title": "Support" },
            "from": { "id": BOT_ID, "is_bot": true, "first_name": "Bot" },
            "text": "🆘 Name\n123 · en\n\nQuestion",
            "entities": [
                { "type": "text_link", "offset": 3, "length": 4, "url": "tg://user?id=123" },
                { "type": "code", "offset": 8, "length": 3 }
            ]
        }
    })
}

fn answer_reply_message() -> Value {
    let private = json!({ "id": USER_ID, "type": "private", "first_name": "Name" });
    json!({
        "message_id": 31,
        "date": 0,
        "chat": private,
        "from": { "id": USER_ID, "is_bot": false, "first_name": "Name" },
        "text": "Thanks, but it still doesn't work",
        "reply_to_message": {
            "message_id": 30,
            "date": 0,
            "chat": private,
            "from": { "id": BOT_ID, "is_bot": true, "first_name": "Bot" },
            "text": "Answer",
            "reply_markup": {
                "inline_keyboard": [[{ "text": "↩️ Reply", "callback_data": "support:10" }]]
            }
        }
    })
}

fn recipient(message: Value, support_chat: Option<i64>) -> Option<SupportRecipient> {
    let msg: Message = serde_json::from_value(message).expect("valid Telegram message");
    SupportService::new(support_chat.map(TelegramChatId::new))
        .extract_reply_recipient(&msg, TelegramUserId(BOT_ID))
}

fn recipient_chat(message: Value, support_chat: Option<i64>) -> Option<ChatId> {
    recipient(message, support_chat)
        .map(|recipient| recipient.chat_id)
}

fn answered_ticket(message: Value) -> Option<SupportTicket> {
    let msg: Message = serde_json::from_value(message).expect("valid Telegram message");
    let me: Me = serde_json::from_value(json!({
        "id": BOT_ID, "is_bot": true, "first_name": "Bot", "username": "bot",
        "can_join_groups": true, "can_read_all_group_messages": false,
        "supports_inline_queries": true, "can_connect_to_business_account": false,
        "has_main_web_app": false
    })).expect("valid Me");
    support_answered_ticket(msg, me)
}

/// A Bot API that answers `CopyMessage` with success or a refusal.
async fn fake_api(copy_succeeds: bool) -> FakeApi {
    FakeApi::start(move |method| match method {
        "CopyMessage" if !copy_succeeds => json!({
            "ok": false,
            "error_code": 403,
            "description": "Forbidden: bot was blocked by the user"
        }),
        "CopyMessage" => json!({ "ok": true, "result": { "message_id": 30 } }),
        _ => json!({
            "ok": true,
            "result": {
                "message_id": 21,
                "date": 0,
                "chat": { "id": SUPPORT_CHAT, "type": "supergroup", "title": "Support" },
                "text": "Delivery failed"
            }
        }),
    }).await
}

async fn check(api: &FakeApi, chat_id: i64) -> Option<TelegramChatId> {
    check_support_chat(&api.bot, Some(TelegramChatId::new(chat_id)), &me()).await
}

fn assert_verification(expected: i64) {
    let series = format!("startup_verification_error{{kind=\"support_chat_unusable\"}} {expected}");
    let rendered = metrics::render_metrics();
    assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
}

async fn chat_api(get_chat: Value, get_chat_member: Value) -> FakeApi {
    FakeApi::start(move |method| match method {
        "GetChat" => get_chat.clone(),
        "GetChatMember" => get_chat_member.clone(),
        _ => json!({ "ok": false, "error_code": 400, "description": "Bad Request: unexpected" }),
    }).await
}

fn chat_answer(id: i64, kind: &str) -> Value {
    let mut chat = json!({
        "id": id,
        "type": kind,
        "max_reaction_count": 11,
        "accepted_gift_types": {
            "unlimited_gifts": false, "limited_gifts": false,
            "unique_gifts": false, "premium_subscription": false
        }
    });
    if kind == "private" {
        chat["first_name"] = json!("Name");
    } else {
        chat["title"] = json!("Support");
    }
    json!({ "ok": true, "result": chat })
}

fn member_answer(status: &str) -> Value {
    json!({
        "ok": true,
        "result": {
            "status": status,
            "user": { "id": BOT_ID, "is_bot": true, "first_name": "Bot" }
        }
    })
}

fn muted_answer() -> Value {
    json!({
        "ok": true,
        "result": {
            "status": "restricted",
            "user": { "id": BOT_ID, "is_bot": true, "first_name": "Bot" },
            "until_date": 0,
            "is_member": true,
            "can_send_messages": false,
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
            "can_manage_topics": false
        }
    })
}

fn me() -> Me {
    serde_json::from_value(json!({
        "id": BOT_ID, "is_bot": true, "first_name": "Bot", "username": "TestBot",
        "can_join_groups": true, "can_read_all_group_messages": false,
        "supports_inline_queries": true, "can_connect_to_business_account": false,
        "has_main_web_app": false
    })).expect("couldn't build the bot's own user")
}

fn author(id: i64, name: &str) -> TelegramUser {
    serde_json::from_value(json!({ "id": id, "is_bot": false, "first_name": name }))
        .expect("couldn't build the author")
}
