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

type HandlerError = Box<dyn Error + Send + Sync>;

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

#[cfg(test)]
mod test {
    use std::io::Write;
    use std::ops::ControlFlow;
    use serde_json::json;
    use crate::fake_telegram::FakeApi;
    use std::sync::{Arc, Mutex};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use teloxide::dispatching::UpdateHandler;
    use tracing::Subscriber;
    use tracing::span::{Attributes, Id};
    use tracing_subscriber::Layer;
    use tracing_subscriber::layer::{Context, SubscriberExt};
    use teloxide::dptree;
    use teloxide::types::{Update, UpdateKind};
    use domain_types::literal;
    use crate::domain::primitives::{LengthChange, UserId, Username};
    use crate::domain::objects::BotNames;
    use crate::errors::details::{DetailedContext, Details};
    use super::HandlerError;

    /// An answer that leaves nothing to do is counted apart from the requests that were wrong.
    #[test]
    fn a_moot_answer_is_not_counted_as_an_api_error() {
        use teloxide::{ApiError, RequestError};
        use super::classify;

        let cases = [
            (ApiError::InvalidQueryId, "stale_query"),
            (ApiError::MessageNotModified, "not_modified"),
            (ApiError::MessageToDeleteNotFound, "message_gone"),
            (ApiError::MessageCantBeEdited, "api"),
            (ApiError::BotKickedFromSupergroup, "unreachable"),
            (ApiError::Unknown("Bad Request: not enough rights to send text messages to the chat".to_owned()), "unreachable"),
        ];
        for (api, kind) in cases {
            assert_eq!(classify(&RequestError::Api(api)), kind);
        }
    }

    #[test]
    fn a_failed_update_is_logged_with_its_ids() {
        let failing: UpdateHandler<HandlerError> = dptree::endpoint(|| async {
            Err::<(), HandlerError>("the inner error".into())
        });

        let (result, logs) = dispatch(super::trace_updates(failing));

        assert!(matches!(result, ControlFlow::Break(Ok(()))));
        assert!(logs.contains("an update failed"), "{logs}");
        assert!(logs.contains("chat_id=-1001234567890"), "{logs}");
        assert!(logs.contains("uid=42"), "{logs}");
        assert!(logs.contains("error=the inner error"), "{logs}");
    }

    #[test]
    fn a_flood_wait_is_not_a_failed_update() {
        use anyhow::Context;
        use teloxide::RequestError;
        use teloxide::types::Seconds;

        let flooded: UpdateHandler<HandlerError> = dptree::endpoint(|| async {
            Err::<(), _>(RequestError::RetryAfter(Seconds::from_seconds(23)))
                .context("couldn't edit the message")?;
            Ok(())
        });

        let (result, logs) = dispatch(super::trace_updates(flooded));

        assert!(matches!(result, ControlFlow::Break(Ok(()))));
        assert!(!logs.contains("an update failed"), "{logs}");
        assert!(logs.contains("telegram limits the requests in the chat"), "{logs}");
        assert!(logs.contains("retry_after=23s"), "{logs}");
    }

    #[test]
    fn the_values_an_error_names_are_logged_as_fields() {
        let failing: UpdateHandler<HandlerError> = dptree::endpoint(|| async {
            Err::<(), _>(std::fmt::Error)
                .detailed_context(Details::new("couldn't update the length")
                    .subject_uid(UserId::new(7))
                    .length_change(LengthChange::signed(-3)))?;
            Ok(())
        });

        let (_, logs) = dispatch(super::trace_updates(failing));

        assert!(logs.contains("uid=42"), "{logs}");
        assert!(logs.contains("subject_uid=7"), "{logs}");
        assert!(logs.contains("length_change=-3"), "{logs}");
        assert!(logs.contains("error=couldn't update the length: an error"), "{logs}");
    }

