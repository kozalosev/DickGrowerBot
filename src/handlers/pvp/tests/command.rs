use domain_types::literal;
use rust_i18n::t;
use serde_json::{json, Value};
use sqlx::{Pool, Postgres};
use teloxide::types::{InlineKeyboardButtonKind, Message};
use teloxide::utils::command::BotCommands;
use crate::config::BattlesFeatureToggles;
use crate::domain::primitives::{Bet, DisplayName, LanguageCode, Percentage, UserId, Username};
use crate::fake_telegram::FakeApi;
use crate::handlers::HandlerImplResult;
use crate::repo::test::{create_user_and_dick_2, fresh_db, repos, seed_two_players, set_length};
use crate::repo::test::{telegram_user, user_id, CHAT_ID, CHAT_ID_KIND, NAME, OPPONENT_NAME, OPPONENT_UID, UID, USER_ID};
use super::super::battle::BattleParams;
use super::super::shared::UserInfo;
use super::{prepare_challenge, pvp_impl_start, BattleArgs, BattleCommands, ChallengeError};
use super::{OpponentRefusal, Stake, StakeOutOfRange};

const DEFAULT_BET: Bet = Bet::new(10);

#[test]
fn a_bet_and_an_opponent_come_in_either_order() {
    let cases = [
        ("", None, false),
        ("100", Some(100), false),
        (" 100 ", Some(100), false),
        ("@some_player", None, true),
        ("100 @some_player", Some(100), true),
        ("@some_player 100", Some(100), true),
        ("  Leonid Kozarin   100 ", Some(100), true),
        ("100 Leonid Kozarin", Some(100), true),
        ("abc", None, true),
        ("10 cm", Some(10), false),
        ("10cm", Some(10), false),
        ("10 سانتی\u{200c}متر", Some(10), false),
        ("10 سانت @some_player", Some(10), true),
        ("10厘米", Some(10), false),
        ("@some_player 10 公分", Some(10), true),
        ("10 см", Some(10), false),
        ("10СМ @some_player", Some(10), true),
        ("10 cm @some_player", Some(10), true),
        ("@some_player 10 см", Some(10), true),
        ("cm", None, true),
        ("@some_player cm", None, true),
    ];
    for (args, bet, has_other_text) in cases {
        let parsed = parse(args);
        assert_eq!(parsed.stake, bet.map(|bet| Ok(Stake::Length(Bet::new(bet)))), "{args:?}");
        assert_eq!(parsed.has_other_text, has_other_text, "{args:?}");
    }
}

#[test]
fn a_bet_takes_any_integer_from_zero_to_the_maximum() {
    let cases = [
        ("0", 0),
        ("+5", 5),
        ("007", 7),
        ("۱۰۹", 109),
        ("٥٠", 50),
        ("１０", 10),
        ("۱۰ سانت", 10),
        ("4294967295", u32::MAX),
    ];
    for (args, bet) in cases {
        assert_eq!(parse(args).stake, Some(Ok(Stake::Length(Bet::new(bet)))), "{args:?}");
    }
}

#[test]
fn an_integer_out_of_range_is_a_bet_refused_and_not_a_name() {
    let cases = [
        "4294967296",
        "-5",
        "-0000000000000000000000000000000000000000001",
        "99999999999999999999999999999999999999999999999999",
        "@some_player 4294967296",
        "-1 @some_player",
        "-5 cm",
    ];
    for args in cases {
        let parsed = parse(args);
        assert_eq!(parsed.stake, Some(Err(StakeOutOfRange::Length)), "{args:?}");
        assert_eq!(parsed.has_other_text, args.contains('@'), "{args:?}");
    }
}

#[test]
fn a_percentage_is_a_share_with_an_opponent_or_without() {
    let share = |value| Ok(Stake::Share(Percentage::new(value).expect("not a percentage")));
    let cases = [
        ("0%", share(0), false),
        ("10%", share(10), false),
        ("10％", share(10), false),
        ("۱۰٪", share(10), false),
        ("１０％", share(10), false),
        ("100% @some_player", share(100), true),
        ("@some_player 10%", share(10), true),
        ("10 %", share(10), false),
        ("@some_player 10 %", share(10), true),
        ("101%", Err(StakeOutOfRange::Share), false),
        ("-5% @some_player", Err(StakeOutOfRange::Share), true),
        ("99999999999999999999999999999999999999999999999999%", Err(StakeOutOfRange::Share), false),
    ];
    for (args, stake, has_other_text) in cases {
        let parsed = parse(args);
        assert_eq!(parsed.stake, Some(stake), "{args:?}");
        assert_eq!(parsed.has_other_text, has_other_text, "{args:?}");
    }
}

