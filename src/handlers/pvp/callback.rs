#[cfg(test)]
#[path = "tests/callback.rs"]
mod tests;

use anyhow::anyhow;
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
use crate::instrumentation::{autometrics, span};
use super::battle::{pvp_impl_attack, BattleOutcome, BattleParams};
use super::shared::BattleCallbackData;

pub fn callback_filter(query: CallbackQuery) -> bool {
    BattleCallbackData::check_prefix(query)
}

#[autometrics(error_if = is_failure)]
#[span(skip_all, fields(chat_id = ?crate::handlers::cq_chat_id(&query), uid = query.from.id.0, lang_code = tracing::field::Empty))]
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
