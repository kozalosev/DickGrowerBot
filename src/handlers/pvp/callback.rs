#[cfg(test)]
#[path = "tests/callback.rs"]
mod tests;

use anyhow::anyhow;
use derive_more::Constructor;
use rust_i18n::t;
use teloxide::payloads::AnswerCallbackQuerySetters;
use teloxide::requests::Requester;
use teloxide::types::{CallbackQuery, UserId as TeloxideUserId};
use crate::metrics;
use crate::config::ThrottledBot;
use crate::domain::primitives::{LanguageCode, LocalizedText, TrKey};
use crate::domain::primitives::chat::{ChatIdPartiality, InlineMessageId, TelegramChatId, TelegramMessageId};
use crate::errors::flat::flat;
use crate::errors::flood::{FallBackToAlert, FloodWaitAnswer, ShownIn};
use crate::errors::moot::IgnoreMoot;
use crate::errors::unreachable::is_failure;
use crate::handlers::{send_error_callback_answer, utils, HandlerDeps, HandlerResult};
use crate::handlers::utils::callbacks;
use crate::handlers::utils::callbacks::CallbackDataWithPrefix;
use crate::handlers::utils::SelfDestructionService;
use crate::metrics::RejectionReason;
use crate::repo::{DeletionTarget, UnshownBattleResult, UnshownBattleResults};
use crate::instrumentation::{autometrics, span};
use super::battle::{pvp_impl_attack, BattleOutcome, BattleParams};
use super::locks::BattleLocks;
use super::shared::{BattleAction, BattleCallbackData, OfferSide};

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
    let chat_id = offer_chat(&query, config.features.chats_merging);
    let callback_data = BattleCallbackData::parse(&query)?;
    let offer = Offer::new(bot, query);

    if let Some(rejection) = wrong_presser(&callback_data, offer.query.from.id) {
        return offer.reject(rejection).await
    }
    let Some(_battle_guard) = battle_locker.try_lock(callback_data.offer_key()).await else {
        let rejection = Rejection::new(RejectionReason::AlreadyInProgress, "commands.pvp.errors.battle_already_in_progress");
        return offer.reject(rejection).await
    };

    let unshown_battles = repos.unshown_battles.clone();
    let state = offer.load_state(&battle_locker, &unshown_battles).await?;
    let shown = match decide(callback_data.action, state) {
        OfferPress::Rejected(rejection) => return offer.reject(rejection).await,
        OfferPress::Refuse => {
            let side = if callback_data.initiator == offer.query.from.id {
                OfferSide::Initiator
            } else {
                OfferSide::Opponent
            };
            let text = refusal_text(side, &offer.query, &lang_code);
            offer.refuse(&battle_locker, text).await?;
            metrics::PVP_OFFERS_CALLED_OFF.record(side);
            self_destruction.count_as_warned(&offer.query).await;
            return Ok(())
        },
        OfferPress::Replay(result) => offer.replay(&unshown_battles, result).await?,
        OfferPress::Fight => {
            let params = BattleParams {
                repos,
                features: config.features.pvp,
                lang_code,
                chat_id,
            };
            let acceptor = offer.query.from.clone().into();
            let outcome = pvp_impl_attack(params, callback_data.initiator, acceptor, callback_data.bet).await?;
            metrics::CMD_PVP_COUNTER.inline.inc();
            offer.show_outcome(&unshown_battles, outcome).await?
        },
    };
    // An outcome on the message is a record of itself, not an offer waiting to expire.
    if shown == ShownIn::Message {
        offer.keep(&self_destruction).await;
    }
    Ok(())
}

/// Why a press does nothing, and the key of what to tell the user.
#[derive(Constructor)]
#[cfg_attr(test, derive(Debug, PartialEq))]
struct Rejection {
    reason: RejectionReason,
    key: TrKey,
}

/// What is known about an offer when its button is pressed.
struct OfferState {
    refused: bool,
    unshown: Option<UnshownBattleResult>,
}

/// What a press on an offer's button leads to.
#[cfg_attr(test, derive(Debug, PartialEq))]
enum OfferPress {
    Rejected(Rejection),
    Replay(UnshownBattleResult),
    Refuse,
    Fight,
}

/// A refused offer is over, and a fought battle can't be called off, so both go before the button.
fn decide(action: BattleAction, state: OfferState) -> OfferPress {
    match state {
        OfferState { refused: true, .. } => OfferPress::Rejected(
            Rejection::new(RejectionReason::Withdrawn, "commands.pvp.errors.already_refused")),
        OfferState { unshown: Some(result), .. } => OfferPress::Replay(result),
        _ => match action {
            BattleAction::Accept => OfferPress::Fight,
            BattleAction::Refuse => OfferPress::Refuse,
        },
    }
}

/// Why the button isn't for this user; `None` if it is.
fn wrong_presser(data: &BattleCallbackData, presser: TeloxideUserId) -> Option<Rejection> {
    let is_initiator = data.initiator == presser;
    match data.action {
        BattleAction::Accept if is_initiator =>
            Some(Rejection::new(RejectionReason::SamePerson, "commands.pvp.errors.same_person")),
        BattleAction::Accept if data.opponent.is_some_and(|opponent| opponent != presser) =>
            Some(Rejection::new(RejectionReason::AnotherUser, "commands.pvp.errors.not_for_you")),
        BattleAction::Refuse if !is_initiator && data.opponent.is_none_or(|opponent| opponent != presser) =>
            Some(Rejection::new(RejectionReason::AnotherUser, "inline.callback.errors.another_user")),
        _ => None,
    }
}

