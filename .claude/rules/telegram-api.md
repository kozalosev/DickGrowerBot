---
paths:
  - "src/telegram_observer.rs"
  - "src/tests/telegram_observer.rs"
  - "src/errors/details.rs"
  - "src/errors/tests/details.rs"
  - "src/errors/flat.rs"
  - "src/errors/tests/flat.rs"
  - "src/errors/flood.rs"
  - "src/errors/tests/flood.rs"
  - "src/errors/handler.rs"
  - "src/errors/tests/handler.rs"
  - "src/errors/mod.rs"
  - "src/errors/moot.rs"
  - "src/errors/tests/moot.rs"
  - "src/errors/unreachable.rs"
  - "src/errors/tests/unreachable.rs"
  - "src/handlers/utils/tghack.rs"
  - "src/handlers/utils/tests/tghack.rs"
  - "src/domain/objects/tghack.rs"
  - "src/handlers/info/mod.rs"
  - "src/handlers/info/tests/info.rs"
  - "src/handlers/privacy/mod.rs"
  - "src/handlers/utils/callbacks.rs"
  - "src/handlers/utils/command_filter.rs"
  - "src/handlers/utils/incrementor.rs"
  - "src/handlers/utils/tests/incrementor.rs"
  - "src/handlers/utils/locks.rs"
  - "src/handlers/utils/tests/locks.rs"
  - "src/handlers/utils/mod.rs"
  - "src/handlers/utils/tests/utils.rs"
  - "src/handlers/utils/self_destruction.rs"
  - "src/handlers/utils/tests/self_destruction.rs"
  - "src/handlers/utils/tghack.rs"
  - "src/config/bot.rs"
---

## Observing the Telegram Bot API calls

The outgoing requests are watched by `TelegramObserver` (`src/telegram_observer.rs`), attached to
the bot in `config/bot.rs`. It implements `RequestObserver`, a hook **our teloxide fork** adds to
`Bot` (`crates/teloxide-core/src/observer.rs`), and the hook is meant to be contributed upstream.
The `teloxide` dependency in `Cargo.toml` points at the fork's `forked-master`: upstream's `master`
plus what the bot needs before upstream has it, merged in from `feature/request-observer` and from
upstream pull requests that are still open.

Each request produces three things:

* `telegram_request_duration_seconds{method,outcome}` — how long the call took. The failed calls
  are measured too, so a timeout (the slowest case there is) is in the histogram rather than
  missing from it. `outcome` is `ok` or one of the kinds `telegram_request_errors_total` uses.
* `telegram_request_errors_total{kind}` — the failures of that same call, from that same
  `errors::handler::classify`. One classification feeds both, so the two can't disagree. It is
  counted **here** rather than at the dispatcher's error handler, which is the only place that sees
  requests at all: the schedulers never reach a dispatcher, so a broadcast-wide outage left the
  counter flat. The observer sits under every adaptor, so it sees them and polling's `getUpdates`
  alike. One consequence worth knowing: `Throttle` retries after a flood wait and the observer is
  below it, so `rate_limited` counts every rejection where the handler only ever saw the last one.
  `ContextLoggingErrorHandler` now only logs.
* a `telegram_request` client span, so a slow API call is a child span of the handler's trace
  instead of an unattributed gap inside it.
* when the API answers with `ApiError::Unknown` — its way of saying it disliked the payload without
  saying which part — an `error` record carrying the serialized request body. That is the only way
  to find out which entity or which over-long text was rejected.

The observer sits *below* the adaptors, so the time `Throttle` holds a request back is not counted
as request time. A multipart request (the file-uploading methods) is a stream by then and has no
body to log; it is still measured.

Changing any of this means updating the Grafana dashboard in the server-configs repo, next to the
"Telegram API request errors by kind" panel.

## A failure that leaves nothing to do

Some of Telegram's refusals mean the request is already moot, and `errors::moot::Moot` names them:

| `kind` | Telegram says | Which is |
|---|---|---|
| `stale_query` | the callback or inline query is too old | a press answered after the client stopped waiting — an outage's backlog, a slow handler |
| `not_modified` | the edit changes nothing | a button pressed twice |
| `message_gone` | the message to edit or delete is not there | deleted by somebody, or by its own self-destruction, while a button on it was pressed |

**A handler carries on past them**: every answer to a query and every edit or deletion in
`handlers/` awaits through `IgnoreMoot::ignore_moot`, which turns them into `None` and logs at
`debug`. Without it the first of them ended the handler — an edit of a deleted message left the
query unanswered and its button spinning, and the update was logged as a failure. A new request of
those kinds goes through it too; a `send_message` does not, since none of the three can come back
from one.

They are still counted, as kinds of `telegram_request_errors_total` of their own rather than as
`api`, which therefore stays the count of requests that were really wrong. A few of them are normal;
a burst of `stale_query` says updates arrive late.

## A chat that doesn't let the bot write

The bot can be kicked, blocked or muted, and the chat can be deleted. Telegram then refuses every
message, and `errors::unreachable::is_chat_unreachable` names those refusals. Most of them have a
teloxide variant (`BotBlocked`, `BotKickedFromSupergroup`, …). The ones a group hits most often
arrive as `ApiError::Unknown`, so they are matched by their text: a muted bot gets
`not enough rights to send text messages to the chat`, `have no rights to send a message` or
`CHAT_WRITE_FORBIDDEN`.

