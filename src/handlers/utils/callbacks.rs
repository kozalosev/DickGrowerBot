#[cfg(test)]
#[path = "tests/callbacks.rs"]
mod tests;

use std::future::IntoFuture;
use std::str::{FromStr, Split};
use std::sync::Arc;
use anyhow::Context;
use derive_more::{Display, Error};
use futures::future::join;
use futures::TryFutureExt;
use ParseMode::Html;
use rust_i18n::t;
use teloxide::payloads::{EditMessageTextInlineSetters, EditMessageTextSetters};
use teloxide::prelude::ChatId;
use teloxide::requests::Requester;
use teloxide::types::{CallbackQuery, InlineKeyboardMarkup, MessageId, ParseMode, UserId};
use teloxide::RequestError;
use crate::errors::moot::IgnoreMoot;
use crate::config::ThrottledBot;
use crate::domain::primitives::chat::ChatIdKind;
use crate::domain::primitives::LanguageCode;
use super::disabled_link_preview;

#[derive(Clone, Debug, Display, Error)]
pub enum InvalidCallbackData {
    NoData,
    #[display("WrongPrefix(data={data}, prefix={prefix})")]
    WrongPrefix { data: String, prefix: String },
    #[display("SplitError(data={data})")]
    SplitError { data: String },
    #[display("MissingPart(data={data}, part={part})")]
    MissingPart { data: String, part: String },
    #[display("InvalidFormat(data={data}, error={error})")]
    InvalidFormat { data: String, error: Arc<dyn std::error::Error + Send + Sync> },
}

/// What a button of ours carries, for the handler to unwrap.
pub type ParsedCallback<T> = Result<T, InvalidCallbackData>;

/// Type for new fields which is not present in old messages.
#[derive(Clone, Display)]
pub enum NewLayoutValue<T> {
    Some(T),

    // may appear in case of re-serialization of an old deserialized message
    #[display("OLDVER")]
    None
}

impl <T> From<Option<T>> for NewLayoutValue<T> {
    fn from(value: Option<T>) -> Self {
        match value {
            None => NewLayoutValue::None,
            Some(x) => NewLayoutValue::Some(x)
        }
    }
}

pub struct InvalidCallbackDataBuilder<'a, T: ToString>(pub &'a T);

impl <'a, T: ToString> InvalidCallbackDataBuilder<'a, T> {
    pub fn split_err(&self) -> InvalidCallbackData {
        InvalidCallbackData::SplitError {
            data: self.0.to_string()
        }
    }

    pub fn wrong_prefix(&self, prefix: impl ToString) -> InvalidCallbackData {
        InvalidCallbackData::WrongPrefix {
            data: self.0.to_string(),
            prefix: prefix.to_string()
        }
    }

    pub fn missing_part(&self, part: &str) -> InvalidCallbackData {
        InvalidCallbackData::MissingPart {
            data: self.0.to_string(),
            part: part.to_owned()
        }
    }

    pub fn parsing_err(&self, err: impl std::error::Error + Send + Sync + 'static) -> InvalidCallbackData {
        InvalidCallbackData::InvalidFormat {
            data: self.0.to_string(),
            error: Arc::new(err)
        }
    }
}

pub trait CallbackDataWithPrefix<E = InvalidCallbackData>: TryFrom<String, Error = E> + std::fmt::Display
    where E: std::error::Error + Send + Sync + 'static
{
    fn prefix() -> &'static str;
    
    /// `None` for a button of another kind. Data of this kind that can't be read stays an error, so
    /// that the press doesn't go on to the other branches.
    fn from_press(query: CallbackQuery) -> Option<ParsedCallback<Self>> {
        match Self::parse(&query) {
            Err(InvalidCallbackData::NoData | InvalidCallbackData::WrongPrefix { .. }) => None,
            parsed => Some(parsed),
        }
    }

    fn parse(query: &CallbackQuery) -> Result<Self, InvalidCallbackData> {
        let data = query.data.as_ref().ok_or(InvalidCallbackData::NoData)?;
        Self::from_data_string(data)
    }

    fn from_data_string(data: &str) -> Result<Self, InvalidCallbackData> {
        let err = InvalidCallbackDataBuilder(&data);
        let value = match data.split_once(':') {
            Some((prefix, rest)) if prefix == Self::prefix() => Ok(rest.to_owned()),
            Some((prefix, _)) => Err(err.wrong_prefix(prefix)),
            None => Err(InvalidCallbackData::NoData)
        }?;
        Self::try_from(value).map_err(|e| err.parsing_err(e))
    }

    fn to_data_string(&self) -> String {
        format!("{}:{}", Self::prefix(), self)
    }
}

