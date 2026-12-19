---
paths:
  - "src/handlers/pvp.rs"
  - "src/handlers/utils/locks.rs"
  - "src/repo/unshown_battles.rs"
  - "migrations/55_unshown-battle-results.sql"
---

## The bet of an inline offer

An inline query asks for an offer with a number, alone (`@DickGrowerBot 100`) or after `pvp` or
any of its aliases, in any case (`@DickGrowerBot Pvp 100`, since a phone capitalizes the first
letter). The command alone (`@DickGrowerBot pvp`) offers `PVP_DEFAULT_BET`. The names come from
`BattleCommands`, so a new alias works here too. `inline_bet` is the
one parser, for the query and for the chosen result alike. An empty query lists every command, the
offer at `PVP_DEFAULT_BET` among them.

The offer's title in that list carries the bet near its start and stays short: a phone shows about
thirty characters of it, and a bet cut off there is why people kept asking how to change it.

## Optional: checking an inline PvP offer when it is posted

```
PVP_CHECK_INLINE_OFFER=true  # false => the initiator is checked only when the button is pressed
```

`/pvp` checks the initiator's length before it offers anything. An inline offer is built by
Telegram, so the earliest the bot can check it is `pvp_inline_chosen_handler`: if the initiator is
short of the bet, the posted message is edited into the `not_enough.initiator` notice, its button
goes, and it is scheduled as a `Notice` rather than an `Application`.

That is only possible where the chat can be decoded from the `inline_message_id` — a supergroup,
with `CHATS_MERGING_ENABLED` on. With merging off the battle itself keys the chat by
`chat_instance`, a different `Dicks` row than the decoded id names, so the check would look at the
wrong dick. Everywhere else the offer is posted unchecked, as before.

The check is one query per posted offer. Under high load, `false` drops it and leaves the check at
the press, which runs in every case anyway.

## Challenging one player

`/pvp` may name its opponent: a member picked from the list Telegram offers (a text mention), an
`@username`, or, when the command names nobody, the author of the message it replies to. The text
mention wins, then the `@username`, then the reply. The bet and the opponent come in either order
(`/pvp 100 @user`, `/pvp @user 100`), and an opponent without a number means `PVP_DEFAULT_BET`.
`BattleArgs` only splits the text; who the opponent is comes from the message's entities, which is
why a text mention spelled as several words still works. A reply to the opening message of a forum
topic is no reply: Telegram sets it on every message of the topic.

**Only the opponent can accept.** The button carries their id as a last part,
`pvp:<initiator>:<bet>:<timestamp>:<opponent>`, and anyone else who presses it gets `not_for_you`,
counted as `another_user`. A button without that part, every one posted before, is open to anyone
as it always was. `the_button_carries_the_opponent_when_there_is_one` checks that the widest data
still fits Telegram's 64 bytes.

**An `@username` is found in two steps**, because the Bot API can't turn a username into an id. The
bot looks it up in `Users.username` among the members of the chat, that is, whoever has a dick there
(see `bot-names-and-usernames.md`). That is only what it saw last, so it then asks `getChatMember`
whether the user is still in the chat and still holds the username: one request per such challenge.
A username it can't confirm gets `unknown_opponent`, counted as `not_found`, so only someone who has
played in the chat can be challenged by username. A text mention or a reply carries the user itself
and needs neither step.

A bot, a channel's post and an anonymous administrator (a message with `sender_chat`) are refused
with `invalid_opponent`; text where the opponent would be that names nobody gets the usage,
`no_args`. Both count as `invalid_argument`. Naming oneself is `same_person`.

**With `PVP_CHECK_ACCEPTOR_LENGTH` on, the opponent is checked when the challenge is posted**, as
well as at the press: a challenge they couldn't accept isn't posted, and the initiator gets
`not_enough.opponent`, counted as `not_enough_acceptor`. The check at the press stays, since the
opponent may lose length in between.

A refusal of `/pvp` goes out as a `Notice` and the challenge as an `Application`, as the inline
offer does. An inline offer can't name anyone: an inline query has no chat to look the opponent up in.

## A result that couldn't be shown

Telegram may refuse to edit the offer with a flood wait after the battle has been fought (see
`telegram-api.md`). The offer and its button then stay on the message, and the battle lock is gone
once the handler returns, so the next press would fight **another** battle for the same bet.

So such a result is kept in `Unshown_Battle_Results`, keyed by the message the way
`Scheduled_Message_Deletions` is: `chat_id` and `message_id`, or `inline_message_id`. The press
that fought it answers with the result as an alert (`show_alert`). A later press on that message
fights nothing: it tries the edit again with the stored text. Once the edit goes through, the row
is deleted; while Telegram still refuses, the press gets the stored result as a notification,
which disappears by itself.

Only a result that couldn't be shown is stored. One on its message needs nothing, since its button
is gone.

The message's self-destruction is cancelled only once the result is on the message. Until then
the message is still an offer and keeps its `Application` schedule. When self-destruction removes
it (`removed`, `removed_before`, `removed_on_retry`), a trigger on `Scheduled_Message_Deletions`
deletes its row, as there is no button left to press. A row whose message is never removed stays
for good: a press may come any time, and the row is what stops it fighting again.

`flood_wait_answers_total` counts the alerts, the notifications and the results shown later.