**That is the chat's choice, not a failure of the bot**, so nothing about it is an error:

* `classify` gives it a kind of its own, `unreachable`, so `api` stays the count of requests that
  were really wrong, and `TelegramObserver` doesn't log the payload of such an `Unknown`;
* `trace_updates` logs a handler that ended on one at `info` (`the chat doesn't let the bot write`)
  instead of `an update failed`, and sends no apology, which Telegram would refuse too;
* every fallible `#[autometrics]` in `handlers/` takes `error_if = is_failure`, so such a handler is
  `result="ok"` and the alerts on `result="error"` (`DickGrowerBotImportFailed`) stay quiet. A test
  in `errors::unreachable` fails on a fallible handler without it.

**The chat is marked `is_unreachable` only on proof**, the same mark the shrink broadcast sets
(see `regular-shrink.md`). Every answer goes through `reply_html!`, a text `sendMessage` to the
chat of the message it answers, and a failure there comes back as `handlers::FailedReply`, which
names that chat. `trace_updates` marks it only when that reply was refused this way and its chat
is the update's. Any other refusal marks nothing. A request to another chat says nothing about
this one, and a refused photo or edit may leave text allowed.

## A flood wait on an edit

Edits pass by the `Throttle` (see `throttle.md`), yet Telegram limits them too: about 20 a minute
in a group, and a button pressed again and again gets there. The refusal is a
`RequestError::RetryAfter`, and it comes back to the handler at once.

**Nothing waits it out.** The waits Telegram gives on an edit are mostly tens of seconds, longer
than a button press can wait for its answer, and while a handler sleeps the chat's other updates
wait behind it (see `dispatcher.md`). Only about one in eight is a few seconds long.
`telegram_request_duration_seconds{method="EditMessageText", outcome="rate_limited"}` shows how
often they come, should a retry for the short ones ever seem worth it.

**The user still learns the outcome.** An edit that ends in a flood wait has nothing to show, so
the outcome goes into the answer to the query as an alert, `flood::FallBackToAlert`. A PvP
battle (`commands.pvp.results.alert`) and a confirmed loan do this: both have changed the database
by then, and the alert is the only place left to say what happened. An alert holds 200 UTF-16
units, so `fit_alert` cuts the text to that. Every other handler lets the error go, and
`trace_updates` answers it. What the next press on a battle's offer does is in `pvp.md`.

**It is neither a failure nor moot.** `trace_updates` finds the wait anywhere in the cause chain
(`flood::find`) and logs `telegram limits the requests in the chat` at `warn` with `retry_after`,
instead of `an update failed`; the sender gets `errors.flood_wait` with the seconds, not
`errors.internal`. `is_failure` leaves it out too, so autometrics counts the handler `ok`. Every
refusal is still `telegram_request_errors_total{kind="rate_limited"}`.

`flood_wait_answers_total{answer}` counts what was answered instead, and the "Flood-wait answers"
panel shows it: `result_alert` for an outcome told in an alert, `result_notification` and
`result_shown_later` for later presses on an unshown battle result, `apology` for
`errors.flood_wait`.

A paging callback (`answer_and_edit_page`) answers the query alongside the edit, so the apology
comes too late there and is dropped at `debug`: the page simply stays as it was.

## An id of an unexpected shape

The chat of an inline message is read out of its `inline_message_id` (`handlers/utils/tghack.rs`),
a format Telegram never documented. **A change to it has to be noticed the day it happens**, so
anything that doesn't decode is refused, logged at `error!` with the raw id, and counted in
`unexpected_telegram_ids_total{source="inline_message_id"}`; `DickGrowerBotUnexpectedTelegramId`
in server-configs fires on the first one. That includes a peer id no chat can have. The two ranges
it may fall in are TDLib's (`td/telegram/ChannelId.h`): channels and supergroups up to 10¹² − 2³¹,
and the direct-messages chats of channels (monoforums, Bot API ids `-2002…` to `-3999…`) from
10¹² + 2³¹ + 1 up to 3·10¹². A peer between or past them means the bytes aren't laid out the way
they are read, so nothing decoded from them is trusted, the message id included. `resolve_inline_message_id` is the one place that logs it; its
callers fall back without logging again.

The throttle is the backstop. teloxide's `ChatId::to_bare` panics on an id outside every range
Telegram assigns, and the throttle's worker used to call it for each request it sent: one such id
killed the worker, the requests waiting in it panicked, and the bot went on sending unthrottled
until a restart. The fork now throttles such a request like a private chat, logs
`Malformed chat id …`, and reports it as `ThrottledChatKind::Malformed`, which the bot counts as
`source="outgoing_chat_id"` under the same alert. The fork's `ChatId` knows the same two ranges,
so a direct-messages chat is throttled as a supergroup.

The topic of a direct-messages chat (`direct_messages_topic.topic_id`) is the user's id, so it
takes 64 bits: the fork's `TopicId` is an `i64`, because with an `i32` a message from any user
whose id is past 2³¹ fails to parse and is dropped as `Cannot parse an update`.

