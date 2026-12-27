use chrono::Utc;
use serde_json::{json, Value};
use sqlx::{Pool, Postgres};
use teloxide::types::Update;
use crate::config::AppConfig;
use crate::domain::primitives::UserId as DomainUserId;
use crate::domain::primitives::chat::ChatIdKind;
use crate::fake_telegram::{administrator, FakeApi};
use crate::repo::test::{fresh_db, increment_of, repos, NAME};
use crate::test_bot::{self, Chat, TestBot};
use super::*;

const SUPERGROUP_ID: i64 = test_bot::GROUP_ID;
const CALLER_ID: u64 = 1253681278;
const BOT_ID: u64 = 6000000001;
const LEADERBOARD: &str = "Рейтинг гравців:\n\n1. Alice — 97 см\n2. Carol — 3 см";

#[test]
fn parse_top_lines_ignores_blank_lines_and_footer() {
    let text = "Топ 10 игроков 🔝\n\n1|Leonid SadBot🍆... — 3 см.\n\n\nраздача см в канале)";

    let top = parse_top_lines(text);

    assert_eq!(top.len(), 1);
    let user = map_user(top.into_iter().next().unwrap().expect("line should be valid"))
        .expect("captures should map to a user");
    assert_eq!(user.name.value(), "Leonid SadBot🍆...");
    assert_eq!(user.length, 3);
}

#[test]
fn parse_top_lines_reports_invalid_entry_within_the_list() {
    let text = "Топ 10 игроков 🔝\n\n1|Leonid SadBot🍆... — 3 см.\nnot a valid line\n2|Another — 5 см.";

    let top = parse_top_lines(text);

    assert_eq!(top.len(), 3);
    assert!(top[0].is_ok());
    assert_eq!(top[1].as_ref().unwrap_err(), "not a valid line");
    assert!(top[2].is_ok());
}

#[test]
fn two_members_fitting_one_first_name_are_ambiguous() {
    let members = [member(1, "Leonid Smith"), member(2, "Leonid Jones"), member(3, "Alice")];
    let top = vec![user("Leonid"), user("Alice")];
    let result = resolve_users(&CompetitorBotKind::Kraft28, top, &members);
    assert!(matches!(result, Err(ImportError::AmbiguousNames(names)) if names == [DisplayName::from("Leonid")]));
}

#[test]
fn a_name_shown_twice_is_ambiguous_even_with_no_member() {
    let members = [member(1, "Alice")];
    let top = vec![user("Bob"), user("Bob"), user("Alice")];
    let result = resolve_users(&CompetitorBotKind::Kraft28, top, &members);
    assert!(matches!(result, Err(ImportError::AmbiguousNames(names)) if names == [DisplayName::from("Bob")]));
}

#[test]
fn pipisa_finds_cut_names_with_random_emoji() {
    let members = [member(1, "Leonid SadBot Rust'a'man"), member(2, "Leonid Kozarin")];
    let top = vec![user("Leonid SadBot🍆..."), user("Leonid Kozari🤥...")];
    let (found, not_found) = resolve_users(&CompetitorBotKind::Pipisa, top, &members)
        .expect("the names are distinct");
    let found_uids: Vec<UserId> = found.iter().map(|u| u.uid).collect();
    assert_eq!(found_uids, [UserId(1), UserId(2)]);
    assert!(not_found.is_empty());
}

#[test]
fn two_members_with_the_same_beginning_are_ambiguous_for_a_cut_name() {
    let members = [member(1, "Leonid SadBot One"), member(2, "Leonid SadBot Two")];
    let top = vec![user("Leonid SadBot🍆...")];
    let result = resolve_users(&CompetitorBotKind::Pipisa, top, &members);
    assert!(matches!(result, Err(ImportError::AmbiguousNames(_))));
}