#[test]
fn a_word_that_is_no_integer_stays_text() {
    for args in ["1e3", "1.5", "5km", "2.5%", "%"] {
        let parsed = parse(args);
        assert_eq!(parsed.stake, None, "{args:?}");
        assert!(parsed.has_other_text, "{args:?}");
    }
}

/// Every refusal has a text in every language, with its values filled in.
#[test]
fn every_refusal_is_told_with_its_values() {
    for locale in rust_i18n::available_locales!() {
        let refusals = [
            (OpponentRefusal::NoBet, None),
            (OpponentRefusal::BetOutOfRange, Some("4294967295")),
            (OpponentRefusal::ShareOutOfRange, Some("100%")),
            (OpponentRefusal::Unnamed, None),
            (OpponentRefusal::Invalid, None),
            (OpponentRefusal::SamePerson, None),
            (OpponentRefusal::Unknown(literal!(Username = "some_player")), Some("some_player")),
        ];
        for (refusal, value) in refusals {
            let case = format!("{refusal:?} in {locale}");
            let HandlerImplResult::OnlyText(text) = refusal.answer(&LanguageCode::new(locale.to_string())) else {
                panic!("a refusal has no keyboard")
            };
            assert!(!text.starts_with("commands.") && !text.contains("%{"), "{case}: {text}");
            if let Some(value) = value {
                assert!(text.contains(value), "{case}: {text}");
            }
        }
    }
}

#[test]
fn a_battle_command_parses_without_arguments_too() {
    let cmd = BattleCommands::parse("/pvp", "DickGrowerBot")
        .expect("a bare /pvp must parse");
    assert_eq!(cmd.args(), BattleArgs::default());

    let cmd = BattleCommands::parse("/fight@DickGrowerBot @some_player 5", "DickGrowerBot")
        .expect("an alias with both arguments must parse");
    let args = cmd.args();
    assert_eq!(args.stake, Some(Ok(Stake::Length(Bet::new(5)))));
    assert!(args.has_other_text);
}

/// A text mention and a reply carry the user itself, so Telegram is not asked about them. The
/// opening message of a forum topic is no reply.
#[tokio::test]
async fn an_opponent_comes_from_a_text_mention_or_a_reply() {
    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let db = fresh_db().await;
    let carol = || Some(reply_from(user(778, "Carol")));
    let bob = json!([text_mention(8, 3, 777)]);
    let cases = [
        ("text mention", message("/pvp 20 Bob", bob, None), Ok((Bet::new(20), Some(user_id(777))))),
        ("reply", message("/pvp 20", json!([]), carol()), Ok((Bet::new(20), Some(user_id(778))))),
        ("reply without a bet", message("/pvp", json!([]), carol()), Ok((DEFAULT_BET, Some(user_id(778))))),
        ("forum topic", message("/pvp 20", json!([]), Some(topic_opening())), Ok((Bet::new(20), None))),
    ];
    for (case, msg, expected) in cases {
        assert_eq!(challenge(&api, &db, &msg).await, expected, "{case}");
    }
    assert!(api.methods().is_empty(), "{:?}", api.methods());
}

/// The bot knows a username only from the last time it saw its holder, so Telegram is asked
/// whether the member still holds it.
#[tokio::test]
async fn a_username_names_a_player_only_while_telegram_confirms_it() {
    use OpponentRefusal::*;

    let db = fresh_db().await;
    create_user_and_dick_2(&db, &CHAT_ID_KIND.into(), OPPONENT_NAME).await;
    repos(&db).users.create_or_update(user_id(OPPONENT_UID), OPPONENT_NAME, Some(&literal!(Username = "some_player")))
        .await.expect("couldn't give the opponent a username");
    let user_not_found = json!({ "ok": false, "error_code": 400, "description": "Bad Request: user not found" });
    let unknown = || Err(Unknown(literal!(Username = "some_player")));
    let cases = [
        ("confirmed", member("member", "Some_Player"), Ok((DEFAULT_BET, Some(user_id(OPPONENT_UID))))),
        ("renamed", member("member", "another_player"), unknown()),
        ("gone", member("left", "some_player"), unknown()),
        ("unknown to Telegram", user_not_found, unknown()),
    ];
    for (case, answer, expected) in cases {
        let api = FakeApi::start(move |_| answer.clone()).await;
        let msg = message("/pvp @some_player", json!([mention(5, 12)]), None);
        assert_eq!(challenge(&api, &db, &msg).await, expected, "{case}");
        assert_eq!(api.methods(), ["GetChatMember"], "{case}");
    }

    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let msg = message("/pvp @nobody_here", json!([mention(5, 12)]), None);
    assert_eq!(challenge(&api, &db, &msg).await, Err(Unknown(literal!(Username = "nobody_here"))));
    assert!(api.methods().is_empty(), "a username nobody in the chat holds needs no request");
}

