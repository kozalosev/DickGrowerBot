#[cfg(test)]
#[path = "tests/handler.rs"]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::ops::ControlFlow;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use futures::future::BoxFuture;
use teloxide::{ApiError, RequestError};
use teloxide::dispatching::{DpHandlerDescription, UpdateHandler};
use teloxide::dptree::{HandlerDescription, HandlerSignature};
use teloxide::dptree::di::DependencyMap;
use teloxide::error_handlers::ErrorHandler;
use teloxide::payloads::AnswerCallbackQuerySetters;
use teloxide::requests::Requester;
use teloxide::types::{ChatId, Update, UpdateKind};
use rust_i18n::t;
use tracing::{Instrument, Span};
use crate::config::ThrottledBot;
use crate::domain::primitives::LanguageCode;
use crate::handlers::{FailedReply, reply_html};
use crate::errors::details::ErrorFields;
use crate::errors::flat::flat;
use crate::errors::flood;
use crate::errors::flood::FloodWaitAnswer;
use crate::errors::moot::{IgnoreMoot, Moot};
use crate::errors::unreachable;
use crate::handlers::checks::is_our_command;
use crate::domain::objects::BotNames;
use crate::metrics;
use crate::repo::Repositories;

pub type HandlerError = Box<dyn Error + Send + Sync>;

/// Runs every update inside a span of its own, the root of its trace, with the ids of the update as
/// fields, so every record written while it is handled carries them and the trace id. A failure is
/// logged in that span too: the handlers' spans have closed by the time an error reaches the
/// dispatcher's [`ErrorHandler`], and that handler is given the error alone.
///
/// A message in a group that isn't one of our commands gets no span up front, since most of them
/// reach no handler. A branch that acts on such messages chains [`open_update_span`] after its
/// filter, and the span is opened there. Should handling fail with no span opened, one is opened
/// afterwards for the failure alone.
///
/// The error is logged here and not passed on, so the dispatcher's handler sees none of them. The
/// sender is told that something went wrong, unless the update was a group message the bot ignores
/// or the chat doesn't let the bot write, which is no failure and is logged at `info`. When the
/// refused request was the text answer to the update's message, the chat is marked unreachable as
/// well. A flood wait is no failure either: it is logged at `warn`, and the sender is told how long
/// to wait.
pub fn trace_updates(handler: UpdateHandler<HandlerError>) -> UpdateHandler<HandlerError> {
    let description = handler.description().clone();
    let signature = handler.sig().clone();
    teloxide::dptree::from_fn_with_description(description, move |mut deps: DependencyMap, cont| {
        let handler = handler.clone();
        let update = deps.try_get::<Update>();
        let names = deps.try_get::<BotNames>();
        let bot = deps.try_get::<ThrottledBot>();
        let repos = deps.try_get::<Repositories>();
        let slot = UpdateSpan::default();
        let ignored = update.as_deref()
            .is_some_and(|update| is_ignored_group_message(update, names.as_deref()));
        let span = if ignored { Span::none() } else { slot.open(update.as_deref()) };
        deps.insert(slot.clone());
        async move {
            match handler.execute(deps, cont).instrument(span).await {
                ControlFlow::Break(Err(error)) if unreachable::find(error.as_ref()).is_some() => {
                    let span = slot.open(update.as_deref());
                    span.in_scope(|| tracing::info!(error = flat!(error), "the chat doesn't let the bot write"));
                    let refused = unreachable_chat(error.as_ref(), update.as_deref());
                    if let (Some(repos), Some(chat_id)) = (repos, refused) {
                        repos.chats.mark_unreachable(&chat_id.into())
                            .instrument(span)
                            .await
                            .unwrap_or_else(|e| tracing::warn!(error = flat!(e), "couldn't mark the chat as unreachable"));
                    }
                    ControlFlow::Break(Ok(()))
                }
                ControlFlow::Break(Err(error)) if let Some(wait) = flood::find(error.as_ref()) => {
                    let span = slot.open(update.as_deref());
                    span.in_scope(|| tracing::warn!(error = flat!(error), retry_after = ?wait,
                        "telegram limits the requests in the chat"));
                    if let (Some(bot), Some(update)) = (bot, update) && !ignored {
                        apologize(&bot, &update, Apology::FloodWait(wait)).instrument(span).await;
                    }
                    ControlFlow::Break(Ok(()))
                }
                ControlFlow::Break(Err(error)) => {
                    let span = slot.open(update.as_deref());
                    span.in_scope(|| ErrorFields::of(error.as_ref()).log_failed_update(error.as_ref()));
                    if let (Some(bot), Some(update)) = (bot, update) && !ignored {
                        apologize(&bot, &update, Apology::Internal).instrument(span).await;
                    }
                    ControlFlow::Break(Ok(()))
                }
                other => other,
            }
        }
    }, signature)
}

