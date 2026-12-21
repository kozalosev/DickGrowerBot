#[cfg(test)]
#[path = "tests/language.rs"]
mod tests;

use std::borrow::Cow;
use autometrics::autometrics;
use anyhow::anyhow;
use rust_i18n::t;
use teloxide::macros::BotCommands;
use teloxide::payloads::SendMessageSetters;
use teloxide::prelude::{CallbackQuery, Message, UserId};
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, ReplyMarkup};
use crate::errors::moot::IgnoreMoot;
use crate::errors::unreachable::is_failure;
use crate::commands::{CommandToggles, MenuScope, PublishedCommands};
use crate::config::ThrottledBot;
use crate::metrics::RejectionReason;
use crate::{check_invoked_by_owner_and_get_answer_params, reply_html};
use crate::domain::primitives::chat::{ChatIdFull, ChatIdPartiality, ChatIdSource, TelegramChatId, TelegramChatInstanceId};
use crate::domain::primitives::{LanguageCode, SupportedLanguage};
use crate::handlers::{reply_html, HandlerDeps, HandlerResult};
use crate::handlers::utils::{callbacks, is_chat_admin};
use crate::handlers::utils::callbacks::{CallbackDataWithPrefix, InvalidCallbackData, InvalidCallbackDataBuilder};
use crate::metrics;
use crate::users::{LanguageService, UserServiceClient};

#[derive(BotCommands, Clone)]
#[command(rename_rule = "lowercase")]
pub enum LanguageCommands {
    #[command(description = "language")]
    Language(String),
    Lang(String),
}

impl PublishedCommands for LanguageCommands {
    /// In a private chat it sets the user's own language, kept by the user-service, so it needs
    /// that integration. For a group's administrators it sets the chat's language, kept in the
    /// bot's own database, so it is always available.
    fn is_published(&self, scope: MenuScope, toggles: &CommandToggles) -> bool {
        match scope {
            MenuScope::Private => toggles.personal_language_enabled,
            MenuScope::Group => false,
            MenuScope::Admins => true,
        }
    }
}

impl LanguageCommands {
    fn into_arg(self) -> String {
        match self {
            LanguageCommands::Language(arg) | LanguageCommands::Lang(arg) => arg,
        }
    }
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn language_cmd_handler(
    bot: ThrottledBot,
    msg: Message,
    cmd: LanguageCommands,
    language_service: LanguageService,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { lang_resolver, .. } = deps;
    let lang_code = lang_resolver.execute().await;
    let from_id = msg.from.as_ref()
        .ok_or(anyhow!("unexpected absence of a FROM field"))?
        .id;
    let arg = cmd.into_arg();

    if msg.chat.is_private() {
        metrics::CMD_LANGUAGE.personal().invoked();
        handle_personal_language(bot, msg, from_id, &arg, language_service, &lang_code).await
    } else {
        metrics::CMD_LANGUAGE.chat().invoked();
        handle_chat_language(bot, msg, from_id, &arg, language_service, &lang_code).await
    }
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0, uid = from_id.0, lang_code = %lang_code))]
async fn handle_personal_language(
    bot: ThrottledBot,
    msg: Message,
    from_id: UserId,
    arg: &str,
    ls: LanguageService,
    lang_code: &LanguageCode,
) -> HandlerResult {
    if !ls.user_service_enabled() {
        metrics::CMD_LANGUAGE_REJECTED.rejected(RejectionReason::FeatureDisabled);
        reply_html!(bot, msg, t!("commands.language.errors.unavailable", locale = lang_code));
        return Ok(());
    }
    if arg.trim().is_empty() {
        let keyboard = build_language_keyboard(LanguageScope::User, from_id, lang_code);
        reply_html(&bot, &msg, t!("commands.language.prompt", locale = lang_code))
            .reply_markup(ReplyMarkup::InlineKeyboard(keyboard))
            .await?;
    } else if let Some(lang) = parse_language_arg(arg) {
        let text = apply_user_language(&ls, from_id, lang, lang_code).await?.to_string();
        reply_html!(bot, msg, text);
    } else {
        metrics::CMD_LANGUAGE_REJECTED.rejected(RejectionReason::InvalidArgument);
        reply_html!(bot, msg, t!("commands.language.errors.unsupported", locale = lang_code));
    }
    Ok(())
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0, uid = from_id.0, lang_code = %lang_code))]
async fn handle_chat_language(
    bot: ThrottledBot,
    msg: Message,
    from_id: UserId,
    arg: &str,
    ls: LanguageService,
    lang_code: &LanguageCode,
) -> HandlerResult {
    if !is_chat_admin(&bot, &msg, from_id).await? {
        metrics::CMD_LANGUAGE_REJECTED.rejected(RejectionReason::AdminsOnly);
        reply_html!(bot, msg, t!("commands.language.errors.admins_only", locale = lang_code));
        return Ok(());
    }
    let chat_id: ChatIdPartiality = msg.chat.id.into();
    if arg.trim().is_empty() {
        let keyboard = build_language_keyboard(LanguageScope::Chat, from_id, lang_code);
        reply_html(&bot, &msg, t!("commands.language.chat.prompt", locale = lang_code))
            .reply_markup(ReplyMarkup::InlineKeyboard(keyboard))
            .await?;
    } else if let Some(lang) = parse_language_arg(arg) {
        let text = apply_chat_language(&ls, &chat_id, Some(lang), lang_code).await?;
        reply_html!(bot, msg, text);
    } else {
        metrics::CMD_LANGUAGE_REJECTED.rejected(RejectionReason::InvalidArgument);
        reply_html!(bot, msg, t!("commands.language.errors.unsupported", locale = lang_code));
    }
    Ok(())
}