#[tokio::test]
async fn who_cannot_be_challenged_is_refused() {
    use OpponentRefusal::*;

    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let db = fresh_db().await;
    let bot = json!({ "id": 779, "is_bot": true, "first_name": "Some bot" });
    let channel_post = json!({
        "message_id": 4, "date": 1675229100, "chat": chat(),
        "from": { "id": 136817688, "is_bot": true, "first_name": "Channel" },
        "sender_chat": { "id": -1001234567890_i64, "type": "channel", "title": "channel" },
        "text": "a post",
    });
    let cases = [
        ("nothing", message("/pvp", json!([]), None), NoBet),
        ("a name of nobody", message("/pvp 20 Bob", json!([]), None), Unnamed),
        ("a bot", message("/pvp 20", json!([]), Some(reply_from(bot))), Invalid),
        ("a channel", message("/pvp 20", json!([]), Some(channel_post)), Invalid),
        ("oneself", message("/pvp 20", json!([]), Some(reply_from(user(UID, NAME)))), SamePerson),
        ("a share out of range", message("/pvp 101%", json!([]), None), ShareOutOfRange),
        ("a bet out of range", message("/pvp -5 @some_player", json!([mention(8, 12)]), None), BetOutOfRange),
    ];
    for (case, msg, refusal) in cases {
        assert_eq!(challenge(&api, &db, &msg).await, Err(refusal), "{case}");
    }
    assert!(api.methods().is_empty(), "{:?}", api.methods());
}

/// The share is taken of the initiator's length, whatever the opponent has.
#[tokio::test]
async fn a_share_is_counted_from_the_initiators_length() {
    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let db = fresh_db().await;
    seed_two_players(&db, 0, 1000).await;
    let cases = [
        (200, "/pvp 10%", 20),
        (200, "/pvp 100%", 200),
        (200, "/pvp 0%", 0),
        (5, "/pvp 10%", 1),
        (0, "/pvp 10%", 0),
        (201, "/pvp 10%", 21),
        (-50, "/pvp 10%", 0),
        (i64::from(u32::MAX) * 2, "/pvp 100%", u32::MAX),
    ];
    for (length, text, bet) in cases {
        set_length(&db, UID, CHAT_ID, length).await;
        let reply = Some(reply_from(user(OPPONENT_UID, OPPONENT_NAME)));
        let challenge = challenge(&api, &db, &message(text, json!([]), reply)).await;
        assert_eq!(challenge, Ok((Bet::new(bet), Some(user_id(OPPONENT_UID)))), "{text} of {length}");
    }
}

#[tokio::test]
async fn a_challenge_is_posted_only_when_both_can_pay_the_bet() {
    let db = fresh_db().await;
    seed_two_players(&db, 10, 100).await;
    let checking = BattlesFeatureToggles { check_acceptor_length: true, ..Default::default() };

    let answer = start(&db, checking).await;
    assert_eq!(answer.text(), t!("commands.pvp.errors.not_enough.initiator", locale = "en"));

    set_length(&db, UID, CHAT_ID, 100).await;
    set_length(&db, OPPONENT_UID, CHAT_ID, 10).await;
    let answer = start(&db, checking).await;
    assert_eq!(answer.text(), t!("commands.pvp.errors.not_enough.opponent", locale = "en"));

    let answer = start(&db, Default::default()).await;
    let start_text = t!("commands.pvp.results.start_targeted", locale = "en",
        name = DisplayName::new(NAME.to_owned()).escaped(), opponent = opponent().mention(), bet = 50);
    assert_eq!(answer.text(), start_text);
    let accept = format!("pvp:{UID}:50:{}:{OPPONENT_UID}", timestamp_of(&answer));
    let refuse = format!("{accept}:x");
    assert_eq!(buttons_data(&answer), [accept, refuse]);
}

