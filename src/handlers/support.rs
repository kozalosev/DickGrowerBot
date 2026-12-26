//! A contact channel that doesn't expose an email address or a personal account: the bot relays
//! the message to the chat set in `SUPPORT_CHAT_ID`, a reply to it there back to the user, and the
//! user's answer to that reply into the same thread.
//!
//! It is the way out for a data deletion or access request — see the privacy policy — so it stays
//! above the ban gate in the dispatcher tree and must never write a row for its sender.

#[cfg(test)]
#[path = "tests/support.rs"]
mod tests;

use std::borrow::Cow;
use rustc_hash::FxHashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use autometrics::autometrics;
use derive_more::Display;
use rust_i18n::t;
use teloxide::RequestError;
use teloxide::macros::BotCommands;
use teloxide::payloads::{CopyMessageSetters, SendMessageSetters};
use teloxide::prelude::{Dialogue, Requester};
use teloxide::sugar::request::RequestLinkPreviewExt;
use teloxide::types::{CallbackQuery, ChatId, InlineKeyboardButton, InlineKeyboardButtonKind, InlineKeyboardMarkup, Me,
                      Message, MessageEntityKind, MessageEntityRef, MessageId, ParseMode, ReplyParameters,
                      User as TelegramUser, UserId as TelegramUserId};
use teloxide::utils::html;
use crate::errors::moot::IgnoreMoot;
use crate::commands::{CommandToggles, MenuScope, PublishedCommands};
use crate::config::ThrottledBot;
use crate::dialogue::CachedDialogueStorage;
use crate::domain::primitives::{LanguageCode, UserId};
use crate::domain::primitives::chat::TelegramChatId;
use crate::errors::flat::flat;
use crate::errors::unreachable::is_failure;
use crate::handlers::{HandlerDeps, HandlerResult, reply_html, rights};
use crate::handlers::utils::callbacks::{CallbackDataWithPrefix, InvalidCallbackData, InvalidCallbackDataBuilder};
use crate::handlers::utils::get_full_name;
use crate::{metrics, reply_html};
use crate::metrics::{RejectableOutcome, RejectionReason, StartupCheck};

/// One request per user per minute. A `const` rather than an environment variable: the knob is too
/// small to be worth a line in every deployment file.
const RATE_LIMIT: Duration = Duration::from_mins(1);
const TICKET_PREFIX: &str = "🆘 ";

#[derive(BotCommands, Clone)]
#[command(rename_rule = "lowercase")]
pub enum SupportCommands {
    #[command(description = "support")]
    Support(String),
}

impl PublishedCommands for SupportCommands {
    fn is_published(&self, _scope: MenuScope, toggles: &CommandToggles) -> bool {
        toggles.support_enabled
    }
}

#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SupportCommandState {
    #[default]
    Start,
    Requested,
    Replying(SupportTicket),
}

pub type SupportDialogue = Dialogue<SupportCommandState, CachedDialogueStorage<SupportCommandState>>;

/// A message of the bot in the support chat, which a user's answer is threaded under.
#[derive(Clone, Copy, Debug, Display, PartialEq, serde::Serialize, serde::Deserialize)]
#[display("{}", _0.0)]
pub struct SupportTicket(MessageId);

impl CallbackDataWithPrefix for SupportTicket {
    fn prefix() -> &'static str {
        "support"
    }
}

impl TryFrom<String> for SupportTicket {
    type Error = InvalidCallbackData;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
            .map(|id| Self(MessageId(id)))
            .map_err(|e| InvalidCallbackDataBuilder(&value).parsing_err(e))
    }
}

/// The user a reply in the support chat is meant for, and the ticket it answers.
#[derive(Clone)]
pub struct SupportRecipient {
    chat_id: ChatId,
    lang_code: LanguageCode,
    ticket: SupportTicket,
}

#[derive(Clone)]
pub struct SupportService {
    chat_id: Option<TelegramChatId>,
    last_sent: Arc<Mutex<FxHashMap<UserId, Instant>>>,
}

impl SupportService {
    pub fn new(chat_id: Option<TelegramChatId>) -> Self {
        Self { chat_id, last_sent: Default::default() }
    }

    fn is_enabled(&self) -> bool {
        self.chat_id.is_some()
    }

