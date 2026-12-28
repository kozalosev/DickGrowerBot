use std::time::Duration;
use domain_types::literal;
use rust_i18n::t;
use serde_json::{json, Value};
use sqlx::{Pool, Postgres};
use teloxide::types::CallbackQueryId;
use crate::config::AppConfig;
use crate::domain::primitives::{Bet, Percentage};
use crate::domain::primitives::chat::{ChatIdKind, TelegramChatId};
use crate::domain::primitives::chat::InlineMessageId;
use crate::errors::flood::{FloodWaitAnswer, ShownIn};
use crate::fake_telegram::FakeApi;
use crate::handlers::utils::callbacks::{build_callback_query, CallbackDataWithPrefix};
use crate::metrics::FLOOD_WAIT_ANSWERS;
use crate::repo::{DeletionTarget, UnshownBattleResult, UnshownBattleResults};
use crate::handlers::utils::inline_message_id_of;
use crate::repo::test::{count_scheduled_deletions, fresh_db, increment_of, length_of, repos, set_length, user_id, UID};
use crate::test_bot::{self, Chat, TestBot, GROUP_ID};
use super::super::shared::BattleCallbackData;
use super::super::battle::BattleOutcome;
use super::{offer_message, replay_unshown_result, show_battle_outcome};

/// A press on one's own offer, or on an offer to someone else, is refused with the reason. The
/// opponent's press fights the battle, shows it with the fighters' stats on the message and keeps
/// the message for good.
#[tokio::test]
async fn only_the_one_an_offer_is_for_may_fight_it() {
    let mut config = AppConfig::default();
    config.features.pvp.show_stats = true;
    config.self_destruction.inline_groups = "application".parse().expect("couldn't parse the groups");
    config.self_destruction.application = Duration::from_mins(5);
    let bot = TestBot::start(config).await;
    bot.send(test_bot::message(Chat::Group, "/grow")).await;
    seed_other_player(&bot.db).await;
    let offer = |initiator: i64, opponent: Option<i64>| {
        BattleCallbackData::new(user_id(initiator), Bet::new(1), opponent.map(user_id)).to_data_string()
    };

    let cases = [
        ("one's own", offer(UID, None), "commands.pvp.errors.same_person"),
        ("someone else's", offer(OTHER_PLAYER, Some(UID + 2)), "commands.pvp.errors.not_for_you"),
    ];
    for (case, data, key) in cases {
        let answer = bot.send(test_bot::inline_press(&data)).await;
        assert_eq!(test_bot::alerts(&answer), [t!(key, locale = "en").into_owned()], "{case}");
    }

    schedule_offer(&bot.db).await;
    let answer = bot.send(test_bot::inline_press(&offer(OTHER_PLAYER, Some(UID)))).await;
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);
    let stats = t!("commands.pvp.results.stats.text", locale = "en",
        winner_win_rate = literal!(Percentage = 100), loser_win_rate = literal!(Percentage = 0),
        winner_win_streak = 1, winner_win_streak_max = 1);
    let result = answer[0].1["text"].as_str().expect("a result without text");
    assert!(result.contains(stats.as_ref()), "{result}");
    let total: i64 = sqlx::query_scalar!(r#"SELECT sum(length)::int8 AS "total!" FROM Dicks"#)
        .fetch_one(&bot.db)
        .await.expect("couldn't sum the lengths");
    assert_eq!(total, 11, "the bet went nowhere or came from nowhere");
    assert_eq!(count_scheduled_deletions(&bot.db).await, 0, "the fought offer is still going away");
}