fn parse(args: &str) -> BattleArgs {
    args.parse().expect("the arguments are never refused")
}

/// What `/pvp` makes of the message: the bet and the opponent's id, or the refusal.
async fn challenge(
    api: &FakeApi,
    db: &Pool<Postgres>,
    msg: &Message,
) -> Result<(Bet, Option<UserId>), OpponentRefusal> {
    let text = msg.text().expect("the message has a text");
    let args = BattleCommands::parse(text, "DickGrowerBot")
        .expect("couldn't parse the command")
        .args();
    let initiator = telegram_user(USER_ID, NAME);
    match prepare_challenge(&api.bot, &repos(db), msg, &initiator, &args, DEFAULT_BET).await {
        Ok((bet, opponent)) => Ok((bet, opponent.map(|opponent| opponent.uid))),
        Err(ChallengeError::Refused(refusal)) => Err(refusal),
        Err(ChallengeError::Failed(e)) => panic!("the challenge failed: {e:#}"),
    }
}

async fn start(db: &Pool<Postgres>, features: BattlesFeatureToggles) -> HandlerImplResult<super::BattleCallbackData> {
    let params = BattleParams {
        repos: repos(db),
        features,
        chat_id: CHAT_ID_KIND.into(),
        lang_code: LanguageCode::default(),
    };
    let initiator = UserInfo { uid: USER_ID, name: DisplayName::new(NAME.to_owned()) };
    pvp_impl_start(params, initiator, Bet::new(50), Some(opponent()))
        .await.expect("couldn't start the challenge")
}

fn opponent() -> UserInfo {
    UserInfo { uid: user_id(OPPONENT_UID), name: DisplayName::new(OPPONENT_NAME.to_owned()) }
}

fn buttons_data(answer: &HandlerImplResult<super::BattleCallbackData>) -> Vec<String> {
    let keyboard = answer.keyboard().expect("the challenge has buttons");
    keyboard.inline_keyboard.iter()
        .flatten()
        .map(|button| match &button.kind {
            InlineKeyboardButtonKind::CallbackData(data) => data.clone(),
            kind => panic!("not a callback button: {kind:?}"),
        })
        .collect()
}

/// The part of the button that changes with the time it was made.
fn timestamp_of(answer: &HandlerImplResult<super::BattleCallbackData>) -> String {
    buttons_data(answer)[0].split(':').nth(3).expect("the button has a timestamp").to_owned()
}

/// A message in the test chat from the test user. Built from JSON because a `Message` has far
/// more fields than a test wants to name.
fn message(text: &str, entities: Value, reply_to_message: Option<Value>) -> Message {
    let mut msg = json!({
        "message_id": 5,
        "date": 1675229140,
        "chat": chat(),
        "from": user(UID, NAME),
        "text": text,
        "entities": entities,
    });
    if let Some(reply) = reply_to_message {
        msg["reply_to_message"] = reply;
    }
    serde_json::from_value(msg).expect("couldn't build the message")
}

fn chat() -> Value {
    json!({ "id": CHAT_ID, "type": "group", "title": "chat" })
}

fn user(id: i64, first_name: &str) -> Value {
    json!({ "id": id, "is_bot": false, "first_name": first_name })
}

fn reply_from(from: Value) -> Value {
    json!({ "message_id": 4, "date": 1675229100, "chat": chat(), "from": from, "text": "hi" })
}

fn topic_opening() -> Value {
    json!({
        "message_id": 1, "date": 1675229000, "chat": chat(), "from": user(778, "Carol"),
        "forum_topic_created": { "name": "games", "icon_color": 7322096 },
    })
}

fn mention(offset: usize, length: usize) -> Value {
    json!({ "type": "mention", "offset": offset, "length": length })
}

fn text_mention(offset: usize, length: usize, uid: i64) -> Value {
    json!({ "type": "text_mention", "offset": offset, "length": length, "user": user(uid, "Bob") })
}

/// The answer to `getChatMember` for the opponent.
fn member(status: &str, username: &str) -> Value {
    json!({
        "ok": true,
        "result": {
            "status": status,
            "user": { "id": OPPONENT_UID, "is_bot": false, "first_name": OPPONENT_NAME, "username": username },
        },
    })
}
