use anyhow::anyhow;
use autometrics::autometrics;
use teloxide::payloads::AnswerCallbackQuerySetters;
use teloxide::requests::Requester;
use teloxide::types::CallbackQuery;
use crate::metrics;
use crate::config::ThrottledBot;
use crate::domain::primitives::chat::{ChatIdPartiality, InlineMessageId, TelegramChatId, TelegramMessageId};
use crate::errors::flat::flat;
use crate::errors::flood::{FallBackToAlert, FloodWaitAnswer, ShownIn};
use crate::errors::moot::IgnoreMoot;
use crate::errors::unreachable::is_failure;
use crate::handlers::{send_error_callback_answer, utils, HandlerDeps, HandlerResult};
use crate::handlers::utils::callbacks;
use crate::handlers::utils::callbacks::CallbackDataWithPrefix;
use crate::handlers::utils::locks::BattleLocks;
use crate::handlers::utils::SelfDestructionService;
use crate::metrics::RejectionReason;
use crate::repo::{DeletionTarget, UnshownBattleResult, UnshownBattleResults};
use super::battle::{pvp_impl_attack, BattleOutcome, BattleParams};
use super::shared::BattleCallbackData;

pub fn callback_filter(query: CallbackQuery) -> bool {
    BattleCallbackData::check_prefix(query)
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = ?crate::handlers::cq_chat_id(&query), uid = query.from.id.0, lang_code = tracing::field::Empty))]
pub async fn pvp_callback_handler(
    bot: ThrottledBot,
    query: CallbackQuery,
    battle_locker: BattleLocks,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { repos, config, self_destruction, lang_resolver } = deps;
    let lang_code = lang_resolver.execute().await;
    let chat_id: ChatIdPartiality = query.message.as_ref()
        .map(|msg| msg.chat().id)
        .map(TelegramChatId::from)
        .or_else(|| config.features.chats_merging
            .then_some(query.inline_message_id.as_ref())
            .flatten()
            .and_then(|msg_id| utils::try_resolve_chat_id(msg_id))
        )
        .map(ChatIdPartiality::from)
        .unwrap_or(ChatIdPartiality::from(query.chat_instance.clone()));

    let callback_data = BattleCallbackData::parse(&query)?;
    if callback_data.initiator == query.from.id {
        metrics::CMD_PVP_REJECTED.rejected(RejectionReason::SamePerson);
        return send_error_callback_answer(bot, query, "commands.pvp.errors.same_person").await;
    }
    if callback_data.opponent.is_some_and(|opponent| opponent != query.from.id) {
        metrics::CMD_PVP_REJECTED.rejected(RejectionReason::AnotherUser);
        return send_error_callback_answer(bot, query, "commands.pvp.errors.not_for_you").await;
    }
    let _battle_guard = match battle_locker.try_lock(&callback_data).await {
        Some(lock) => lock,
        None => {
            metrics::CMD_PVP_REJECTED.rejected(RejectionReason::AlreadyInProgress);
            return send_error_callback_answer(bot, query, "commands.pvp.errors.battle_already_in_progress").await
        },
    };

    let target = offer_message(&query);
    let unshown = if let Some(target) = &target {
        repos.unshown_battles.get(target).await?
    } else {
        None
    };
    let unshown_battles = repos.unshown_battles.clone();
    let shown = if let (Some(target), Some(unshown)) = (&target, unshown) {
        replay_unshown_result(&bot, &query, &unshown_battles, target, unshown).await?
    } else {
        let params = BattleParams {
            repos,
            features: config.features.pvp,
            lang_code,
            chat_id: chat_id.clone(),
        };
        let outcome = pvp_impl_attack(params, callback_data.initiator, query.from.clone().into(), callback_data.bet).await?;
        metrics::CMD_PVP_COUNTER.inline.inc();
        show_battle_outcome(&bot, &query, &unshown_battles, target.as_ref(), outcome).await?
    };
    // An outcome on the message is a record of itself, not an offer waiting to expire.
    if shown == ShownIn::Message {
        keep_offer_message(&self_destruction, &query).await;
    }
    Ok(())
}

