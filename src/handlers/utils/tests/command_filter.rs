use serde_json::{json, Value};
use teloxide::dispatching::UpdateFilterExt;
use teloxide::dptree;
use teloxide::macros::BotCommands;
use teloxide::types::{Me, Update, UpdateKind};
use domain_types::literal;
use crate::domain::objects::BotNames;
use crate::domain::primitives::Username;
use crate::fake_telegram::FakeApi;
use super::{fetch_bot_names, BotCommandFilterExt};

#[derive(BotCommands, Clone, Debug, PartialEq)]
#[command(rename_rule = "lowercase")]
enum Command {
    Grow,
}

/// A command is read from a caption too, and one addressed to another bot is left alone.
#[tokio::test]
async fn a_command_to_any_of_our_names_is_read_from_the_text_or_the_caption() {
    let names = BotNames::new(literal!(Username = "DickGrowerBot"), [literal!(Username = "DickGrowerGame")]);
    let cases = [
        (json!({ "text": "/grow@DickGrowerBot" }), Some(Command::Grow)),
        (json!({ "text": "/grow@DickGrowerGame" }), Some(Command::Grow)),
        (json!({ "caption": "/grow", "photo": [] }), Some(Command::Grow)),
        (json!({ "text": "/grow@SomeOtherBot" }), None),
        (json!({ "text": "grow" }), None),
    ];
    for (content, expected) in cases {
        let handler = Update::filter_message()
            .filter_bot_command::<Command>()
            .endpoint(|command: Command| async move { command });
        let outcome = handler.dispatch(dptree::deps![update(&content), names.clone()]).await;
        assert_eq!(outcome.break_value(), expected, "{content}");
    }
}

/// The bot answers to every valid username `getChat` lists, and to `getMe`'s alone when it can't
/// learn the others.
#[tokio::test]
async fn the_bot_answers_to_its_other_usernames_unless_telegram_cant_tell() {
    let api = FakeApi::start(|_| json!({ "ok": true, "result": {
        "id": 1, "type": "private", "first_name": "Bot",
        "active_usernames": ["DickGrowerBot", "DickGrowerGame", "ab"],
        "max_reaction_count": 11,
        "accepted_gift_types": {
            "unlimited_gifts": false, "limited_gifts": false,
            "unique_gifts": false, "premium_subscription": false
        }
    }})).await;
    let names = fetch_bot_names(&api.bot, &me()).await;
    let expected = BotNames::new(literal!(Username = "DickGrowerBot"), [literal!(Username = "DickGrowerGame")]);
    assert_eq!(names, expected);

    let api = FakeApi::start(|_| json!({ "ok": false, "error_code": 400, "description": "Bad Request: chat not found" }))
        .await;
    let names = fetch_bot_names(&api.bot, &me()).await;
    assert_eq!(names, BotNames::new(literal!(Username = "DickGrowerBot"), []));
}

/// A message in a group with the given content.
fn update(content: &Value) -> Update {
    let mut message = json!({
        "message_id": 1,
        "date": 0,
        "chat": { "id": -1001234567890_i64, "type": "supergroup", "title": "Test", "is_forum": false },
        "from": { "id": 42, "is_bot": false, "first_name": "Tester" },
    });
    message.as_object_mut()
        .expect("the message is an object")
        .extend(content.as_object().expect("the content is an object").clone());
    // From text: read from a `Value`, an update takes nothing and comes out as `UpdateKind::Error`.
    let json = json!({ "update_id": 1, "message": message }).to_string();
    let update: Update = serde_json::from_str(&json).expect("couldn't build the update");
    assert!(matches!(update.kind, UpdateKind::Message(_)), "{:?}", update.kind);
    update
}

fn me() -> Me {
    serde_json::from_value(json!({
        "id": 1, "is_bot": true, "first_name": "Bot", "username": "DickGrowerBot",
        "can_join_groups": true, "can_read_all_group_messages": false,
        "supports_inline_queries": true, "can_connect_to_business_account": false,
        "has_main_web_app": false
    })).expect("couldn't build the bot's own user")
}
