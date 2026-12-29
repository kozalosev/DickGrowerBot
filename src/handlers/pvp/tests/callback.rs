use std::time::Duration;
use domain_types::literal;
use rust_i18n::t;
use serde_json::{json, Value};
use sqlx::{Pool, Postgres};
use teloxide::types::CallbackQueryId;
use crate::config::AppConfig;
use crate::domain::primitives::{Bet, DisplayName, Percentage};
use crate::domain::primitives::chat::{ChatIdKind, TelegramChatId};
use crate::domain::primitives::chat::InlineMessageId;
use crate::errors::flood::{FloodWaitAnswer, ShownIn};
use crate::fake_telegram::FakeApi;
use crate::handlers::utils::callbacks::{build_callback_query, CallbackDataWithPrefix};
use crate::metrics::{RejectionReason, FLOOD_WAIT_ANSWERS, PVP_OFFERS_CALLED_OFF};
use crate::repo::{DeletionTarget, UnshownBattleResult, UnshownBattleResults};
use crate::handlers::utils::inline_message_id_of;
use crate::repo::test::{count_scheduled_deletions, fresh_db, increment_of, length_of, repos, set_length, user_id};
use crate::repo::test::{NAME, OPPONENT_NAME, OPPONENT_UID, UID};
use crate::test_bot::{self, Chat, TestBot, GROUP_ID};
use super::super::shared::{BattleAction, BattleCallbackData, OfferSide};
use super::super::battle::BattleOutcome;
use super::{decide, offer_message, Offer, OfferPress, OfferState, Rejection};

/// The id Telegram gives every message the bot sends.
const MESSAGE_ID: i32 = 100;
const INLINE_MESSAGE_ID: &str = "BAAAAAAAAAAAAAAAAAAAAAAAAAA";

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
    seed_opponent(&bot.db).await;
    let offer = |initiator: i64, opponent: Option<i64>| {
        BattleCallbackData::new(user_id(initiator), Bet::new(1), opponent.map(user_id)).to_data_string()
    };

    let cases = [
        ("one's own", offer(UID, None), "commands.pvp.errors.same_person"),
        ("someone else's", offer(OPPONENT_UID, Some(UID + 2)), "commands.pvp.errors.not_for_you"),
    ];
    for (case, data, key) in cases {
        let answer = bot.send(test_bot::inline_press(&data)).await;
        assert_eq!(test_bot::alerts(&answer), [t!(key, locale = "en").into_owned()], "{case}");
    }

    schedule_offer(&bot.db).await;
    let answer = bot.send(test_bot::inline_press(&offer(OPPONENT_UID, Some(UID)))).await;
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
    seed_opponent(&bot.db).await;

    let challenge = bot.send(test_bot::message(Chat::Group, "/pvp 1")).await;
    let data = challenge[0].1["reply_markup"]["inline_keyboard"][0][0]["callback_data"]
        .as_str().expect("a challenge without a button");
    assert!(is_going_away(&bot.db, MESSAGE_ID).await, "the challenge isn't going away");

    let acceptor = test_bot::other_user(OPPONENT_UID, OPPONENT_NAME);
    let answer = bot.send(test_bot::press_by(Chat::Group, MESSAGE_ID, data, acceptor)).await;
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);
    assert_eq!(answer[0].1["chat_id"], GROUP_ID);
    assert_eq!(answer[0].1["message_id"], MESSAGE_ID);
    assert!(test_bot::alerts(&answer).is_empty(), "{answer:?}");
    let lengths = (length_of(&bot.db, UID, GROUP_ID).await, length_of(&bot.db, OPPONENT_UID, GROUP_ID).await);
    assert!(lengths == (2, 9) || lengths == (0, 11), "the bet didn't move: {lengths:?}");
    assert!(!is_going_away(&bot.db, MESSAGE_ID).await, "the fought challenge is still going away");
}