pub fn callback_filter(query: CallbackQuery) -> bool {
    LanguageCallbackData::check_prefix(query)
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = ?crate::handlers::cq_chat_id(&query), uid = query.from.id.0, lang_code = tracing::field::Empty))]
pub async fn language_callback_handler(
    bot: ThrottledBot,
    query: CallbackQuery,
    language_service: LanguageService,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { lang_resolver, .. } = deps;
    let lang_code = lang_resolver.execute().await;
    let data = LanguageCallbackData::parse(&query)?;
    let answer = check_invoked_by_owner_and_get_answer_params!(bot, query, data.uid,
        on_another_user = metrics::CMD_LANGUAGE_REJECTED.rejected(RejectionReason::AnotherUser));
    let edit_msg_params = callbacks::get_params_for_message_edit(&query)?;

    let text = match data.scope {
        LanguageScope::User => match data.selection {
            LanguageSelection::Set(lang) if language_service.user_service_enabled() =>
                apply_user_language(&language_service, data.uid, lang, &lang_code).await?,
            LanguageSelection::Set(_) => {
                metrics::CMD_LANGUAGE_REJECTED.rejected(RejectionReason::FeatureDisabled);
                t!("commands.language.errors.unavailable", locale = &lang_code)
            },
            // The personal picker never offers "Auto"; treat a stray one as unsupported input.
            LanguageSelection::Auto => {
                metrics::CMD_LANGUAGE_REJECTED.rejected(RejectionReason::InvalidArgument);
                t!("commands.language.errors.unsupported", locale = &lang_code)
            },
        },
        LanguageScope::Chat => {
            let chat_id: ChatIdPartiality = query.message.as_ref()
                .map(|m| ChatIdFull {
                    id: TelegramChatId::from(m.chat().id),
                    instance: TelegramChatInstanceId::new(query.chat_instance.clone()),
                }.to_partiality(ChatIdSource::default()))
                .ok_or(anyhow!("a chat-language callback without an attached message"))?;
            apply_chat_language(&language_service, &chat_id, data.selection.into_option(), &lang_code).await?
        }
    };

    callbacks::edit_message_text(&bot, edit_msg_params, text).await?;
    answer.await.ignore_moot()?;
    Ok(())
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(uid = uid.0, lang = %lang))]
async fn apply_user_language<'a, C: UserServiceClient>(
    ls: &LanguageService<C>,
    uid: UserId,
    lang: SupportedLanguage,
    current_lang: &LanguageCode,
) -> anyhow::Result<Cow<'a, str>> {
    let text = match ls.user(uid).await? {
        Some(_) => {
            let code = lang.to_string();
            ls.set_user_language(uid, &code).await?;
            metrics::CMD_LANGUAGE.personal().finished();
            t!("commands.language.success", locale = &code)
        }
        None => {
            metrics::CMD_LANGUAGE_REJECTED.rejected(RejectionReason::NotRegistered);
            t!("commands.language.not_registered", locale = current_lang)
        },
    };
    Ok(text)
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = %chat_id, lang = ?selection))]
async fn apply_chat_language<'a, C: UserServiceClient>(
    ls: &LanguageService<C>,
    chat_id: &ChatIdPartiality,
    selection: Option<SupportedLanguage>,
    current_lang: &LanguageCode,
) -> anyhow::Result<Cow<'a, str>> {
    ls.set_chat_language(chat_id, selection).await?;
    metrics::CMD_LANGUAGE.chat().finished();
    let text = match selection {
        Some(lang) => t!("commands.language.chat.success", locale = &lang),
        None => t!("commands.language.chat.reset", locale = current_lang),
    };
    Ok(text)
}

