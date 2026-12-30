---
paths:
  - "src/domain/objects/bot_names.rs"
  - "src/domain/objects/tests/bot_names.rs"
  - "src/handlers/utils/command_filter.rs"
  - "src/handlers/utils/mod.rs"
  - "src/handlers/utils/tests/utils.rs"
  - "src/domain/primitives/username.rs"
  - "src/domain/primitives/tests/username.rs"
  - "src/domain/primitives/display_name.rs"
  - "src/domain/primitives/tests/display_name.rs"
  - "src/handlers/mod.rs"
  - "src/handlers/tests/checks.rs"
  - "src/repo/users.rs"
  - "migrations/54_users-username.sql"
  - "clippy.toml"
---

## The bot's usernames

A bot may hold several usernames (`@DickGrowerBot`, `@DickGrowerGame`, …), and a command addressed
to any of them is ours. `getMe` returns only the first, so `handlers::utils::fetch_bot_names` asks
`getChat` about the bot itself, whose `active_usernames` lists them all. It does so once, at
startup: a username added later starts working after a restart. If the call fails, the bot answers
to `getMe`'s name alone and logs a warning.

A username is a `Username`, kept without its `@` and shown with it. `new` (and with it parsing,
which the settings go through) takes one leading `@` off before checking, so what a person writes
and what `Display` wrote are both accepted; `literal!` takes the bare form only. A player's name is a
`DisplayName`, which is free text. The two never stand in for each other. An invalid name from
`active_usernames` is skipped with a warning; one from `getMe` would stop the bot at
startup, since without it no command could be told apart.

`domain::objects::BotNames` is a dependency of the dispatcher, and both places that tell our commands apart use it:
the command branches, through `filter_bot_command`, and `checks::is_our_command`, which serves the
rate limiter, the topics gate, the title keeper and the span-skipping in `trace_updates`. teloxide's
own `filter_command` passes `getMe`'s name to the parser, so it would refuse the others;
`clippy.toml` forbids it.

## A player's username

`Users.username` (migration 54) is the username the bot last saw on the player, without the `@`;
`NULL` for one without a username, or not seen since the column appeared. Every write of the row,
`Users::create_or_update`, sets it from the update's `from`, so it is as fresh as the player's last
`/grow`, inline query or `/mentions` — and goes `NULL` when they drop it.

A username belongs to one account at a time, and Telegram compares them ignoring case, so the
column has a unique index on `lower(username)`. Ours can be stale, though: whoever held a username
before may have let it go without the bot seeing them since. So `create_or_update` first takes the
username off any other row, in the same transaction. Two accounts claiming one username at the same
moment can still collide on the index, and the loser's upsert then fails; that takes a username
changing hands within a second.

## How a player's name is shown

Every name the bot prints goes through `DisplayName::escaped()`, and that is where a link in it is
defused: spammers put URLs into their display names, and Telegram would make them clickable in the
bot's message. Each link becomes the custom 🚫 emoji (a `<tg-emoji>`, which needs the bot to own a
Fragment username — it does).

The links are found by `linkify`, **after** the invisible `Format` characters are stripped, so a
zero-width space can't hide `t.me` from the check while Telegram still links it. A link with a
scheme always counts. A bare domain counts only if its TLD is in `KNOWN_TLDS`: `linkify` takes any
two letters for one, and `Mr.Smith` is a name, not a link. That list is what to extend when a spam
domain gets through. `linkify` never finds a bare domain under a non-ASCII TLD (`сайт.рф`), so the text
between its links goes through `IDN_LINK_REGEX` too, built from `KNOWN_IDN_TLDS`. That one runs on
the escaped text, which is safe because escaping changes nothing a domain is made of.