    fn extract_reply_recipient(&self, msg: &Message, bot_id: TelegramUserId) -> Option<SupportRecipient> {
        Checks::new("support reply", msg)
            .ensure(|msg| self.chat_id == Some(msg.chat.id.into()), "not the support chat")
            .ensure(|msg| !sent_by(msg, bot_id), "the bot's own message")
            .then(|msg| msg.reply_to_message(), "not a reply")
            .ensure(|original| sent_by(original, bot_id), "not a reply to the bot")
            .ensure(|original| original.chat.id == msg.chat.id, "a reply to another chat")
            .then(ticket_recipient, "not a reply to a ticket")
            .result()
    }

    async fn relay(
        &self,
        bot: &ThrottledBot,
        from: &TelegramUser,
        lang_code: &LanguageCode,
        text: &str,
        ticket: Option<SupportTicket>,
    ) -> anyhow::Result<Relayed> {
        let Some(chat_id) = self.chat_id else {
            return Ok(Relayed::Disabled)
        };
        let uid = UserId::from(from);
        if !self.pass_rate_limit(uid) {
            return Ok(Relayed::TooOften)
        }

        let name = get_full_name(from);
        // The owner reads this one, so it isn't localized.
        let message = format!(
            "{TICKET_PREFIX}<a href=\"tg://user?id={uid}\">{name}</a>\n<code>{uid}</code> · {lang_code}\n\n{text}",
            name = name.escaped(),
            text = html::escape(text),
        );
        let mut request = bot.send_message(ChatId::from(chat_id), message)
            .parse_mode(ParseMode::Html)
            .disable_link_preview(true);
        if let Some(SupportTicket(id)) = ticket {
            request = request.reply_parameters(ReplyParameters::new(id).allow_sending_without_reply());
        }
        request.await?;
        Ok(Relayed::Sent)
    }

    fn pass_rate_limit(&self, uid: UserId) -> bool {
        let now = Instant::now();
        let mut last_sent = self.last_sent.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        last_sent.retain(|_, at| now.duration_since(*at) < RATE_LIMIT);
        last_sent.insert(uid, now).is_none()
    }
}

/// Why the chat set in `SUPPORT_CHAT_ID` can't be used.
#[derive(Debug, Display)]
pub enum Unusable {
    #[display("the group was upgraded to the supergroup {}", _0.0)]
    Migrated(ChatId),
    #[display("the bot can't post there")]
    CannotPost,
    #[display("{_0}")]
    Unknown(RequestError),
}

impl From<RequestError> for Unusable {
    fn from(e: RequestError) -> Self {
        match e {
            RequestError::MigrateToChatId(new_id) => Self::Migrated(new_id),
            e => Self::Unknown(e),
        }
    }
}

/// The support chat to use: the configured one when the bot can post there, none otherwise.
pub async fn check_support_chat(bot: &ThrottledBot, chat_id: Option<TelegramChatId>, me: &Me) -> Option<TelegramChatId> {
    let chat_id = chat_id?;
    let checked = support_chat_usable(bot, chat_id, me).await;
    metrics::STARTUP_VERIFICATION_ERROR.report(StartupCheck::SupportChat, checked.is_err());
    checked
        .inspect(|()| tracing::info!(%chat_id, "the support chat is usable"))
        .inspect_err(|e| tracing::error!(%chat_id, reason = %e, "the support chat is unusable, so /support is disabled"))
        .ok()
        .map(|()| chat_id)
}

async fn support_chat_usable(bot: &ThrottledBot, chat_id: TelegramChatId, me: &Me) -> Result<(), Unusable> {
    let chat_id = ChatId::from(chat_id);
    bot.get_chat(chat_id).await?;
    if chat_id.is_user() {
        return Ok(())
    }
    let member = bot.get_chat_member(chat_id, me.id).await?;
    rights::may_post(&member)
        .then_some(())
        .ok_or(Unusable::CannotPost)
}

#[cfg_attr(test, derive(Debug, PartialEq))]
enum Relayed {
    Sent,
    TooOften,
    Disabled,
}

impl RejectableOutcome for Relayed {
    fn rejection(&self) -> Option<RejectionReason> {
        match self {
            Self::Sent => None,
            Self::TooOften => Some(RejectionReason::TooOften),
            Self::Disabled => Some(RejectionReason::FeatureDisabled),
        }
    }
}

impl Relayed {
    fn tr_key(&self) -> &'static str {
        match self {
            Relayed::Sent => "commands.support.sent",
            Relayed::TooOften => "commands.support.too_often",
            Relayed::Disabled => "errors.feature_disabled",
        }
    }
}