fn build_language_keyboard(scope: LanguageScope, uid: UserId, lang_code: &LanguageCode) -> InlineKeyboardMarkup {
    let mut rows: Vec<Vec<InlineKeyboardButton>> = SupportedLanguage::ALL.iter().map(|&lang| {
        let label = format!("{} {}", lang.flag(), lang.native_name());
        let data = LanguageCallbackData { scope, uid, selection: LanguageSelection::Set(lang) };
        vec![InlineKeyboardButton::callback(label, data.to_data_string())]
    }).collect();
    // Only the chat-wide picker can revert to per-user resolution.
    if scope == LanguageScope::Chat {
        let label = t!("commands.language.chat.auto_button", locale = lang_code);
        let data = LanguageCallbackData { scope, uid, selection: LanguageSelection::Auto };
        rows.push(vec![InlineKeyboardButton::callback(label, data.to_data_string())]);
    }
    InlineKeyboardMarkup::new(rows)
}

/// Parses a `/language` argument — a flag emoji or a language code (`ru`, `en-US`, `uk`, …) —
/// into a supported language. Returns `None` for anything we don't localize (so the caller can
/// report it). Both the flag and the code folding live on [`SupportedLanguage`]/[`LanguageCode`].
fn parse_language_arg(arg: &str) -> Option<SupportedLanguage> {
    let arg = arg.trim();
    SupportedLanguage::from_flag(arg)
        .or_else(|| LanguageCode::new(arg.to_owned()).as_supported_language())
}

#[derive(Clone, Copy, PartialEq, Eq, derive_more::Display)]
#[cfg_attr(test, derive(Debug))]
enum LanguageScope {
    #[display("u")]
    User,
    #[display("c")]
    Chat,
}

#[derive(Clone, Copy, derive_more::Display)]
enum LanguageSelection {
    /// Revert to per-user resolution (chat scope only).
    #[display("auto")]
    Auto,
    #[display("{_0}")]
    Set(SupportedLanguage),
}

impl LanguageSelection {
    fn into_option(self) -> Option<SupportedLanguage> {
        match self {
            LanguageSelection::Auto => None,
            LanguageSelection::Set(lang) => Some(lang),
        }
    }
}

/// Callback payload of the language picker. The wire format is `lang:<u|c>:<uid>:<code|auto>`:
/// `scope` distinguishes the personal (`u`) from the chat-wide (`c`) setting, `uid` is the invoker
/// (checked on press), and the selection is either a language code or `auto` (chat reset).
#[derive(derive_more::Display)]
#[display("{scope}:{uid}:{selection}")]
pub struct LanguageCallbackData {
    scope: LanguageScope,
    uid: UserId,
    selection: LanguageSelection,
}

impl CallbackDataWithPrefix for LanguageCallbackData {
    fn prefix() -> &'static str {
        "lang"
    }
}

impl TryFrom<String> for LanguageCallbackData {
    type Error = InvalidCallbackData;

    fn try_from(data: String) -> Result<Self, Self::Error> {
        let err = InvalidCallbackDataBuilder(&data);
        let mut parts = data.as_str().split(':');
        let scope = match parts.next().ok_or_else(|| err.missing_part("scope"))? {
            "u" => LanguageScope::User,
            "c" => LanguageScope::Chat,
            _ => return Err(err.split_err()),
        };
        let uid = callbacks::parse_part(&mut parts, &err, "uid").map(UserId)?;
        let selection = match parts.next().ok_or_else(|| err.missing_part("selection"))? {
            "auto" => LanguageSelection::Auto,
            code => LanguageSelection::Set(code.parse().map_err(|_| err.split_err())?),
        };
        Ok(Self { scope, uid, selection })
    }
}