/// Runs the rest of the branch inside the `update` span, opening it if nothing has yet.
pub fn open_update_span() -> UpdateHandler<HandlerError> {
    let signature = HandlerSignature::Other {
        obligations: BTreeMap::new(),
        guaranteed_outcomes: BTreeSet::new(),
        conditional_outcomes: BTreeSet::new(),
        continues: true,
    };
    teloxide::dptree::from_fn_with_description(DpHandlerDescription::entry(), |deps: DependencyMap, cont| async move {
        match deps.try_get::<UpdateSpan>() {
            Some(slot) => {
                let span = slot.open(deps.try_get::<Update>().as_deref());
                cont(deps).instrument(span).await
            }
            None => cont(deps).await,
        }
    }, signature)
}

/// An [`ErrorHandler`] that logs like teloxide's `LoggingErrorHandler`, but joins the whole cause
/// chain onto one line and says which part of the dispatcher the error came from.
///
/// It handles both error types that flow through the dispatcher: the boxed errors of the handlers,
/// for a tree that isn't wrapped in [`trace_updates`], and a bare [`RequestError`] from an
/// update listener (e.g. failing `getUpdates` when polling). Neither is counted here — `telegram_request_errors_total` is written by
/// [`crate::telegram_observer`], which sees every request rather than only the ones that reach a
/// dispatcher.
pub struct ContextLoggingErrorHandler {
    text: String,
}

impl ContextLoggingErrorHandler {
    pub fn new(text: impl Into<String>) -> Arc<Self> {
        Arc::new(Self { text: text.into() })
    }
}

impl ErrorHandler<HandlerError> for ContextLoggingErrorHandler {
    fn handle_error(self: Arc<Self>, error: HandlerError) -> BoxFuture<'static, ()> {
        tracing::error!(context = %self.text, error = flat!(error), "an error reached the error handler");
        Box::pin(async {})
    }
}

impl ErrorHandler<RequestError> for ContextLoggingErrorHandler {
    fn handle_error(self: Arc<Self>, error: RequestError) -> BoxFuture<'static, ()> {
        tracing::error!(context = %self.text, error = flat!(error), "an error reached the error handler");
        Box::pin(async {})
    }
}

/// Classifies a [`RequestError`] into a low-cardinality metric label. Connection-phase failures are
/// checked before the timeout branch because a connect timeout satisfies both `is_connect()` and
/// `is_timeout()`, and we want it labeled `connect`.
pub fn classify(error: &RequestError) -> &'static str {
    match error {
        RequestError::Network(e) if e.is_connect() => "connect",
        RequestError::Network(e) if e.is_timeout() => "timeout",
        RequestError::Network(_) | RequestError::Io(_) => "network",
        // Telegram says the bot sends too fast. Kept apart from the other API answers, because it
        // is the one that says the limits are too high rather than that the request was wrong.
        RequestError::RetryAfter(_) => "rate_limited",
        // A text over Telegram's 4096 characters. The bot never splits an answer, so this is
        // what says one has grown too long.
        RequestError::Api(ApiError::MessageIsTooLong | ApiError::EditedMessageIsTooLong) => "too_long",
        // Telegram answered, but there was nothing left to do. Kept apart so that `api` stays the
        // count of requests that were really wrong.
        RequestError::Api(_) if let Some(moot) = Moot::of(error) => moot.label(),
        // The bot was kicked, blocked or muted there. The chat's choice, not a wrong request.
        RequestError::Api(_) if unreachable::is_chat_unreachable(error) => "unreachable",
        RequestError::Api(_) | RequestError::MigrateToChatId(_) => "api",
        _ => "other",
    }
}

