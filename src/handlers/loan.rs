#[cfg(test)]
#[path = "tests/loan.rs"]
mod tests;

use anyhow::anyhow;
use derive_more::Display;
use rust_i18n::t;
use teloxide::macros::BotCommands;
use teloxide::prelude::{CallbackQuery, Message, UserId};
use teloxide::requests::Requester;
use teloxide::types::ReplyMarkup;
use callbacks::{EditMessageReqParamsKind, InvalidCallbackData};
use crate::errors::flood::FallBackToAlert;
use crate::errors::moot::IgnoreMoot;
use crate::config::ThrottledBot;

use crate::metrics::RejectionReason;
use crate::{check_invoked_by_owner_and_get_answer_params, metrics, reply_html_ephemeral, repo};
use crate::config::{AppConfig, MessageGroup};
use crate::domain::objects::Loan;
use crate::domain::primitives::{Debt, FloatPercentage, LanguageCode, PayoutRatio, UserId as DomainUserId};
use domain_types::literal;
use crate::domain::primitives::chat::{ChatIdPartiality, InlineMessageId};
use crate::errors::flat::flat;
use crate::errors::unreachable::is_failure;
use crate::handlers::{CallbackButton, FromRefs, HandlerDeps, HandlerImplResult, HandlerResult, reply_html};
use crate::handlers::utils::try_resolve_chat_id;
use crate::handlers::utils::callbacks;
use crate::handlers::utils::callbacks::{CallbackDataWithPrefix, InvalidCallbackDataBuilder};
use crate::localization::LocalizedText;
use crate::instrumentation::{autometrics, span};

#[derive(BotCommands, Clone)]
#[command(rename_rule = "lowercase")]
pub enum LoanCommands {
    #[command(description = "loan")]
    Loan,
    Borrow,
}

#[autometrics(error_if = is_failure)]
#[span(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn loan_cmd_handler(
    bot: ThrottledBot,
    msg: Message,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { repos, config, self_destruction, lang_resolver } = deps;
    let lang_code = lang_resolver.execute().await;
    metrics::CMD_LOAN_COUNTER.invoked.chat.inc();

    let from = msg.from.as_ref().ok_or(anyhow!("unexpected absence of a FROM field"))?;
    let chat_id = msg.chat.id.into();
    let from_refs = FromRefs(from, &chat_id);

    let result = loan_impl(&repos, from_refs, config, &lang_code).await?;
    let markup = result.keyboard().map(ReplyMarkup::InlineKeyboard);

    reply_html_ephemeral!(bot, msg, result.text(), self_destruction, MessageGroup::Application, lang_code,
        reply_markup = markup);
    Ok(())
}

pub(crate) async fn loan_impl(
    repos: &repo::Repositories,
    from_refs: FromRefs<'_>,
    config: AppConfig,
    lang_code: &LanguageCode,
) -> anyhow::Result<HandlerImplResult<LoanCallbackData>> {
    let (from, chat_id_part) = (from_refs.0, from_refs.1);
    let chat_id_kind = chat_id_part.kind();

    let active_debt = repos.loans.get_active_loan(DomainUserId::from(from), &chat_id_kind)
        .await?
        .map(|Loan { debt, .. }| debt);
    if let Some(debt) = active_debt
        && !config.features.multiple_loans
    {
        metrics::CMD_LOAN_REJECTED.rejected(RejectionReason::Debt);
        return Ok(HandlerImplResult::OnlyText(left_to_pay(debt, lang_code)))
    }

    if config.loan_payout_ratio <= 0.0 || config.loan_payout_ratio >= 1.0 {
        metrics::CMD_LOAN_REJECTED.rejected(RejectionReason::FeatureDisabled);
        let err_text = t!("errors.feature_disabled", locale = lang_code).into_owned();
        return Ok(HandlerImplResult::OnlyText(err_text))
    }

    let length = repos.dicks.fetch_length(DomainUserId::from(from), &chat_id_kind).await?;
    if length >= 0 {
        metrics::CMD_LOAN_REJECTED.rejected(RejectionReason::PositiveLength);
        let err_text = active_debt
            .map(|debt| left_to_pay(debt, lang_code))
            .unwrap_or_else(|| t!("commands.loan.errors.positive_length", locale = lang_code).into_owned());
        return Ok(HandlerImplResult::OnlyText(err_text))
    }

    let debt = Debt::new(length.unsigned_abs());
    let payout_percentage = FloatPercentage::from(config.loan_payout_ratio).to_string();
    let confirmation = t!("commands.loan.confirmation.text", locale = lang_code,
        debt = debt, payout_percentage = payout_percentage);
    let text = match active_debt {
        Some(active_debt) => {
            let total = t!("commands.loan.confirmation.total_debt", locale = lang_code, total = active_debt + debt);
            format!("{confirmation}\n\n{total}")
        }
        None => confirmation.into_owned(),
    };

    let btn_agree = CallbackButton::new(
        t!("commands.loan.confirmation.buttons.agree", locale = lang_code).into_owned(),
        LoanCallbackData {
            uid: from.id,
            action: LoanCallbackAction::Confirmed {
                value: debt,
                payout_ratio: config.loan_payout_ratio
            }
        }
    );
    let btn_disagree = CallbackButton::new(
        t!("commands.loan.confirmation.buttons.disagree", locale = lang_code).into_owned(),
        LoanCallbackData {
            uid: from.id,
            action: LoanCallbackAction::Refused
        }
    );
    Ok(HandlerImplResult::WithKeyboard {
        text,
        buttons: vec![btn_agree, btn_disagree]
    })
}