/// A challenge posted with `/pvp` is fought on its own message in the group, and the message is
/// kept rather than going away as an offer.
#[tokio::test]
async fn a_challenge_in_the_group_is_fought_on_its_message() {
    let mut config = AppConfig::default();
    config.self_destruction.application = Duration::from_mins(5);
    let bot = TestBot::start(config).await;
    bot.send(test_bot::message(Chat::Group, "/grow")).await;
    seed_other_player(&bot.db).await;

    let challenge = bot.send(test_bot::message(Chat::Group, "/pvp 1")).await;
    let data = challenge[0].1["reply_markup"]["inline_keyboard"][0][0]["callback_data"]
        .as_str().expect("a challenge without a button");
    assert!(is_going_away(&bot.db, MESSAGE_ID).await, "the challenge isn't going away");

    let acceptor = test_bot::other_user(OTHER_PLAYER, OTHER_NAME);
    let answer = bot.send(test_bot::press_by(Chat::Group, MESSAGE_ID, data, acceptor)).await;
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);
    assert_eq!(answer[0].1["chat_id"], GROUP_ID);
    assert_eq!(answer[0].1["message_id"], MESSAGE_ID);
    assert!(test_bot::alerts(&answer).is_empty(), "{answer:?}");
    let lengths = (length_of(&bot.db, UID, GROUP_ID).await, length_of(&bot.db, OTHER_PLAYER, GROUP_ID).await);
    assert!(lengths == (2, 9) || lengths == (0, 11), "the bet didn't move: {lengths:?}");
    assert!(!is_going_away(&bot.db, MESSAGE_ID).await, "the fought challenge is still going away");
}

#[tokio::test]
async fn a_result_telegram_wont_show_is_remembered_and_told_in_an_alert() {
    let api = FakeApi::start(flood_waited_edits).await;
    let unshown_battles = UnshownBattleResults::new(fresh_db().await);
    let before = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::ResultAlert);

    let outcome = BattleOutcome::Fought(battle_result());
    let shown = show_battle_outcome(&api.bot, &query(), &unshown_battles, Some(&target()), outcome)
        .await.expect("couldn't show the outcome");

    assert_eq!(shown, ShownIn::Answer);
    let remembered = unshown_battles.get(&target())
        .await.expect("couldn't read the unshown result");
    assert_eq!(remembered, Some(battle_result()));
    let answer = answer_body(&api);
    assert_eq!(answer["text"], "the winner is Alice");
    assert_eq!(answer["show_alert"], true);
    let after = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::ResultAlert);
    assert!(after > before, "the alert wasn't counted");
}

#[tokio::test]
async fn a_result_on_its_message_is_not_remembered() {
    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let unshown_battles = UnshownBattleResults::new(fresh_db().await);

    let outcome = BattleOutcome::Fought(battle_result());
    let shown = show_battle_outcome(&api.bot, &query(), &unshown_battles, Some(&target()), outcome)
        .await.expect("couldn't show the outcome");

    assert_eq!(shown, ShownIn::Message);
    let remembered = unshown_battles.get(&target())
        .await.expect("couldn't read the unshown result");
    assert_eq!(remembered, None);
    assert!(answer_body(&api)["text"].is_null());
}

#[tokio::test]
async fn a_later_press_still_refused_tells_the_result_in_a_notification() {
    let api = FakeApi::start(flood_waited_edits).await;
    let unshown_battles = UnshownBattleResults::new(fresh_db().await);
    unshown_battles.store(&target(), &battle_result())
        .await.expect("couldn't store the result");
    let before = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::ResultNotification);

    let shown = replay_unshown_result(&api.bot, &query(), &unshown_battles, &target(), battle_result())
        .await.expect("couldn't replay the result");

    assert_eq!(shown, ShownIn::Answer);
    assert_eq!(api.methods(), ["EditMessageText", "AnswerCallbackQuery"]);
    let answer = answer_body(&api);
    assert_eq!(answer["text"], "the winner is Alice");
    assert!(answer["show_alert"].is_null(), "{answer}");
    let remembered = unshown_battles.get(&target())
        .await.expect("couldn't read the unshown result");
    assert_eq!(remembered, Some(battle_result()));
    let after = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::ResultNotification);
    assert!(after > before, "the notification wasn't counted");
}

#[tokio::test]
async fn a_later_press_shows_the_result_and_forgets_it() {
    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let unshown_battles = UnshownBattleResults::new(fresh_db().await);
    unshown_battles.store(&target(), &battle_result())
        .await.expect("couldn't store the result");
    let before = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::ResultShownLater);

    let shown = replay_unshown_result(&api.bot, &query(), &unshown_battles, &target(), battle_result())
        .await.expect("couldn't replay the result");

    assert_eq!(shown, ShownIn::Message);
    let calls = api.calls();
    let (_, edit) = &calls[0];
    assert_eq!(edit["text"], "<b>Alice</b> won");
    assert!(answer_body(&api)["text"].is_null());
    let remembered = unshown_battles.get(&target())
        .await.expect("couldn't read the unshown result");
    assert_eq!(remembered, None);
    let after = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::ResultShownLater);
    assert!(after > before, "the late result wasn't counted");
}