/// The initiator takes the challenge back: the message says so without buttons, no battle is fought,
/// and the message goes at the end of the grace period with no warning. "Attack!" pressed on a screen
/// that still shows it fights nothing.
#[tokio::test]
async fn a_withdrawn_challenge_goes_and_cant_be_fought() {
    let bot = TestBot::start(going_away_config()).await;
    bot.send(test_bot::message(Chat::Group, "/grow")).await;
    seed_opponent(&bot.db).await;
    let (accept, refuse) = post_challenge(&bot).await;
    let stranger = test_bot::other_user(OPPONENT_UID, OPPONENT_NAME);

    let answer = bot.send(test_bot::press_by(Chat::Group, MESSAGE_ID, &refuse, stranger.clone())).await;
    assert_eq!(test_bot::methods(&answer), ["AnswerCallbackQuery"]);
    assert_eq!(test_bot::alerts(&answer), [t!("inline.callback.errors.another_user", locale = "en")]);
    assert_eq!(deletion_of_offer(&bot.db).await, Some(("created".to_owned(), 300)));

    let before = PVP_OFFERS_CALLED_OFF.count(OfferSide::Initiator);
    let answer = bot.send(test_bot::press_by(Chat::Group, MESSAGE_ID, &refuse, test_bot::sender(NAME))).await;
    assert!(PVP_OFFERS_CALLED_OFF.count(OfferSide::Initiator) > before, "the withdrawal wasn't counted");
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);
    assert_eq!(test_bot::edited_text(&answer), withdrawn_text());
    assert!(answer[0].1["reply_markup"].is_null(), "the buttons are still there: {answer:?}");
    assert!(test_bot::alerts(&answer).is_empty(), "{answer:?}");
    assert_eq!(deletion_of_offer(&bot.db).await, Some(("warned".to_owned(), 15)));

    tokio::time::sleep(Duration::from_millis(100)).await; // the lock is freed in a task of its own
    let answer = bot.send(test_bot::press_by(Chat::Group, MESSAGE_ID, &accept, stranger)).await;
    assert_eq!(test_bot::methods(&answer), ["AnswerCallbackQuery"]);
    assert_eq!(test_bot::alerts(&answer), [t!("commands.pvp.errors.already_refused", locale = "en")]);
    let lengths = (length_of(&bot.db, UID, GROUP_ID).await, length_of(&bot.db, OPPONENT_UID, GROUP_ID).await);
    assert_eq!(lengths, (1, 10), "a withdrawn challenge was fought");
}

/// The one an offer is for may decline it, under an inline message too.
#[tokio::test]
async fn the_opponent_may_decline_an_offer() {
    let bot = TestBot::start(going_away_config()).await;
    schedule_offer(&bot.db).await;
    let offer = BattleCallbackData::new(user_id(OPPONENT_UID), Bet::new(1), Some(user_id(UID)));

    let before = PVP_OFFERS_CALLED_OFF.count(OfferSide::Opponent);
    let answer = bot.send(test_bot::inline_press(&offer.refusal().to_data_string())).await;
    assert!(PVP_OFFERS_CALLED_OFF.count(OfferSide::Opponent) > before, "the decline wasn't counted");
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);
    let name = DisplayName::new(NAME.to_owned()).escaped();
    assert_eq!(test_bot::edited_text(&answer), t!("commands.pvp.results.declined", locale = "en", name = name));
    assert_eq!(deletion_of_offer(&bot.db).await, Some(("warned".to_owned(), 15)));
}

/// Where offers are kept, a withdrawn one stays with its new text.
#[tokio::test]
async fn a_withdrawn_challenge_stays_where_offers_are_kept() {
    let bot = TestBot::start(AppConfig::default()).await;
    bot.send(test_bot::message(Chat::Group, "/grow")).await;
    let (_, refuse) = post_challenge(&bot).await;

    let answer = bot.send(test_bot::press_by(Chat::Group, MESSAGE_ID, &refuse, test_bot::sender(NAME))).await;
    assert_eq!(test_bot::edited_text(&answer), withdrawn_text());
    assert_eq!(count_scheduled_deletions(&bot.db).await, 0);
}

/// While Telegram refuses the edit, the offer still shows its buttons, so it stands.
#[tokio::test]
async fn a_refusal_telegram_wont_show_leaves_the_offer() {
    let telegram = |method: &str, body: &Value| match body["text"].as_str() {
        Some(text) if method == "EditMessageText" && text == withdrawn_text() => flood_waited_edits(method),
        _ => test_bot::default_answer(method, body),
    };
    let bot = TestBot::answering(going_away_config(), telegram).await;
    bot.send(test_bot::message(Chat::Group, "/grow")).await;
    seed_opponent(&bot.db).await;
    let (accept, refuse) = post_challenge(&bot).await;

    let answer = bot.send(test_bot::press_by(Chat::Group, MESSAGE_ID, &refuse, test_bot::sender(NAME))).await;
    assert_eq!(test_bot::alerts(&answer), [t!("errors.flood_wait", locale = "en", seconds = 23)]);
    assert_eq!(deletion_of_offer(&bot.db).await, Some(("created".to_owned(), 300)));

    tokio::time::sleep(Duration::from_millis(100)).await; // the lock is freed in a task of its own
    let acceptor = test_bot::other_user(OPPONENT_UID, OPPONENT_NAME);
    let answer = bot.send(test_bot::press_by(Chat::Group, MESSAGE_ID, &accept, acceptor)).await;
    assert_eq!(test_bot::methods(&answer), ["EditMessageText", "AnswerCallbackQuery"]);
    assert_ne!(length_of(&bot.db, UID, GROUP_ID).await, 1, "the battle wasn't fought");
}