/// A chain of checks over a message that stops at the first failing one and says which it was.
struct Checks<'m, T> {
    filter: &'static str,
    msg: &'m Message,
    subject: Option<T>,
}

impl<'m> Checks<'m, &'m Message> {
    fn new(filter: &'static str, msg: &'m Message) -> Self {
        Self { filter, msg, subject: Some(msg) }
    }
}

impl<'m, T> Checks<'m, T> {
    fn ensure(self, check: impl FnOnce(&T) -> bool, reason: &'static str) -> Self {
        self.then(|subject| check(&subject).then_some(subject), reason)
    }

    fn then<U>(self, step: impl FnOnce(T) -> Option<U>, reason: &'static str) -> Checks<'m, U> {
        let Self { filter, msg, subject } = self;
        let subject = subject.and_then(|subject| step(subject)
            .or_else(|| {
                tracing::trace!(filter, reason, chat_id = msg.chat.id.0, message_id = msg.id.0, "filtered out");
                None
            }));
        Checks { filter, msg, subject }
    }

    fn result(self) -> Option<T> {
        self.subject
    }
}

pub fn support_reply_recipient(msg: Message, support: SupportService, me: Me) -> Option<SupportRecipient> {
    support.extract_reply_recipient(&msg, me.user.id)
}

/// The ticket a user's message answers, when it is a reply to an answer the bot delivered.
pub fn support_answered_ticket(msg: Message, me: Me) -> Option<SupportTicket> {
    Checks::new("support answer", &msg)
        .ensure(|msg| msg.chat.is_private(), "not a private chat")
        .then(|msg| msg.text(), "not a text message")
        .ensure(|text| !text.starts_with('/'), "a command")
        .then(|_| msg.reply_to_message(), "not a reply")
        .ensure(|answer| sent_by(answer, me.user.id), "not a reply to the bot")
        .then(|answer| answer.reply_markup(), "no keyboard")
        .then(|markup| markup.inline_keyboard.iter()
            .flatten()
            .find_map(|button| match &button.kind {
                InlineKeyboardButtonKind::CallbackData(data) => SupportTicket::from_data_string(data).ok(),
                _ => None,
            }), "no support button")
        .result()
}

pub fn support_callback_filter(query: CallbackQuery) -> bool {
    SupportTicket::check_prefix(query)
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg)))]
pub async fn support_reply_handler(bot: ThrottledBot, msg: Message, recipient: SupportRecipient) -> HandlerResult {
    let SupportRecipient { chat_id, lang_code, ticket } = recipient;
    let keyboard = InlineKeyboardMarkup::new([[InlineKeyboardButton::callback(
        t!("commands.support.reply_button", locale = &lang_code),
        ticket.to_data_string(),
    )]]);
    let copied = bot.copy_message(chat_id, msg.chat.id, msg.id)
        .reply_markup(keyboard)
        .await;
    if let Err(error) = copied {
        tracing::warn!(recipient = chat_id.0, error = flat!(error), "couldn't deliver support reply");
        bot.send_message(msg.chat.id, format!("Не удалось доставить ответ пользователю: {error}"))
            .reply_parameters(ReplyParameters::new(msg.id))
            .await?;
    }
    Ok(())
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(uid = %query.from.id))]
pub async fn support_callback_handler(
    bot: ThrottledBot,
    query: CallbackQuery,
    dialogue: SupportDialogue,
    deps: HandlerDeps,
) -> HandlerResult {
    let ticket = SupportTicket::parse(&query)?;
    let lang_code = deps.lang_resolver.execute().await;
    dialogue.update(SupportCommandState::Replying(ticket)).await?;
    bot.answer_callback_query(query.id).await.ignore_moot()?;
    bot.send_message(dialogue.chat_id(), t!("commands.support.request", locale = &lang_code))
        .await?;
    Ok(())
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn support_cmd_handler(
    bot: ThrottledBot,
    msg: Message,
    cmd: SupportCommands,
    dialogue: SupportDialogue,
    support: SupportService,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { lang_resolver, .. } = deps;
    let lang_code = lang_resolver.execute().await;
    metrics::CMD_SUPPORT_COUNTER.inc();

    let SupportCommands::Support(text) = cmd;
    let answer = if !support.is_enabled() {
        let refused = Relayed::Disabled;
        metrics::CMD_SUPPORT_REJECTED.count(&refused);
        t!(refused.tr_key(), locale = &lang_code)
    } else if text.trim().is_empty() {
        dialogue.update(SupportCommandState::Requested).await?;
        t!("commands.support.request", locale = &lang_code)
    } else {
        dialogue.exit().await?;
        relay(&bot, &msg, &support, &text, &lang_code, None).await?
    };
    reply_html!(bot, msg, answer);
    Ok(())
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn support_requested_handler(
    bot: ThrottledBot,
    msg: Message,
    dialogue: SupportDialogue,
    support: SupportService,
    deps: HandlerDeps,
) -> HandlerResult {
    answer_request(bot, msg, dialogue, support, deps, None).await
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn support_follow_up_handler(
    bot: ThrottledBot,
    msg: Message,
    ticket: SupportTicket,
    dialogue: SupportDialogue,
    support: SupportService,
    deps: HandlerDeps,
) -> HandlerResult {
    answer_request(bot, msg, dialogue, support, deps, Some(ticket)).await
}

async fn answer_request(
    bot: ThrottledBot,
    msg: Message,
    dialogue: SupportDialogue,
    support: SupportService,
    deps: HandlerDeps,
    ticket: Option<SupportTicket>,
) -> HandlerResult {
    let HandlerDeps { lang_resolver, .. } = deps;
    let lang_code = lang_resolver.execute().await;

    let answer = match msg.text() {
        // Another command means the user changed their mind; sending it to the owner as the body
        // of a request would only confuse both sides.
        Some(text) if text.starts_with('/') => {
            dialogue.exit().await?;
            t!("commands.support.cancelled", locale = &lang_code)
        }
        Some(text) => {
            dialogue.exit().await?;
            relay(&bot, &msg, &support, text, &lang_code, ticket).await?
        }
        None => t!("commands.support.request", locale = &lang_code)
    };
    reply_html!(bot, msg, answer);
    Ok(())
}

async fn relay(
    bot: &ThrottledBot,
    msg: &Message,
    support: &SupportService,
    text: &str,
    lang_code: &LanguageCode,
    ticket: Option<SupportTicket>,
) -> anyhow::Result<Cow<'static, str>> {
    let from = msg.from.as_ref().ok_or(anyhow::anyhow!("no from user"))?;
    let relayed = support.relay(bot, from, lang_code, text, ticket).await?;
    metrics::CMD_SUPPORT_REJECTED.count(&relayed);
    Ok(t!(relayed.tr_key(), locale = lang_code))
}

/// The link right after the emoji can only be the bot's own, and so can the `<code>` with the id:
/// the name and the text are escaped. The language follows that `<code>`.
fn ticket_recipient(ticket: &Message) -> Option<SupportRecipient> {
    Checks::new("ticket", ticket)
        .then(|ticket| ticket.text(), "not a text message")
        .ensure(|text| text.starts_with(TICKET_PREFIX), "no emoji in front")
        .then(|text| ticket.parse_entities().map(|entities| (text, entities)), "no entities")
        .then(|(text, entities)| author_id(&entities).map(|uid| SupportRecipient {
            chat_id: uid.into(),
            lang_code: author_language(text, &entities, uid),
            ticket: SupportTicket(ticket.id),
        }), "no link to the author after the emoji")
        .result()
}

fn author_id(entities: &[MessageEntityRef]) -> Option<TelegramUserId> {
    let link = entities.iter()
        .find(|entity| matches!(entity.kind(),
            MessageEntityKind::TextLink { .. } | MessageEntityKind::TextMention { .. }))
        .filter(|link| link.start() == TICKET_PREFIX.len())?;
    let uid = match link.kind() {
        MessageEntityKind::TextLink { url } => url.as_str()
            .strip_prefix("tg://user?id=")
            .and_then(|uid| uid.parse().ok())
            .map(TelegramUserId),
        MessageEntityKind::TextMention { user } => Some(user.id),
        _ => None,
    };
    uid.filter(|uid| uid.0 != 0)
}

fn author_language(text: &str, entities: &[MessageEntityRef], uid: TelegramUserId) -> LanguageCode {
    let uid = uid.to_string();
    entities.iter()
        .find(|entity| matches!(entity.kind(), MessageEntityKind::Code) && entity.text() == uid)
        .and_then(|code| text[code.end()..].strip_prefix(" · "))
        .and_then(|rest| rest.split('\n').next())
        .map(|code| LanguageCode::new(code.to_owned()))
        .unwrap_or_default()
}

fn sent_by(msg: &Message, user_id: TelegramUserId) -> bool {
    msg.from.as_ref()
        .is_some_and(|from| from.id == user_id)
}