pub fn callback_filter(query: CallbackQuery) -> bool {
    LoanCallbackData::check_prefix(query)
}

#[autometrics(error_if = is_failure)]
#[span(skip_all, fields(chat_id = ?crate::handlers::cq_chat_id(&query), uid = query.from.id.0, lang_code = tracing::field::Empty))]
pub async fn loan_callback_handler(
    bot: ThrottledBot,
    query: CallbackQuery,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { repos, config, self_destruction, lang_resolver } = deps;
    let lang_code = lang_resolver.execute().await;
    let data = LoanCallbackData::parse(&query)?;
    let mut answer = check_invoked_by_owner_and_get_answer_params!(bot, query, data.uid,
        on_another_user = metrics::CMD_LOAN_REJECTED.rejected(RejectionReason::AnotherUser));

    let edit_msg_params = callbacks::get_params_for_message_edit(&query)?;
    // Whatever the answer is, the message stops being an application the moment it gets one, and
    // its outcome is kept like any other event.
    match &edit_msg_params {
        EditMessageReqParamsKind::Chat(chat_id, message_id) =>
            self_destruction.cancel_message(*chat_id, *message_id).await,
        EditMessageReqParamsKind::Inline { inline_message_id, .. } =>
            self_destruction.cancel_inline(InlineMessageId::new(inline_message_id.clone())).await,
    };
    match data.action {
        LoanCallbackAction::Confirmed { .. } if config.loan_payout_ratio.is_zero() => {
            metrics::CMD_LOAN_REJECTED.rejected(RejectionReason::FeatureDisabled);
            answer.show_alert.replace(true);
            answer.text.replace(t!("errors.feature_disabled", locale = &lang_code).into_owned());
        }
        LoanCallbackAction::Confirmed { value: debt, payout_ratio } if payout_ratio == config.loan_payout_ratio => {
            match edit_msg_params {
                EditMessageReqParamsKind::Chat(chat_id, message_id) => {
                    let borrow_result = repos.loans.borrow(data.uid.into(), &chat_id.into(), debt).await?;
                    let updated_text = borrow_result_to_text(borrow_result, &lang_code);
                    bot.edit_message_text(chat_id, message_id, updated_text.clone())
                        .await.ignore_moot()
                        .fall_back_to_alert(&mut answer, &updated_text)?;
                }
                EditMessageReqParamsKind::Inline { chat_instance, inline_message_id } => {
                    let maybe_chat_id = try_resolve_chat_id(&inline_message_id)
                        // normally, it should be always enabled but let's keep it here for now, just in case
                        .filter(|_| config.features.chats_merging);
                    let chat_id: ChatIdPartiality = if let Some(chat_id) = maybe_chat_id {
                        repos.chats.get_chat(chat_id.into())
                            .await?
                            .and_then(|c| c.try_into().ok())
                            .unwrap_or_else(|| chat_instance.into())
                    } else {
                        chat_instance.into()
                    };

                    let borrow_result = repos.loans.borrow(data.uid.into(), &chat_id.kind(), debt).await?;
                    let updated_text = borrow_result_to_text(borrow_result, &lang_code);
                    bot.edit_message_text_inline(inline_message_id, updated_text.clone())
                        .await.ignore_moot()
                        .fall_back_to_alert(&mut answer, &updated_text)?;
                }
            }
        }
        LoanCallbackAction::Confirmed { .. } => {
            metrics::CMD_LOAN_REJECTED.rejected(RejectionReason::PayoutRatioChanged);
            let updated_text = t!("commands.loan.callback.payout_ratio_changed", locale = &lang_code);
            callbacks::edit_message_text(&bot, edit_msg_params, updated_text).await?;
        }
        LoanCallbackAction::Refused => {
            let updated_text = t!("commands.loan.callback.refused", locale = &lang_code);
            match edit_msg_params {
                EditMessageReqParamsKind::Chat(chat_id, message_id) => {
                    let unable_to_delete_message = bot.delete_message(chat_id, message_id).await
                        .ignore_moot()
                        .inspect_err(|e| tracing::error!(error = flat!(e), "couldn't delete the loan request message"))
                        .is_err();
                    if unable_to_delete_message {
                        bot.edit_message_text(chat_id, message_id, updated_text)
                            .await.ignore_moot()?;
                    }
                }
                EditMessageReqParamsKind::Inline { inline_message_id, .. } => {
                    bot.edit_message_text_inline(inline_message_id, updated_text)
                        .await.ignore_moot()?;
                }
            }
        }
    }

    answer.await.ignore_moot()?;
    Ok(())
}