#[test]
fn distinct_names_are_split_into_found_and_not_found() {
    let members = [member(1, "Leonid Smith"), member(2, "Alice")];
    let top = vec![user("Leonid"), user("Alice"), user("Bob")];
    let (found, not_found) = resolve_users(&CompetitorBotKind::Kraft28, top, &members)
        .expect("the names are distinct");
    let found_uids: Vec<UserId> = found.iter().map(|u| u.uid).collect();
    assert_eq!(found_uids, [UserId(1), UserId(2)]);
    assert_eq!(found[0].name.value(), "Leonid Smith");
    let not_found: Vec<&str> = not_found.iter().map(|n| n.value()).collect();
    assert_eq!(not_found, ["Bob"]);
}

#[test]
fn parses_kraft28_lines_ending_at_centimetres() {
    let text = "Рейтинг гравців:\n\n1. Alice — 97 см\n2. Bob — 79 см\n3. Carol — 3 см";
    let users = parse_import_users(text).expect("the leaderboard should be recognised");
    assert_eq!(users.len(), 3);
    assert_eq!(users[0].name.value(), "Alice");
    assert_eq!(users[0].length, 97);
    assert_eq!(users[2].length, 3);
}

#[test]
fn a_reply_without_leaderboard_entries_is_an_error() {
    let err = parse_import_users("Рейтинг гравців:\n\nNo entries yet")
        .err().expect("an empty import must be rejected");
    assert!(matches!(err.downcast_ref(), Some(ImportError::NothingFound)));
}

/// The bot reads another bot's message only as an administrator, and only an administrator may ask
/// it to. A legacy group is refused before Telegram is asked anything.
#[tokio::test]
async fn only_an_administrator_may_import_and_only_with_the_bot_an_administrator_too() {
    use CheckRejection::*;

    let db = fresh_db().await;
    let cases = [
        ("a legacy group", false, vec![CALLER_ID, BOT_ID], true, Err(LegacyGroup)),
        ("the caller isn't an admin", true, vec![BOT_ID], true, Err(NotAdmin)),
        ("the bot isn't an admin", true, vec![CALLER_ID], true, Err(BotNotAdmin)),
        ("not a reply", true, vec![CALLER_ID, BOT_ID], false, Err(NotReply)),
        ("a reply", true, vec![CALLER_ID, BOT_ID], true, Ok(CompetitorBotKind::Kraft28)),
    ];
    for (case, supergroup, admins, replies, expected) in cases {
        assert_eq!(check(&db, supergroup, admins, replies).await, expected, "{case}");
    }

    for n in 0..=MAX_MEMBERS_FOR_IMPORT {
        seed_member(&db, 100 + u64::try_from(n).expect("a small number"), "Player").await;
    }
    assert_eq!(check(&db, true, vec![CALLER_ID, BOT_ID], true).await, Err(TooManyMembers));
}

/// The found players get the length the leaderboard shows; an import repeated finds them already
/// imported and changes nothing.
#[tokio::test]
async fn an_import_brings_each_found_player_once() {
    let db = fresh_db().await;
    seed_member(&db, 1, "Alice").await;
    seed_member(&db, 2, "Bob").await;

    let first = import(&db).await;
    assert_eq!(names(&first.imported), ["Alice"]);
    assert!(first.already_present.is_empty());
    assert_eq!(first.not_found, [DisplayName::from("Carol")]);
    assert_eq!(length_of(&db, 1).await, 97);

    let second = import(&db).await;
    assert!(second.imported.is_empty());
    assert_eq!(names(&second.already_present), ["Alice"]);
    assert_eq!(length_of(&db, 1).await, 97);
}

/// The answer lists who was imported and whose name nobody has here, and an import repeated lists
/// them as already there.
#[tokio::test]
async fn the_answer_tells_who_was_imported_and_who_wasnt_found() {
    let bot = TestBot::start(AppConfig::default()).await;
    seed_member(&bot.db, 1, "Alice").await;
    let line = |key: &str, name: &str| {
        let key = format!("commands.import.result.line.{key}");
        t!(&key, locale = "en", name = DisplayName::from(name).escaped(), length = 97).into_owned()
    };
    let title = |key: &str| {
        let key = format!("commands.import.result.titles.{key}");
        t!(&key, locale = "en").into_owned()
    };
    let not_found = format!("{}\n{}", title("not_found"),
        t!("commands.import.result.line.not_found", locale = "en", name = DisplayName::from("Carol").escaped()));

    let answer = bot.send(import_replying_to(LEADERBOARD)).await;
    let imported = format!("{}\n{}\n\n{not_found}", title("imported"), line("imported", "Alice"));
    assert_eq!(test_bot::texts(&answer), [imported]);

    let answer = bot.send(import_replying_to(LEADERBOARD)).await;
    let already_present = format!("{}\n{}\n\n{not_found}", title("already_present"), line("already_present", "Alice"));
    assert_eq!(test_bot::texts(&answer), [already_present]);
}

