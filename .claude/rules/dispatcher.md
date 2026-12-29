---
paths:
  - "src/distribution.rs"
  - "src/tests/distribution.rs"
  - "src/main.rs"
  - "src/dispatcher.rs"
  - "src/tests/dispatcher.rs"
  - "src/test_bot.rs"
---

## The tree and what it is handed

`dispatcher::schema()` builds the tree every update goes through, wrapped in `trace_updates` (see
`observability.md`), and `dispatcher::Dependencies` is everything its handlers are handed besides the
update and the bot. `main.rs` builds the services, fills the struct and gives both to teloxide's
`Dispatcher`. A struct rather than a `deps!` list, so a service can't be left out without the build
failing. A handler that asks for something the map lacks is caught when the dispatcher is built:
it runs `dptree::type_check` and panics.

**`test_bot::TestBot` is the whole bot in a test**: the tree and every service `main.rs` builds,
over a fresh database and `FakeApi`. `send` runs one update through the tree and returns the
requests it made to Telegram; it fails when no branch takes the update, since a test would then
see the silence it may be checking for. `send_untaken` is its opposite, for what the bot leaves
alone, which in production goes to the default handler. `TestBot::answering` lets a test say what
Telegram answers, a refusal say, falling back on `test_bot::default_answer` for the rest; `test_bot::without_admins` is a chat
with no administrators. `test_bot::body_of` finds a request among those returned. The bot
runs with the user-service off; `TestBot::with_user_service` connects it to one, which in a test is
`users::fake::FakeUserService`. The module also builds the updates.
Its group is a supergroup, since only a supergroup's id is carried by an inline message's, and a
legacy group is there for what only those have (the setup message). The group's `chat_instance` is
a number in a string, as Telegram sends it, because the queries cast it to `bigint` to compare it
with a chat id. An update is read from JSON text:
from a `serde_json::Value` it comes out as `UpdateKind::Error`, which every branch passes by. A
handler's own tests use it too, where what matters is the path from the update to the answer.

**`dispatcher::tests` tests the order of the branches**, not only each gate on its own: a banned
user's command and press, a command and a press in a forbidden topic, a game command in a private
chat, a plain message in a group, an inline query and a chosen result, a late command and one over
the rate limit. The first test runs the same `type_check`, so a missing service fails `cargo test`
rather than the deploy.

## A filter hands on what it worked out

A filter that parses or looks something up is a `filter_map`, and the handler takes the result as a
parameter. A plain `filter` is for a yes or no the handler has no use for. Parsing in both places does
the work twice and leaves the handler an error for a case that can't happen.

dptree hands values over by type and clones them, so such a value is `Clone` and owns its data, and one
branch can't carry two values of one type.

**A button's data has three outcomes, not two** (`CallbackDataWithPrefix::from_press`, and
`requested_page` for the top's pages), and `checks::button` sorts them out before the handler, which
is given the data itself:

* another prefix, or none: `None`, and the next branch is tried;
* ours: `Some(Ok(data))`, handed to the handler;
* ours but unreadable, an old layout say: `Some(Err(e))`, which fails in `fail_unreadable_button`, so
  the error is logged and the player is told that something went wrong.

`parse(…).ok()` would treat the third like the first. The press would then fall through to
`inline_callback_handler`, which reads the data of an inline message's button as `uid:command` and
tells the player the button is someone else's, and the parsing error would never be logged.

## Which updates wait for which

teloxide's dispatcher gives every distribution key a worker of its own. **A worker handles its
updates one at a time**, awaiting everything the handler awaits, while different keys run
concurrently. An update with no key goes to a shared worker that handles everything at once.
`distribution::queue_of` picks the key:

| Update | Key | Why it needs an order |
|---|---|---|
| a message | `Chat(chat)` | `/promo` and `/support` are dialogues: the next message must find the state the previous one stored |
| a button press in a private chat | `Chat(chat)` | the same dialogues: the support button stores the state the user's next message is read against |
| a button press in a group or on an inline message | `Presses(user)` | toggles (`/mentions` here) read the old value in the same statement that writes the new one, so two taps at once would both start from the same value |
| `my_chat_member` | `Membership(chat)` | `remember_bot_rights` writes whatever the update says, so an older update handled last would leave old rights in the cache |
| an inline query, a chosen result | none | nothing to keep in order |