fn left_to_pay(debt: Debt, lang_code: &LanguageCode) -> String {
    t!("commands.loan.debt", locale = lang_code, debt = debt).into_owned()
}

fn borrow_result_to_text(borrow_result: repo::BorrowResult, lang_code: &LanguageCode) -> LocalizedText {
    match borrow_result {
        repo::BorrowResult::Granted => {
            metrics::CMD_LOAN_COUNTER.finished.inc();
            t!("commands.loan.callback.success", locale = lang_code)
        }
        // the user might have got a positive length between the loan application and the button click
        repo::BorrowResult::NotEligible => {
            metrics::CMD_LOAN_REJECTED.rejected(RejectionReason::PositiveLength);
            t!("commands.loan.errors.positive_length", locale = lang_code)
        },
    }
}

#[derive(Display)]
#[display("{uid}:{action}")]
pub(crate) struct LoanCallbackData {
    uid: UserId,
    action: LoanCallbackAction
}

#[derive(Display)]
#[cfg_attr(test, derive(PartialEq, Debug))]
pub(crate) enum LoanCallbackAction {
    #[display("confirmed:{value}:{payout_ratio}")]
    Confirmed { value: Debt, payout_ratio: PayoutRatio },
    #[display("refused")]
    Refused
}

impl CallbackDataWithPrefix for LoanCallbackData {
    fn prefix() -> &'static str {
        "loan"
    }
}

impl TryFrom<String> for LoanCallbackData {
    type Error = InvalidCallbackData;

    fn try_from(data: String) -> Result<Self, Self::Error> {
        let err = InvalidCallbackDataBuilder(&data);
        let mut parts = data.as_str().split(':');
        let uid = callbacks::parse_part(&mut parts, &err, "uid").map(UserId)?;
        let action = parts.next()
            .ok_or_else(|| err.missing_part("action"))?;
        let action = match action {
            "confirmed" => {
                let value = callbacks::parse_part(&mut parts, &err, "value")?;
                let payout_ratio = match callbacks::parse_part(&mut parts, &err, "payout_ratio") {
                    Ok(ratio) => ratio,
                    // for backward compatibility; zero ratio disables the loans completely,
                    // so this value is out of possible ones, thus either the "rate changed" or
                    // "feature disabled" message will always be sent.
                    Err(InvalidCallbackData::MissingPart { .. }) => literal!(PayoutRatio = 0.0),
                    Err(e) => return Err(e)
                };
                LoanCallbackAction::Confirmed { value, payout_ratio }
            }
            "refused" => LoanCallbackAction::Refused,
            _ => return Err(err.split_err())
        };
        Ok(Self { uid, action })
    }
}