/// A battle that was fought can't be called off: the press shows its result.
#[tokio::test]
async fn a_refusal_after_an_unshown_battle_shows_its_result() {
    let bot = TestBot::start(going_away_config()).await;
    let target = DeletionTarget::InlineMessage(InlineMessageId::new(inline_message_id_of(GROUP_ID)));
    repos(&bot.db).unshown_battles.store(&target, &battle_result())
        .await.expect("couldn't store the result");

    let offer = BattleCallbackData::new(user_id(UID), Bet::new(1), None);
    let answer = bot.send(test_bot::inline_press(&offer.refusal().to_data_string())).await;
    assert_eq!(test_bot::edited_text(&answer), battle_result().text);
}

#[tokio::test]
async fn a_result_telegram_wont_show_is_remembered_and_told_in_an_alert() {
    let api = FakeApi::start(flood_waited_edits).await;
    let unshown_battles = UnshownBattleResults::new(fresh_db().await);
    let before = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::ResultAlert);

    let outcome = BattleOutcome::Fought(battle_result());
    let shown = offer(&api).show_outcome(&unshown_battles, outcome)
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
    let shown = offer(&api).show_outcome(&unshown_battles, outcome)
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

    let shown = offer(&api).replay(&unshown_battles, battle_result())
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

    let shown = offer(&api).replay(&unshown_battles, battle_result())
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
    let shown = offer(&api).show_outcome(&unshown_battles, outcome)
        .await.expect("couldn't show the outcome");
    assert_eq!(shown, ShownIn::Message);
    let edit = api.body_of("EditMessageText").expect("the offer wasn't edited");
    assert_eq!(edit["text"], "the initiator is short");

    let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
    let outcome = BattleOutcome::AcceptorShort("you are short".to_owned());
    let shown = offer(&api).show_outcome(&unshown_battles, outcome)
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

/// Either button of a refused offer is rejected, and shows the result of a fought battle; only an offer
/// that stands is up to the button.
#[test]
fn the_state_of_an_offer_goes_before_its_button() {
    let refused = || OfferPress::Rejected(
        Rejection::new(RejectionReason::Withdrawn, "commands.pvp.errors.already_refused"));
    let replay = || OfferPress::Replay(battle_result());
    let cases = [
        (true, None, refused(), refused()),
        (true, Some(battle_result()), refused(), refused()),
        (false, Some(battle_result()), replay(), replay()),
        (false, None, OfferPress::Fight, OfferPress::Refuse),
    ];
    for (refused, unshown, on_accept, on_refuse) in cases {
        let state = || OfferState { refused, unshown: unshown.clone() };
        assert_eq!(decide(BattleAction::Accept, state()), on_accept);
        assert_eq!(decide(BattleAction::Refuse, state()), on_refuse);
    }
}

/// Offers go after 5 minutes, and a refused one after 15 seconds.
fn going_away_config() -> AppConfig {
    let mut config = AppConfig::default();
    config.self_destruction.application = Duration::from_mins(5);
    config.self_destruction.warning = Duration::from_secs(15);
    config
}

/// Posts a challenge in the group and returns the data of its buttons, to accept it and to refuse.
async fn post_challenge(bot: &TestBot) -> (String, String) {
    let challenge = bot.send(test_bot::message(Chat::Group, "/pvp 1")).await;
    let data = |button: usize| challenge[0].1["reply_markup"]["inline_keyboard"][0][button]["callback_data"]
        .as_str().expect("a challenge without a button")
        .to_owned();
    (data(0), data(1))
}

fn withdrawn_text() -> String {
    let name = DisplayName::new(NAME.to_owned()).escaped();
    t!("commands.pvp.results.withdrawn", locale = "en", name = name).into_owned()
}

/// The state of the offer's deletion and in how many seconds it comes, to the nearest 5.
async fn deletion_of_offer(db: &Pool<Postgres>) -> Option<(String, i64)> {
    sqlx::query!(
            r#"SELECT state::text AS "state!",
                    (round(EXTRACT(EPOCH FROM fire_after - now()) / 5) * 5)::bigint AS "seconds!"
                FROM Scheduled_Message_Deletions WHERE message_kind <> 'command'"#)
        .fetch_optional(db)
        .await.expect("couldn't read the offer's deletion")
        .map(|row| (row.state, row.seconds))
}

/// The opponent, with 10 cm in the group.
async fn seed_opponent(db: &Pool<Postgres>) {
    let repos = repos(db);
    let chat_id = ChatIdKind::ID(TelegramChatId::new(GROUP_ID));
    repos.users.create_or_update(user_id(OPPONENT_UID), OPPONENT_NAME, None)
        .await.expect("couldn't create the opponent");
    repos.dicks.create_or_grow(user_id(OPPONENT_UID), &chat_id.into(), increment_of(0))
        .await.expect("couldn't create the opponent's dick");
    set_length(db, OPPONENT_UID, GROUP_ID, 10).await;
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

fn offer(api: &FakeApi) -> Offer {
    Offer::new(api.bot.clone(), query())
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
