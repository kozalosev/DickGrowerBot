use std::io::Write;
use std::ops::ControlFlow;
use serde_json::json;
use crate::config::AppConfig;
use crate::fake_telegram::FakeApi;
use crate::test_bot::{self, Chat, TestBot, GROUP_ID};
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
/// A chat that has kicked the bot is marked unreachable, and the update ends there, with no apology
/// sent to a chat that would refuse it too.
#[tokio::test]
async fn a_chat_that_refuses_the_bot_is_marked_unreachable() {
    let bot = TestBot::answering(AppConfig::default(), |method, body| match method {
        "SendMessage" => json!({ "ok": false, "error_code": 403,
            "description": "Forbidden: bot was kicked from the supergroup chat" }),
        _ => test_bot::default_answer(method, body),
    }).await;

    let answer = bot.send(test_bot::message(Chat::Group, "/grow")).await;
    assert_eq!(test_bot::methods(&answer), ["SendMessage"], "something was sent after the refusal");
    let unreachable = sqlx::query_scalar!("SELECT is_unreachable FROM Chats WHERE chat_id = $1", GROUP_ID)
        .fetch_one(&bot.db)
        .await.expect("the chat wasn't stored");
    assert!(unreachable);
}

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