/// An import that can't be carried out says why: there's nothing to import, a line can't be read, a
/// name fits two members, or the chat has too many players for an import.
#[tokio::test]
async fn an_import_that_cant_be_carried_out_says_why() {
    let bot = TestBot::start(AppConfig::default()).await;
    seed_member(&bot.db, 1, "Alice").await;
    seed_member(&bot.db, 2, "Alice").await;

    let not_reply = t!("commands.import.errors.not_reply", locale = "en", competitor_bots = COMPETITOR_BOTS.as_str());
    let answer = bot.send(test_bot::message(Chat::Group, "/import")).await;
    assert_eq!(test_bot::texts(&answer), [not_reply.to_string()], "not a reply");

    let nothing = t!("commands.import.errors.nothing_found", locale = "en");
    let answer = bot.send(import_replying_to("Рейтинг гравців:\n\nNo entries yet")).await;
    assert_eq!(test_bot::texts(&answer), [nothing.to_string()], "no entries");

    let invalid_line = t!("commands.import.errors.invalid_lines.line", locale = "en", line = "something else");
    let invalid = t!("commands.import.errors.invalid_lines.template", locale = "en", invalid_lines = invalid_line);
    let answer = bot.send(import_replying_to("Рейтинг гравців:\n\n1. Alice — 97 см\nsomething else")).await;
    assert_eq!(test_bot::texts(&answer), [invalid.to_string()], "an unreadable line");

    let ambiguous = t!("commands.import.errors.ambiguous_names", locale = "en",
        names = DisplayName::from("Alice").escaped());
    let answer = bot.send(import_replying_to(LEADERBOARD)).await;
    assert_eq!(test_bot::texts(&answer), [ambiguous.to_string()], "a name two members have");

    for uid in 3..=u64::try_from(MAX_MEMBERS_FOR_IMPORT + 1).expect("a small number") {
        seed_member(&bot.db, uid, "Player").await;
    }
    let too_many = t!("commands.import.errors.too_many_members", locale = "en");
    let answer = bot.send(import_replying_to(LEADERBOARD)).await;
    assert_eq!(test_bot::texts(&answer), [too_many.to_string()], "too many players");
}

/// Only a competitor's own message counts: not a forward of it, not a person named like the bot.
#[test]
fn only_a_reply_to_a_competitors_own_leaderboard_is_read() {
    let kraft = kraft();
    let impostor = json!({ "id": 5000000002_u64, "is_bot": false, "first_name": "Kraft", "username": "kraft28_bot" });
    let another_bot = json!({ "id": 5000000003_u64, "is_bot": true, "first_name": "Other", "username": "other_bot" });
    let mut forwarded = leaderboard_from(kraft.clone());
    forwarded["forward_origin"] = json!({ "type": "user", "date": 1675229000, "sender_user": kraft.clone() });
    let cases = [
        ("the competitor", Some(leaderboard_from(kraft)), true),
        ("a forward", Some(forwarded), false),
        ("a person", Some(leaderboard_from(impostor)), false),
        ("another bot", Some(leaderboard_from(another_bot)), false),
        ("no reply", None, false),
    ];
    for (case, reply, expected) in cases {
        let found = replied_leaderboard(&command(true, reply));
        assert_eq!(found.is_some(), expected, "{case}");
        if let Some(ParseResult(kind, _)) = found {
            assert_eq!(kind, CompetitorBotKind::Kraft28, "{case}");
        }
    }
}

fn member(uid: u64, name: &str) -> ChatMember {
    ChatMember { uid: UserId(uid), full_name: name.to_owned() }
}

