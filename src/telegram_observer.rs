#[cfg(test)]
#[path = "tests/telegram_observer.rs"]
mod tests;

use std::borrow::Cow;
use std::time::Duration;
use teloxide::observer::{RequestBody, RequestObservation, RequestObserver};
use teloxide::{ApiError, RequestError};
use tracing::Span;
use crate::errors::flat::flat;
use crate::errors::handler::classify;
use crate::metrics::{TELEGRAM_REQUEST_DURATION, TELEGRAM_REQUEST_ERRORS};
use crate::telegram_backoff::TelegramBackoff;

/// How much of a request body is kept for the rejection log below.
///
/// The copy is made for every request and read by roughly none of them, and it is held for as long
/// as the request is in flight — so its size is what a broadcast pays, per message, times everything
/// in flight at once. A prefix names the method and the first entities, which is what the log is
/// read for; the tail of a leaderboard never said which part Telegram disliked.
const MAX_LOGGED_BODY: usize = 4096;

/// Watches every request the bot sends to the Telegram Bot API and turns it into three signals:
/// the `telegram_request_duration_seconds` histogram, a client span the request's latency can be
/// seen in, and — when the API rejects a request it doesn't have a proper error code for — a log
/// record carrying the payload that caused it.
///
/// It is attached to the bot in [`crate::config::BotConfig::build_bot`] and sits below the
/// adaptors, so the time [`teloxide::adaptors::Throttle`] spends holding a request back is not
/// counted as request time.
///
/// The rate-limit refusals are also told to [`TelegramBackoff`], which is how the requests nobody waits
/// for learn to step aside.
pub struct TelegramObserver(pub TelegramBackoff);

/// A request in flight: what was sent, and the span that stays open until the answer arrives.
pub struct PendingRequest {
    method: &'static str,
    body: Option<Vec<u8>>,
    span: Span,
    backoff: TelegramBackoff,
}

impl RequestObserver for TelegramObserver {
    fn on_request(&self, method: &'static str, body: RequestBody<'_>) -> Box<dyn RequestObservation> {
        let span = tracing::info_span!("telegram_request",
            otel.kind = "client", rpc.system = "telegram", rpc.method = method);
        Box::new(PendingRequest {
            method,
            body: body.json().map(head),
            span,
            backoff: self.0.clone(),
        })
    }
}

impl RequestObservation for PendingRequest {
    fn on_response(self: Box<Self>, elapsed: Duration, outcome: Result<(), &RequestError>) {
        let label = outcome.map_or_else(classify, |()| "ok");
        TELEGRAM_REQUEST_DURATION.record(self.method, label, elapsed.as_secs_f64());
        // One classification feeds both, so the histogram's `outcome` and the counter's `kind` can
        // never disagree. Counted here rather than at the dispatcher because this sits below every
        // adaptor, and so sees the schedulers' requests too — which the dispatcher never does.
        if outcome.is_err() {
            TELEGRAM_REQUEST_ERRORS.record(label);
        }
        if let Err(RequestError::RetryAfter(_)) = outcome {
            self.backoff.record_refusal();
        }

        // `ApiError::Unknown` is the answer Telegram gives when it dislikes something about the
        // payload itself — a broken entity, an over-long text — and the message alone never says
        // which part. The body is the only way to find out, so it is logged with it. A refusal
        // classified otherwise, such as a chat that muted the bot, says nothing about the payload.
        if let Err(err @ RequestError::Api(ApiError::Unknown(_))) = outcome && label == "api" {
            let payload = self.body.as_deref()
                .map(String::from_utf8_lossy)
                .unwrap_or(Cow::Borrowed("<multipart>"));
            self.span.in_scope(|| tracing::error!(method = %self.method, payload = %payload,
                error = flat!(err), "the Telegram API rejected the request"));
        }
    }
}

/// The first [`MAX_LOGGED_BODY`] bytes. The reader is `from_utf8_lossy`, so a cut landing inside a
/// character costs a replacement mark and nothing else.
fn head(body: &[u8]) -> Vec<u8> {
    body[..body.len().min(MAX_LOGGED_BODY)].to_vec()
}