/// Shows the outcome on the offer's message, or in the answer to the query where Telegram doesn't
/// let the bot edit the message. A fought battle shown in the answer is remembered, so the next
/// press shows it again instead of fighting another one.
async fn show_battle_outcome(
    bot: &ThrottledBot,
    query: &CallbackQuery,
    unshown_battles: &UnshownBattleResults,
    target: Option<&DeletionTarget>,
    outcome: BattleOutcome,
) -> anyhow::Result<ShownIn> {
    let params = callbacks::get_params_for_message_edit(query).map_err(|e| anyhow!(e))?;
    let mut answer = bot.answer_callback_query(query.id.clone());
    let shown = match outcome {
        BattleOutcome::Fought(result) => {
            let shown = callbacks::edit_message_text_with_keyboard(bot, params, result.text.clone(), None)
                .await
                .fall_back_to_alert(&mut answer, &result.alert)?;
            if shown == ShownIn::Answer && let Some(target) = target {
                unshown_battles.store(target, &result).await
                    .unwrap_or_else(|e| tracing::error!(error = flat!(e), "couldn't remember a battle result that wasn't shown"));
            }
            shown
        },
        BattleOutcome::InitiatorShort(text) => callbacks::edit_message_text_with_keyboard(bot, params, text.clone(), None)
            .await
            .fall_back_to_alert(&mut answer, &text)?,
        BattleOutcome::AcceptorShort(text) => {
            answer = answer.text(text).show_alert(true);
            ShownIn::Answer
        },
    };
    answer.await.ignore_moot()?;
    Ok(shown)
}

/// Answers a press on an offer whose battle was fought but couldn't be shown: tries to show that
/// result again, and tells it in a notification while Telegram still refuses.
async fn replay_unshown_result(
    bot: &ThrottledBot,
    query: &CallbackQuery,
    unshown_battles: &UnshownBattleResults,
    target: &DeletionTarget,
    result: UnshownBattleResult,
) -> anyhow::Result<ShownIn> {
    let params = callbacks::get_params_for_message_edit(query).map_err(|e| anyhow!(e))?;
    let mut answer = bot.answer_callback_query(query.id.clone());
    let shown = callbacks::edit_message_text_with_keyboard(bot, params, result.text, None)
        .await
        .fall_back_to_notification(&mut answer, &result.alert)?;
    if shown == ShownIn::Message {
        metrics::FLOOD_WAIT_ANSWERS.record(FloodWaitAnswer::ResultShownLater);
        unshown_battles.forget(target).await
            .unwrap_or_else(|e| tracing::error!(error = flat!(e), "couldn't forget a battle result that is shown now"));
    }
    answer.await.ignore_moot()?;
    Ok(shown)
}

/// The offer's message, as its self-destruction addresses it.
fn offer_message(query: &CallbackQuery) -> Option<DeletionTarget> {
    query.message.as_ref()
        .map(|message| DeletionTarget::ChatMessage {
            chat_id: TelegramChatId::from(message.chat().id),
            message_id: TelegramMessageId::from(message.id()),
        })
        .or_else(|| query.inline_message_id.clone()
            .map(|id| DeletionTarget::InlineMessage(InlineMessageId::new(id))))
}

async fn keep_offer_message(self_destruction: &SelfDestructionService, query: &CallbackQuery) {
    match (query.message.as_ref(), query.inline_message_id.as_ref()) {
        (Some(message), _) => self_destruction.cancel_message(message.chat().id, message.id()).await,
        (None, Some(inline_message_id)) =>
            self_destruction.cancel_inline(InlineMessageId::new(inline_message_id.clone())).await,
        (None, None) => {},
    }
}

#[cfg(test)]
mod tests {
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
    use super::{replay_unshown_result, show_battle_outcome};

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
}