/// The callback data of a result that has no callback buttons. It has no values, so no button can
/// ever carry it.
pub enum NoCallbackData {}

impl std::fmt::Display for NoCallbackData {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {}
    }
}

impl TryFrom<String> for NoCallbackData {
    type Error = InvalidCallbackData;

    fn try_from(_: String) -> Result<Self, Self::Error> {
        Err(InvalidCallbackData::NoData)
    }
}

impl CallbackDataWithPrefix for NoCallbackData {
    fn prefix() -> &'static str {
        "none"
    }
}

#[derive(Clone, Debug)]
pub enum EditMessageReqParamsKind {
    Chat(ChatId, MessageId),
    Inline { chat_instance: String, inline_message_id: String },
}

#[allow(clippy::from_over_into)]
impl Into<ChatIdKind> for EditMessageReqParamsKind {
    fn into(self) -> ChatIdKind {
        match self {
            EditMessageReqParamsKind::Chat(chat_id, _) => chat_id.into(),
            EditMessageReqParamsKind::Inline { chat_instance, .. } => chat_instance.into(),
        }
    }
}

pub fn get_params_for_message_edit(q: &CallbackQuery) -> Result<EditMessageReqParamsKind, &'static str> {
    q.message.as_ref()
        .map(|m| EditMessageReqParamsKind::Chat(m.chat().id, m.id()))
        .or(q.inline_message_id.as_ref().map(|inline_message_id| EditMessageReqParamsKind::Inline {
            chat_instance: q.chat_instance.clone(),
            inline_message_id: inline_message_id.clone()
        }))
        .ok_or("no message")
}

/// Edits the text of the message a callback query is attached to, transparently handling both
/// regular chat messages and inline messages.
pub async fn edit_message_text(
    bot: &ThrottledBot,
    params: EditMessageReqParamsKind,
    text: impl Into<String>,
) -> Result<(), RequestError> {
    let text = text.into();
    match params {
        EditMessageReqParamsKind::Chat(chat_id, message_id) => {
            bot.edit_message_text(chat_id, message_id, text)
                .link_preview_options(disabled_link_preview())
                .await.ignore_moot()?;
        }
        EditMessageReqParamsKind::Inline { inline_message_id, .. } => {
            bot.edit_message_text_inline(inline_message_id, text)
                .disable_web_page_preview(true)
                .await.ignore_moot()?;
        }
    }
    Ok(())
}

/// Like [`edit_message_text`], but also replaces the keyboard and renders the text as HTML —
/// for a message whose buttons change along with what they say.
pub async fn edit_message_text_with_keyboard(
    bot: &ThrottledBot,
    params: EditMessageReqParamsKind,
    text: impl Into<String>,
    keyboard: Option<InlineKeyboardMarkup>,
) -> Result<(), RequestError> {
    let text = text.into();
    match params {
        EditMessageReqParamsKind::Chat(chat_id, message_id) => {
            let mut req = bot.edit_message_text(chat_id, message_id, text)
                .parse_mode(Html)
                .link_preview_options(disabled_link_preview());
            req.reply_markup = keyboard;
            req.await.ignore_moot()?;
        }
        EditMessageReqParamsKind::Inline { inline_message_id, .. } => {
            let mut req = bot.edit_message_text_inline(inline_message_id, text)
                .parse_mode(Html)
                .disable_web_page_preview(true);
            req.reply_markup = keyboard;
            req.await.ignore_moot()?;
        }
    }
    Ok(())
}