    #[test]
    fn what_a_handler_logs_carries_the_ids_of_the_update() {
        let logging: UpdateHandler<HandlerError> = dptree::endpoint(|| async {
            tracing::info!("handled");
            Ok(())
        });

        let (_, logs) = dispatch(super::trace_updates(logging));

        assert!(logs.contains("update_id=1"), "{logs}");
        assert!(logs.contains("chat_id=-1001234567890"), "{logs}");
        assert!(logs.contains("uid=42"), "{logs}");
    }

    #[test]
    fn a_plain_group_message_gets_no_span_up_front() {
        let logging: UpdateHandler<HandlerError> = dptree::endpoint(|| async {
            tracing::info!("handled");
            Ok(())
        });

        let (_, logs) = dispatch_text(super::trace_updates(logging), "hello");

        assert!(logs.contains("handled"), "{logs}");
        assert!(!logs.contains("update_id"), "{logs}");
    }

    #[test]
    fn a_branch_may_open_the_span_for_a_plain_group_message() {
        let logging: UpdateHandler<HandlerError> = super::open_update_span().endpoint(|| async {
            tracing::info!("handled");
            Ok(())
        });

        let (_, logs, spans) = run(super::trace_updates(logging), "hello");

        assert!(logs.contains("update_id=1"), "{logs}");
        assert_eq!(spans, 1);
    }

    #[test]
    fn a_failure_after_the_span_was_opened_is_logged_in_it() {
        let failing: UpdateHandler<HandlerError> = super::open_update_span().endpoint(|| async {
            tracing::info!("handled");
            Err::<(), HandlerError>("the inner error".into())
        });

        let (_, logs, spans) = run(super::trace_updates(failing), "hello");

        assert!(logs.contains("handled"), "{logs}");
        assert!(logs.contains("an update failed"), "{logs}");
        assert_eq!(logs.matches("update_id=1").count(), 2, "{logs}");
        assert_eq!(spans, 1);
    }

    #[test]
    fn a_later_branch_runs_inside_the_span_an_earlier_one_opened() {
        let tree: UpdateHandler<HandlerError> = dptree::entry()
            .branch(super::open_update_span().inspect(|| tracing::info!("passed on")))
            .branch(super::open_update_span().endpoint(|| async {
                tracing::info!("handled");
                Ok(())
            }));

        let (_, logs, spans) = run(super::trace_updates(tree), "hello");

        assert_eq!(logs.matches("update_id=1").count(), 2, "{logs}");
        assert_eq!(spans, 1);
    }

    #[test]
    fn opening_the_span_of_a_command_again_changes_nothing() {
        let logging: UpdateHandler<HandlerError> = super::open_update_span().endpoint(|| async {
            tracing::info!("handled");
            Ok(())
        });

        let (_, logs, spans) = run(super::trace_updates(logging), "/grow");

        assert_eq!(logs.matches("update{").count(), 1, "{logs}");
        assert_eq!(spans, 1);
    }

    #[test]
    fn a_failed_plain_group_message_is_still_logged_with_its_ids() {
        let failing: UpdateHandler<HandlerError> = dptree::endpoint(|| async {
            Err::<(), HandlerError>("the inner error".into())
        });

        let (_, logs) = dispatch_text(super::trace_updates(failing), "hello");

        assert!(logs.contains("an update failed"), "{logs}");
        assert!(logs.contains("update_id=1"), "{logs}");
        assert!(logs.contains("uid=42"), "{logs}");
    }

    #[test]
    fn a_successful_update_is_left_alone() {
        let succeeding: UpdateHandler<HandlerError> = dptree::endpoint(|| async { Ok(()) });

        let (result, logs) = dispatch(super::trace_updates(succeeding));

        assert!(matches!(result, ControlFlow::Break(Ok(()))));
        assert!(logs.is_empty(), "{logs}");
    }

    #[tokio::test]
    async fn a_failed_command_is_answered() {
        let api = fake_api().await;

        let _ = failing().dispatch(dptree::deps![update("/grow"), names(), api.bot.clone()]).await;

        let calls = api.calls();
        assert_eq!(api.methods(), ["SendMessage"]);
        let (_, body) = &calls[0];
        assert_eq!(body["chat_id"], -1001234567890_i64);
        assert_eq!(body["reply_parameters"]["message_id"], 1);
        assert_eq!(body["text"], "Something went wrong on my side. Try again in a few minutes.");
    }