/// A message in a group that isn't one of our commands. Without the bot's names, no command can
/// be told apart, so nothing is ignored.
fn is_ignored_group_message(update: &Update, names: Option<&BotNames>) -> bool {
    let UpdateKind::Message(msg) = &update.kind else {
        return false
    };
    let in_group = msg.chat.is_group() || msg.chat.is_supergroup();
    in_group && names.is_some_and(|names| !is_our_command(msg, names))
}

/// The update's chat, if Telegram refused the text answer to a message there because the bot can't
/// write in that chat. Only such an answer is proof enough to stop writing to the chat: another
/// chat's refusal says nothing about this one, and a refused photo leaves text allowed.
fn unreachable_chat(error: &(dyn Error + 'static), update: Option<&Update>) -> Option<ChatId> {
    let reply = std::iter::successors(Some(error), |&error| error.source())
        .find_map(|error| error.downcast_ref::<FailedReply>())?;
    let chat_id = update?.chat()?.id;
    (reply.chat_id == chat_id && unreachable::is_chat_unreachable(reply.request_error())).then_some(chat_id)
}

/// Why the sender of an update is told it wasn't handled.
enum Apology {
    Internal,
    FloodWait(Duration),
}

impl Apology {
    fn text(&self, lang_code: &LanguageCode) -> String {
        match self {
            Apology::Internal => t!("errors.internal", locale = lang_code),
            Apology::FloodWait(wait) => t!("errors.flood_wait", locale = lang_code, seconds = wait.as_secs()),
        }.into_owned()
    }
}

/// Tells the sender that their update wasn't handled: a command would otherwise get no answer, and
/// a button would spin until Telegram gave up on it. An inline query is left unanswered.
async fn apologize(bot: &ThrottledBot, update: &Update, apology: Apology) {
    let sent = match &update.kind {
        UpdateKind::Message(msg) => {
            let lang_code = LanguageCode::from_maybe_user(msg.from.as_ref());
            reply_html(bot, msg, apology.text(&lang_code))
                .await
                .map(drop)
        }
        UpdateKind::CallbackQuery(query) => {
            let lang_code = LanguageCode::from_user(&query.from);
            bot.answer_callback_query(query.id.clone())
                .show_alert(true)
                .text(apology.text(&lang_code))
                .await
                .ignore_moot()
        }
        _ => return,
    };
    match sent {
        Ok(()) if matches!(apology, Apology::FloodWait(_)) => metrics::FLOOD_WAIT_ANSWERS.record(FloodWaitAnswer::Apology),
        Ok(()) => {},
        Err(error) => tracing::debug!(error = flat!(error), "couldn't tell the user that the update wasn't handled"),
    }
}

/// The `update` span of the update being handled, once something has opened it.
#[derive(Clone, Default)]
struct UpdateSpan(Arc<OnceLock<Span>>);

impl UpdateSpan {
    fn open(&self, update: Option<&Update>) -> Span {
        self.0.get_or_init(|| update_span(update)).clone()
    }
}

fn update_span(update: Option<&Update>) -> Span {
    let update_id = update.map(|update| update.id.0);
    let chat_id = update.and_then(Update::chat).map(|chat| chat.id.0);
    let uid = update.and_then(Update::from).map(|user| user.id.0);
    let (chat_instance, inline_message_id, callback_data) = match update.map(|update| &update.kind) {
        Some(UpdateKind::CallbackQuery(query)) => (
            Some(query.chat_instance.as_str()),
            query.inline_message_id.as_deref(),
            query.data.as_deref(),
        ),
        Some(UpdateKind::ChosenInlineResult(result)) => (None, result.inline_message_id.as_deref(), None),
        _ => (None, None, None),
    };
    tracing::info_span!("update", update_id, chat_id, uid, chat_instance, inline_message_id, callback_data)
}