**The point is that a throttled send holds back only its own queue.** The throttle lets a
supergroup send 20 messages a minute (see `throttle.md`), and a handler that sends the next reply
waits in `send_message` until a slot frees up: up to a minute. teloxide's default key, the chat's
id, would put everything else from that chat behind it: button presses and membership changes,
which send no messages and do nothing the throttle limits (answers, edits). They get queues of
their own so that they don't wait for the chat's commands.

**Dialogue state is kept per chat** (`CachedDialogueStorage`), so every update that reads or writes
it has to share the chat's queue. teloxide's default key gives that pairing for free; here it is
kept by sending a press in a private chat to `Chat(chat)`. **A dialogue can't be held in a group**:
`CachedDialogueStorage::update_dialogue` refuses to store a state for a chat that isn't private
(`DialogueStorageError::NotPrivate`), so a group dialogue fails on its first step instead of racing
its presses. The storage can't tell a safe dialogue from an unsafe one, since the buttons live in
the handlers, so it refuses them all.

**Adding a dialogue to groups.** A dialogue advanced by messages alone is safe there already: a
group's messages share `Chat(chat)`, so each step finds the state the previous one left. It needs
only a way past the refusal for its own storage, while every other storage keeps refusing: a
constructor that opts in (`CachedDialogueStorage::new_for_groups`), or a parameter of `new` taking
an enum (`Chats::PrivateOnly` / `Chats::GroupsToo`). The opt-in is the author's statement that
nothing but messages advances the dialogue. One with buttons needs more: its presses must reach
`Chat(chat)` as well, which `queue_of` can only tell from the update itself, so the buttons have to
carry a mark of the dialogue in their data, written in one place.

**In a group, a press is keyed by its user, not by its chat.** Button handlers there edit or answer
and never send, so a user's presses don't queue behind anything slow. Nothing in them needs the
order of presses across users either: PvP takes `BattleLocks`, and taking a loan locks the
player's row. Settings changes by two admins at once merge in SQL (`allow_topic`,
`set_cleanup_group`).

**A queue has no bound in webhook mode.** The dispatcher hands updates to the workers in one loop.
With a bounded queue, a busy chat's full queue made that loop wait for a slot and stopped the
updates of every chat (#220): the webhook listener answers Telegram at once and keeps whatever
arrives, so the bound only moved the backlog in front of the loop. The fork's dispatcher asks the
listener (`UpdateListener::backpressure`) and gives the workers unbounded queues when it has none,
which is the webhook. Polling keeps teloxide's 64, since there a stalled loop stops asking for
updates and they wait at Telegram. Nothing in `main.rs` picks this; it follows the listener.

**What is left** is the busy chat itself: its messages still queue behind its replies held by the
throttle, so its commands are answered late, and its queue grows in memory meanwhile.

**That is what the backlog report shows.** `on_worker_backlog` calls
`distribution::report_backlog` when a queue grows to a minute of answers in a supergroup
(`THROTTLE_MESSAGES_PER_MIN_SUPERGROUP` updates) and again when it empties:

* `dispatcher_backlogged_queues` — the queues backlogged right now;
* `dispatcher_backlogs_total` — how many times one got there, including those that cleared between
  two scrapes;
* `a queue of updates is backlogged` / `a backlogged queue of updates is clear again` — the log
  lines, with the queue, its `chat_id` (or `uid` for presses) and the length.

It overlaps with `telegram_throttle_wait_seconds` (see `throttle.md`), which shows the cause, a
send held back, but only once the send goes, and without the chat. Which of the two is more useful
is still to be seen; both are on the dashboard.

Telegram limits edits too, about 20 a minute in a group, and the throttle doesn't cover them. A
refused edit fails at once instead of waiting, so it doesn't hold a queue. What it does to the
handler is #224.