pub async fn answer_and_edit_page(
    bot: &ThrottledBot,
    q: &CallbackQuery,
    params: &EditMessageReqParamsKind,
    text: impl Into<String>,
    keyboard: InlineKeyboardMarkup,
) -> anyhow::Result<()> {
    let (answered, edited) = match params {
        EditMessageReqParamsKind::Chat(chat_id, message_id) => {
            let req = bot.edit_message_text(*chat_id, *message_id, text)
                .parse_mode(Html)
                .link_preview_options(disabled_link_preview())
                .reply_markup(keyboard);
            join(
                bot.answer_callback_query(q.id.clone()).into_future(),
                req.into_future().map_ok(|_| ()),
            ).await
        },
        EditMessageReqParamsKind::Inline { inline_message_id, .. } => {
            let req = bot.edit_message_text_inline(inline_message_id, text)
                .parse_mode(Html)
                .disable_web_page_preview(true)
                .reply_markup(keyboard);
            join(
                bot.answer_callback_query(q.id.clone()).into_future(),
                req.into_future().map_ok(|_| ()),
            ).await
        }
    };
    answered.ignore_moot().context("failed to answer the callback query")?;
    edited.ignore_moot().context("failed to edit the message")?;
    Ok(())
}

pub enum CallbackAnswerParams {
    // boxed to keep the enum small: the request is far larger than the `AnotherUser` variant
    Answer(Box<<ThrottledBot as Requester>::AnswerCallbackQuery>),
    AnotherUser,
}

pub async fn prepare_callback_answer_params(
    bot: &ThrottledBot,
    query: &CallbackQuery,
    user_id: UserId,
) -> Result<CallbackAnswerParams, RequestError> {
    let lang_code = LanguageCode::from_user(&query.from);
    let mut answer = bot.answer_callback_query(query.id.clone());
    let res = if query.from.id != user_id {
        answer.show_alert.replace(true);
        answer.text.replace(t!("inline.callback.errors.another_user", locale = &lang_code).into_owned());
        answer.await.ignore_moot()?;
        CallbackAnswerParams::AnotherUser
    } else {
        CallbackAnswerParams::Answer(Box::new(answer))
    };
    Ok(res)
}

/// Utility method to make easier to implement the CallbackDataWithPrefix::parse() method.
pub fn parse_part<VT, PDT>(
    parts: &mut Split<char>,
    err_builder: &InvalidCallbackDataBuilder<VT>,
    part_name: &str,
) -> Result<PDT, InvalidCallbackData>
where
    VT: ToString,
    PDT: FromStr,
    <PDT as FromStr>::Err: std::error::Error + Send + Sync + 'static
{
    parts.next()
        .ok_or_else(|| err_builder.missing_part(part_name))
        .and_then(|uid| uid.parse().map_err(|e| err_builder.parsing_err(e)))
}

pub fn parse_optional_part<VT, PDT>(
    parts: &mut Split<char>,
    err_builder: &InvalidCallbackDataBuilder<VT>,
) -> Result<NewLayoutValue<PDT>, InvalidCallbackData>
where
    VT: ToString,
    PDT: FromStr,
    <PDT as FromStr>::Err: std::error::Error + Send + Sync + 'static
{
    parts.next()
        .filter(|x| x != &"OLDVER")
        .map(|x| x.parse())
        .transpose()
        .map(NewLayoutValue::from)
        .map_err(|e| err_builder.parsing_err(e))
}

#[macro_export]
macro_rules! check_invoked_by_owner_and_get_answer_params {
    ($bot:ident, $query:ident, $user_id:expr, on_another_user = $rejected:expr) => {
        match $crate::handlers::utils::callbacks::prepare_callback_answer_params(&$bot, &$query, $user_id).await? {
            $crate::handlers::utils::callbacks::CallbackAnswerParams::Answer(answer) => *answer,
            $crate::handlers::utils::callbacks::CallbackAnswerParams::AnotherUser => {
                $rejected;
                return Ok(())
            },
        }
    };
}

/// Builds a minimal [`CallbackQuery`] carrying the given callback `data`, for tests that only
/// need to exercise callback-data parsing.
#[cfg(test)]
pub(crate) fn build_callback_query(data: String) -> CallbackQuery {
    use teloxide::types::{CallbackQueryId, User};
    CallbackQuery {
        id: CallbackQueryId(String::new()),
        from: User {
            id: UserId(0),
            is_bot: false,
            first_name: String::new(),
            last_name: None,
            username: None,
            language_code: None,
            is_premium: false,
            added_to_attachment_menu: false,
        },
        message: None,
        inline_message_id: None,
        chat_instance: String::new(),
        data: Some(data),
        game_short_name: None,
    }
}