    #[tokio::test]
    async fn a_failed_button_press_stops_the_button_spinning() {
        let api = fake_api().await;

        let _ = failing().dispatch(dptree::deps![callback(), names(), api.bot.clone()]).await;

        let calls = api.calls();
        assert_eq!(api.methods(), ["AnswerCallbackQuery"]);
        let (_, body) = &calls[0];
        assert_eq!(body["callback_query_id"], "7");
        assert_eq!(body["text"], "У меня что-то сломалось. Попробуйте ещё раз через несколько минут.");
    }

    #[tokio::test]
    async fn a_flood_waited_button_press_is_told_how_long_to_wait() {
        use teloxide::RequestError;
        use teloxide::types::Seconds;
        use crate::errors::flood::FloodWaitAnswer;
        use crate::metrics::FLOOD_WAIT_ANSWERS;

        let api = fake_api().await;
        let flooded = super::trace_updates(dptree::endpoint(|| async {
            Err::<(), HandlerError>(RequestError::RetryAfter(Seconds::from_seconds(23)).into())
        }));
        let before = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::Apology);

        let _ = flooded.dispatch(dptree::deps![callback(), names(), api.bot.clone()]).await;

        let calls = api.calls();
        assert_eq!(api.methods(), ["AnswerCallbackQuery"]);
        let (_, body) = &calls[0];
        assert_eq!(body["text"], "Telegram пока не даёт мне обновить сообщение. Подождите 23 сек. и нажмите снова.");
        assert_eq!(body["show_alert"], true);
        let after = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::Apology);
        assert!(after > before, "the apology wasn't counted");
    }

    #[tokio::test]
    async fn a_failed_plain_group_message_is_not_answered() {
        let api = fake_api().await;

        let _ = failing().dispatch(dptree::deps![update("hello"), names(), api.bot.clone()]).await;

        assert!(api.calls().is_empty());
    }

    #[tokio::test]
    async fn a_chat_that_muted_the_bot_is_not_answered() {
        let api = fake_api().await;

        let _ = muted().dispatch(dptree::deps![update("/import"), names(), api.bot.clone()]).await;

        assert!(api.calls().is_empty());
    }

    #[test]
    fn a_chat_that_muted_the_bot_is_not_a_failed_update() {
        let (result, logs) = dispatch(muted());

        assert!(matches!(result, ControlFlow::Break(Ok(()))));
        assert!(!logs.contains("an update failed"), "{logs}");
        assert!(logs.contains("INFO"), "{logs}");
        assert!(logs.contains("the chat doesn't let the bot write"), "{logs}");
        assert!(logs.contains("chat_id=-1001234567890"), "{logs}");
    }

    #[test]
    fn a_refused_answer_in_the_updates_chat_names_it() {
        let update = update("/import");
        let error = refused_reply(&update, -1001234567890, muted_error());

        let chat = super::unreachable_chat(error.as_ref(), Some(&update));

        assert_eq!(chat, Some(teloxide::types::ChatId(-1001234567890)));
    }

    #[test]
    fn a_refusal_elsewhere_names_no_chat() {
        use teloxide::{ApiError, RequestError};

        let update = update("/import");
        let cases = [
            ("another chat", refused_reply(&update, -1009876543210, muted_error())),
            ("not a refusal", refused_reply(&update, -1001234567890, RequestError::Api(ApiError::MessageIsTooLong))),
            ("not an answer", HandlerError::from(muted_error())),
        ];
        for (case, error) in cases {
            let chat = super::unreachable_chat(error.as_ref(), Some(&update));
            assert_eq!(chat, None, "{case}");
        }
    }

    fn refused_reply(update: &Update, chat_id: i64, error: teloxide::RequestError) -> HandlerError {
        let UpdateKind::Message(msg) = &update.kind else {
            panic!("not a message: {:?}", update.kind)
        };
        let mut msg = msg.clone();
        msg.chat.id = teloxide::types::ChatId(chat_id);
        anyhow::Error::from(crate::handlers::FailedReply::new(&msg, error))
            .context("couldn't answer the import")
            .into()
    }

    fn muted_error() -> teloxide::RequestError {
        use teloxide::{ApiError, RequestError};

        let text = "Bad Request: not enough rights to send text messages to the chat";
        RequestError::Api(ApiError::Unknown(text.to_owned()))
    }

    fn muted() -> UpdateHandler<HandlerError> {
        super::trace_updates(dptree::endpoint(|| async {
            Err::<(), HandlerError>(muted_error().into())
        }))
    }

    fn failing() -> UpdateHandler<HandlerError> {
        super::trace_updates(dptree::endpoint(|| async {
            Err::<(), HandlerError>("the inner error".into())
        }))
    }

    async fn fake_api() -> FakeApi {
        FakeApi::start(|method| match method {
            "SendMessage" => json!({
                "ok": true,
                "result": {
                    "message_id": 2,
                    "date": 0,
                    "chat": { "id": -1001234567890_i64, "type": "supergroup", "title": "Test" },
                    "text": "sent"
                }
            }),
            _ => json!({ "ok": true, "result": true }),
        }).await
    }

    fn callback() -> Update {
        let json = json!({
            "update_id": 1,
            "callback_query": {
                "id": "7",
                "from": { "id": 42, "is_bot": false, "first_name": "Tester", "language_code": "ru" },
                "chat_instance": "1",
                "data": "page:2"
            }
        });
        let update: Update = serde_json::from_str(&json.to_string()).expect("couldn't build the update");
        assert!(matches!(update.kind, UpdateKind::CallbackQuery(_)), "{:?}", update.kind);
        update
    }

    fn dispatch(handler: UpdateHandler<HandlerError>) -> (ControlFlow<Result<(), HandlerError>, ()>, String) {
        dispatch_text(handler, "/grow")
    }

    fn dispatch_text(handler: UpdateHandler<HandlerError>, text: &str) -> (ControlFlow<Result<(), HandlerError>, ()>, String) {
        let (result, logs, _) = run(handler, text);
        (result, logs)
    }

    /// Dispatches a message with the given text and returns the outcome, the logs and how many
    /// `update` spans were created.
    fn run(handler: UpdateHandler<HandlerError>, text: &str) -> (ControlFlow<Result<(), HandlerError>, ()>, String, usize) {
        let buffer = Buffer::default();
        let writer = buffer.clone();
        let spans = UpdateSpanCounter::default();
        let subscriber = tracing_subscriber::registry()
            .with(tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(move || writer.clone()))
            .with(spans.clone());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build().expect("couldn't build a runtime");

        let result = tracing::subscriber::with_default(subscriber, || {
            runtime.block_on(handler.dispatch(dptree::deps![update(text), names()]))
        });
        let logs = String::from_utf8(buffer.0.lock().unwrap().clone()).expect("the logs are not UTF-8");
        (result.map_continue(|_| ()), logs, spans.0.load(Ordering::SeqCst))
    }

    fn update(text: &str) -> Update {
        let json = r#"{
            "update_id": 1,
            "message": {
                "message_id": 1,
                "date": 0,
                "chat": { "id": -1001234567890, "type": "supergroup", "title": "Test", "is_forum": false },
                "from": { "id": 42, "is_bot": false, "first_name": "Tester" },
                "text": "TEXT"
            }
        }"#.replace("TEXT", text);
        let update: Update = serde_json::from_str(&json).expect("couldn't build the update");
        assert!(matches!(update.kind, UpdateKind::Message(_)), "{:?}", update.kind);
        update
    }

    fn names() -> BotNames {
        BotNames::new(literal!(Username = "DickGrowerBot"), [])
    }

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl Write for Buffer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct UpdateSpanCounter(Arc<AtomicUsize>);

    impl<S: Subscriber> Layer<S> for UpdateSpanCounter {
        fn on_new_span(&self, attrs: &Attributes<'_>, _: &Id, _: Context<'_, S>) {
            if attrs.metadata().name() == "update" {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
}