/// What the offer turns into: the initiator withdrew it, or the opponent declined.
fn refusal_text(side: OfferSide, query: &CallbackQuery, lang_code: &LanguageCode) -> LocalizedText {
    let name = utils::get_full_name(&query.from).escaped();
    match side {
        OfferSide::Initiator => t!("commands.pvp.results.withdrawn", locale = lang_code, name = name),
        OfferSide::Opponent => t!("commands.pvp.results.declined", locale = lang_code, name = name),
    }
}

/// An offer whose button was pressed.
struct Offer {
    bot: ThrottledBot,
    query: CallbackQuery,
    /// The offer's message, as its self-destruction addresses it.
    target: Option<DeletionTarget>,
}

impl Offer {
    fn new(bot: ThrottledBot, query: CallbackQuery) -> Self {
        let target = offer_message(&query);
        Self { bot, query, target }
    }

    async fn load_state(
        &self,
        battle_locker: &BattleLocks,
        unshown_battles: &UnshownBattleResults,
    ) -> anyhow::Result<OfferState> {
        let Some(target) = &self.target else {
            return Ok(OfferState { refused: false, unshown: None })
        };
        let refused = battle_locker.is_refused(target).await;
        let unshown = if refused { None } else { unshown_battles.get(target).await? };
        Ok(OfferState { refused, unshown })
    }

    /// Counts the rejection and tells the user about it.
    async fn reject(self, rejection: Rejection) -> HandlerResult {
        metrics::CMD_PVP_REJECTED.rejected(rejection.reason);
        send_error_callback_answer(self.bot, self.query, rejection.key).await
    }

    /// Puts the refusal on the offer's message, which takes the buttons away. Where Telegram doesn't let
    /// the bot edit the message, the offer stands.
    async fn refuse(&self, battle_locker: &BattleLocks, text: LocalizedText) -> HandlerResult {
        let params = callbacks::get_params_for_message_edit(&self.query)?;
        callbacks::edit_message_text_with_keyboard(&self.bot, params, text, None).await?;
        if let Some(target) = &self.target {
            battle_locker.remember_refusal(target).await;
        }
        self.bot.answer_callback_query(self.query.id.clone()).await.ignore_moot()?;
        Ok(())
    }

    /// Shows the outcome on the offer's message, or in the answer to the query where Telegram doesn't
    /// let the bot edit the message. A fought battle shown in the answer is remembered, so the next
    /// press shows it again instead of fighting another one.
    async fn show_outcome(
        &self,
        unshown_battles: &UnshownBattleResults,
        outcome: BattleOutcome,
    ) -> anyhow::Result<ShownIn> {
        let params = callbacks::get_params_for_message_edit(&self.query).map_err(|e| anyhow!(e))?;
        let mut answer = self.bot.answer_callback_query(self.query.id.clone());
        let shown = match outcome {
            BattleOutcome::Fought(result) => {
                let shown = callbacks::edit_message_text_with_keyboard(&self.bot, params, result.text.clone(), None)
                    .await
                    .fall_back_to_alert(&mut answer, &result.alert)?;
                if shown == ShownIn::Answer && let Some(target) = &self.target {
                    unshown_battles.store(target, &result).await
                        .unwrap_or_else(|e| tracing::error!(error = flat!(e), "couldn't remember a battle result that wasn't shown"));
                }
                shown
            },
            BattleOutcome::InitiatorShort(text) =>
                callbacks::edit_message_text_with_keyboard(&self.bot, params, text.clone(), None)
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
    async fn replay(
        &self,
        unshown_battles: &UnshownBattleResults,
        result: UnshownBattleResult,
    ) -> anyhow::Result<ShownIn> {
        let params = callbacks::get_params_for_message_edit(&self.query).map_err(|e| anyhow!(e))?;
        let mut answer = self.bot.answer_callback_query(self.query.id.clone());
        let shown = callbacks::edit_message_text_with_keyboard(&self.bot, params, result.text, None)
            .await
            .fall_back_to_notification(&mut answer, &result.alert)?;
        if shown == ShownIn::Message && let Some(target) = &self.target {
            metrics::FLOOD_WAIT_ANSWERS.record(FloodWaitAnswer::ResultShownLater);
            unshown_battles.forget(target).await
                .unwrap_or_else(|e| tracing::error!(error = flat!(e), "couldn't forget a battle result that is shown now"));
        }
        answer.await.ignore_moot()?;
        Ok(shown)
    }

    /// Calls off the self-destruction of the message.
    async fn keep(&self, self_destruction: &SelfDestructionService) {
        match (self.query.message.as_ref(), self.query.inline_message_id.as_ref()) {
            (Some(message), _) => self_destruction.cancel_message(message.chat().id, message.id()).await,
            (None, Some(inline_message_id)) =>
                self_destruction.cancel_inline(InlineMessageId::new(inline_message_id.clone())).await,
            (None, None) => {},
        }
    }
}

/// The chat of the offer. For an inline message it is decoded from its id while the merging is on.
fn offer_chat(query: &CallbackQuery, chats_merging: bool) -> ChatIdPartiality {
    query.message.as_ref()
        .map(|msg| msg.chat().id)
        .map(TelegramChatId::from)
        .or_else(|| chats_merging
            .then_some(query.inline_message_id.as_ref())
            .flatten()
            .and_then(|msg_id| utils::try_resolve_chat_id(msg_id))
        )
        .map(ChatIdPartiality::from)
        .unwrap_or(ChatIdPartiality::from(query.chat_instance.clone()))
}

fn offer_message(query: &CallbackQuery) -> Option<DeletionTarget> {
    query.message.as_ref()
        .map(|message| DeletionTarget::ChatMessage {
            chat_id: TelegramChatId::from(message.chat().id),
            message_id: TelegramMessageId::from(message.id()),
        })
        .or_else(|| query.inline_message_id.clone()
            .map(|id| DeletionTarget::InlineMessage(InlineMessageId::new(id))))
}