/// A battle that wasn't fought leaves nothing to show again: a short initiator takes the offer down,
/// a short acceptor only hears why, and the offer stays for somebody else.
#[tokio::test]
async fn a_battle_that_wasnt_fought_is_never_remembered() {
    let unshown_battles = UnshownBattleResults::new(fresh_db().await);
    assert_eq!(offer_message(&query()), Some(target()));

    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let outcome = BattleOutcome::InitiatorShort("the initiator is short".to_owned());
    let shown = show_battle_outcome(&api.bot, &query(), &unshown_battles, Some(&target()), outcome)
        .await.expect("couldn't show the outcome");
    assert_eq!(shown, ShownIn::Message);
    let edit = api.body_of("EditMessageText").expect("the offer wasn't edited");
    assert_eq!(edit["text"], "the initiator is short");

    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let outcome = BattleOutcome::AcceptorShort("you are short".to_owned());
    let shown = show_battle_outcome(&api.bot, &query(), &unshown_battles, Some(&target()), outcome)
        .await.expect("couldn't show the outcome");
    assert_eq!(shown, ShownIn::Answer);
    assert_eq!(api.methods(), ["AnswerCallbackQuery"]);
    let answer = answer_body(&api);
    assert_eq!(answer["text"], "you are short");
    assert_eq!(answer["show_alert"], true);

    let remembered = unshown_battles.get(&target())
        .await.expect("couldn't read the unshown result");
    assert_eq!(remembered, None);
}

/// The id Telegram gives every message the bot sends.
const MESSAGE_ID: i32 = 100;

const INLINE_MESSAGE_ID: &str = "BAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// The other player, with 10 cm in the group.
const OTHER_PLAYER: i64 = UID + 1;
const OTHER_NAME: &str = "other";

async fn seed_other_player(db: &Pool<Postgres>) {
    let repos = repos(db);
    let chat_id = ChatIdKind::ID(TelegramChatId::new(GROUP_ID));
    repos.users.create_or_update(user_id(OTHER_PLAYER), OTHER_NAME, None)
        .await.expect("couldn't create the other player");
    repos.dicks.create_or_grow(user_id(OTHER_PLAYER), &chat_id.into(), increment_of(0))
        .await.expect("couldn't create the other player's dick");
    set_length(db, OTHER_PLAYER, GROUP_ID, 10).await;
}

async fn is_going_away(db: &Pool<Postgres>, message_id: i32) -> bool {
    sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM Scheduled_Message_Deletions WHERE message_id = $1) AS "exists!""#,
            message_id)
        .fetch_one(db)
        .await.expect("couldn't look for the deletion")
}

/// The offer's message, posted in the group, waiting to go away.
async fn schedule_offer(db: &Pool<Postgres>) {
    sqlx::query!(
            "INSERT INTO Scheduled_Message_Deletions (inline_message_id, message_kind, message_group, lang_code, fire_after)
                VALUES ($1, 'inline', 'application', 'en', now() + interval '5 minutes')",
            inline_message_id_of(GROUP_ID))
        .execute(db)
        .await.expect("couldn't schedule the offer");
}

fn flood_waited_edits(method: &str) -> Value {
    match method {
        "EditMessageText" => json!({
            "ok": false,
            "error_code": 429,
            "description": "Too Many Requests: retry after 23",
            "parameters": { "retry_after": 23 }
        }),
        _ => json!({ "ok": true, "result": true }),
    }
}

fn query() -> teloxide::types::CallbackQuery {
    let mut query = build_callback_query("pvp:1:10".to_owned());
    query.id = CallbackQueryId("7".to_owned());
    query.inline_message_id = Some(INLINE_MESSAGE_ID.to_owned());
    query
}

fn target() -> DeletionTarget {
    DeletionTarget::InlineMessage(InlineMessageId::new(INLINE_MESSAGE_ID.to_owned()))
}

fn battle_result() -> UnshownBattleResult {
    UnshownBattleResult {
        text: "<b>Alice</b> won".to_owned(),
        alert: "the winner is Alice".to_owned(),
    }
}

fn answer_body(api: &FakeApi) -> Value {
    api.body_of("AnswerCallbackQuery").expect("the query wasn't answered")
}
