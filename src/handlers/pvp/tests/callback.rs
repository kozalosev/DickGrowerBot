use serde_json::{json, Value};
use teloxide::types::CallbackQueryId;
use crate::domain::primitives::chat::InlineMessageId;
use crate::errors::flood::{FloodWaitAnswer, ShownIn};
use crate::fake_telegram::FakeApi;
use crate::handlers::utils::callbacks::build_callback_query;
use crate::metrics::FLOOD_WAIT_ANSWERS;
use crate::repo::{DeletionTarget, UnshownBattleResult, UnshownBattleResults};
use crate::repo::test::fresh_db;
use super::super::battle::BattleOutcome;
use super::{offer_message, replay_unshown_result, show_battle_outcome};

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
    let edit = api.calls().into_iter()
        .find(|(path, _)| path.ends_with("EditMessageText"))
        .map(|(_, body)| body)
        .expect("the offer wasn't edited");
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

const INLINE_MESSAGE_ID: &str = "BAAAAAAAAAAAAAAAAAAAAAAAAAA";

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
    api.calls().into_iter()
        .find(|(path, _)| path.ends_with("AnswerCallbackQuery"))
        .map(|(_, body)| body)
        .expect("the query wasn't answered")
}