fn user(name: &str) -> OriginalUser {
    OriginalUser { name: DisplayName::new(name.to_owned()), length: 1 }
}

/// What `/import` makes of the caller and the bot being, or not being, among `admins`: the bot whose
/// leaderboard it would read, or the refusal.
async fn check(
    db: &Pool<Postgres>,
    supergroup: bool,
    admins: Vec<u64>,
    replies: bool,
) -> Result<CompetitorBotKind, CheckRejection> {
    let admins: Vec<Value> = admins.into_iter().map(|id| administrator(id, id == BOT_ID)).collect();
    let api = FakeApi::start(move |_| json!({ "ok": true, "result": admins })).await;
    let msg = command(supergroup, replies.then(|| leaderboard_from(kraft())));
    let leaderboard = replied_leaderboard(&msg);
    let outcome = check_message(&api.bot, UserId(BOT_ID), &msg, &repos(db), leaderboard)
        .await.expect("couldn't check the message");
    match outcome {
        CheckOutcome::Accepted(ParseResult(kind, _)) => Ok(kind),
        CheckOutcome::Rejected(rejection) => Err(rejection),
    }
}

async fn import(db: &Pool<Postgres>) -> ImportResult {
    let parsed = ParseResult(CompetitorBotKind::Kraft28, LEADERBOARD.to_owned());
    import_impl(&repos(db), ChatId(SUPERGROUP_ID), parsed)
        .await.expect("couldn't import")
}

fn names(users: &[UserInfo]) -> Vec<&str> {
    users.iter().map(|user| user.name.value()).collect()
}

/// A player of the supergroup, with a dick of length 0 there.
async fn seed_member(db: &Pool<Postgres>, uid: u64, name: &str) {
    let repos = repos(db);
    let uid = DomainUserId::new(uid);
    let chat_id: ChatIdKind = ChatId(SUPERGROUP_ID).into();
    repos.users.create_or_update(uid, name, None)
        .await.expect("couldn't create the player");
    repos.dicks.create_or_grow(uid, &chat_id.into(), increment_of(0))
        .await.expect("couldn't create the dick");
}

async fn length_of(db: &Pool<Postgres>, uid: i64) -> i64 {
    sqlx::query_scalar!(
        "SELECT d.length FROM Dicks d JOIN Chats c ON c.id = d.chat_id WHERE d.uid = $1 AND c.chat_id = $2",
            uid, SUPERGROUP_ID)
        .fetch_one(db)
        .await
        .expect("couldn't read the length")
}

/// `/import` from the caller, in a supergroup or a legacy group, replying to `reply` if there is one.
fn command(supergroup: bool, reply: Option<Value>) -> Message {
    let chat = if supergroup { supergroup_chat() } else { json!({ "id": -67890, "type": "group", "title": "chat" }) };
    let mut msg = json!({
        "message_id": 5, "date": 1675229140, "chat": chat, "text": "/import",
        "from": { "id": CALLER_ID, "is_bot": false, "first_name": "tester" },
    });
    if let Some(reply) = reply {
        msg["reply_to_message"] = reply;
    }
    serde_json::from_value(msg).expect("couldn't build the message")
}

/// `/import` from the player, in reply to the competitor's leaderboard with the given text.
fn import_replying_to(leaderboard: &str) -> Update {
    let mut reply = leaderboard_from(kraft());
    reply["text"] = json!(leaderboard);
    let mut message = test_bot::message_json(Chat::Group, "/import", Utc::now(), NAME);
    message["reply_to_message"] = reply;
    test_bot::update(json!({ "message": message }))
}

fn leaderboard_from(from: Value) -> Value {
    json!({ "message_id": 4, "date": 1675229100, "chat": supergroup_chat(), "from": from, "text": LEADERBOARD })
}

fn supergroup_chat() -> Value {
    json!({ "id": SUPERGROUP_ID, "type": "supergroup", "title": "chat" })
}

fn kraft() -> Value {
    json!({ "id": 5000000001_u64, "is_bot": true, "first_name": "Kraft", "username": "kraft28_bot" })
}
