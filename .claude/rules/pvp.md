---
paths:
  - "src/handlers/pvp/**"
  - "src/repo/unshown_battles.rs"
  - "migrations/55_unshown-battle-results.sql"
---

## The bet of an inline offer

An inline query asks for an offer with a number, alone (`@DickGrowerBot 100`) or after `pvp` or
any of its aliases, in any case (`@DickGrowerBot Pvp 100`, since a phone capitalizes the first
letter). The number may carry its unit, with a space or without (`100 cm`, `100см`, `100厘米`), as in
`/pvp`; `CENTIMETERS` lists the spellings of every language. The command alone
(`@DickGrowerBot pvp`) offers `PVP_DEFAULT_BET`. The names come from `BattleCommands`, so a new alias
works here too. `inline_offer` is the one parser, for the query and for the chosen result alike. An
empty query, or any other that asks for no offer, lists every command, the offer at
`PVP_DEFAULT_BET` among them.

**A number may be typed in other digits than 0-9**, in the command and inline alike: Persian (`۱۰`),
Eastern Arabic (`١٠`) and full-width ones (`１０`). `pvp_typed_bets_total{digits}` shows how often each
kind is used: once per `/pvp` with a bet or posted offer, never per query, and not at all for a
default bet. It counts bets, not players.

**A chosen offer is recognized by its result id, not by its query**, since an offer picked from that
list has a query with no bet in it. `pvp_inline_chosen_handler` takes such a one for an open offer at
`PVP_DEFAULT_BET`, so it is checked and scheduled like the rest.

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

**The bet may be a percentage** (`/pvp 10%`, `/pvp 10 %`), a whole one from 0 to 100, of the initiator's own
length in the chat. It is rounded up, so a small share is still a bet, and the offer shows and
carries centimeters: what the players agreed on doesn't move with the length. A percentage out of
range gets `share_out_of_range`. An inline offer takes none: its text and button are built before
the bot knows the chat, so there is no length to count from, and `@DickGrowerBot 10%` gets the full
list like any other text.

**Only the opponent can accept.** The button carries their id as a last part,
`pvp:<initiator>:<bet>:<timestamp>:<opponent>`, and anyone else who presses it gets `not_for_you`,
counted as `another_user`. A button without that part, every one posted before, is open to anyone
as it always was. `the_button_carries_the_opponent_when_there_is_one` checks that the widest data
still fits Telegram's 64 bytes.

The button is read in one more place: `/keep` takes the initiator from it (`offer_initiator`) to
let only them keep the offer (see `self-destruction.md`). A change to the layout has to keep the
initiator first.

**An `@username` is found in two steps**, because the Bot API can't turn a username into an id. The
bot looks it up in `Users.username` among the members of the chat, that is, whoever has a dick there
(see `bot-names-and-usernames.md`). That is only what it saw last, so it then asks `getChatMember`
whether the user is still in the chat and still holds the username: one request per such challenge.
A username it can't confirm gets `unknown_opponent`, counted as `not_found`, so only someone who has
played in the chat can be challenged by username. A text mention or a reply carries the user itself
and needs neither step.

A bot, a channel's post and an anonymous administrator (a message with `sender_chat`) are refused
with `invalid_opponent`; text where the opponent would be that names nobody gets the usage,
`no_args`. An integer that can't be a bet, negative or above `Bet::MAX` (`/pvp -5`,
`/pvp 4294967296`), is still the bet and not a name, and gets `bet_out_of_range` with the range,
before any opponent is looked up. All of them count as `invalid_argument`. Naming oneself is
`same_person`.

**With `PVP_CHECK_ACCEPTOR_LENGTH` on, the opponent is checked when the challenge is posted**, as
well as at the press: a challenge they couldn't accept isn't posted, and the initiator gets
`not_enough.opponent`, counted as `not_enough_acceptor`. The check at the press stays, since the
opponent may lose length in between.

A refusal of `/pvp` goes out as a `Notice` and the challenge as an `Application`, as the inline
offer does.

## Challenging one player inline

An inline query may carry an `@username` anywhere among its words (`pvp 100 @user`, `@user 100`,
`@user` alone for `PVP_DEFAULT_BET`); `inline_offer` parses it with the bet, and two of them name
nobody. The offer is then targeted like a `/pvp` one: the button carries the opponent's id, the
title and the text name them by the `@username`, which Telegram links and which notifies them.

**The lookup is weaker than `/pvp`'s**, because an inline query has no chat. The username is looked
up in `Users.username` across every player, that is, whoever has a dick somewhere
(`find_player_by_username`), and nothing confirms it: there is no chat to ask `getChatMember` in.
So it is as fresh as that player's last `/grow`, and a username that has since gone to somebody the
bot hasn't seen still names its previous holder. Nothing checks that the opponent is in the chat
the offer is posted to either; if they aren't, nobody can accept and the offer expires.

**A refusal is a button above the empty results**, since an inline answer holds no text: an
unknown or malformed username (`unknown_player`, the word as typed) or oneself (`same_person`).
Pressing it opens the bot with `/start pvp-rejected-<reason>`, which explains that refusal
(`commands.pvp.inline_refusals`). **The press is what counts** as a rejected `/pvp`, `not_found` or
`same_person`, read off the parameter (`inline_refusal_explanation`), and not as a `/start`. The query itself isn't counted: one is sent on every keystroke, so a username
being typed would count once per letter.

**The chosen result looks the opponent up again, narrower where it can.** With
`PVP_CHECK_INLINE_OFFER` on and the chat known (see above), it looks among that chat's members
(`find_chat_member_by_username`, as `/pvp` does): an opponent who hasn't played there turns the
posted offer into `unknown_opponent`, counted as `not_found`. So an offer listed for `@x`, who plays
somewhere, may be taken back the moment it lands in a chat `@x` has never played in; the query
can't know which chat that will be. It is the same one query either way. Elsewhere the lookup stays
across all players, and a username that changed hands since the query only loses the opponent's
check.

`PVP_CHECK_ACCEPTOR_LENGTH` also checks the opponent then: an offer they couldn't accept turns into
`not_enough.opponent`, counted as `not_enough_acceptor`. The check at the press stays, and it refuses
someone with no dick in the chat whatever the settings.

## Calling an offer off

The second button under an offer, `/pvp` or inline, calls it off. The initiator withdraws the offer,
and the opponent it is aimed at may decline it, each with a text of their own (`results.withdrawn`,
`results.declined`); anyone else gets the `another_user` alert. The message loses its buttons and
goes `MSG_SELFDESTRUCT_WARNING` later, if it was going to go at all (`SelfDestructionService::count_as_warned`,
see `self-destruction.md`). It is the user's own decision, so it isn't counted as a rejection:
`pvp_offers_called_off_total{side}` counts it, as `initiator` or `opponent`, once the message says so.

The button's data is the offer's with one part more,
`pvp:<initiator>:<bet>:<timestamp>:<opponent or nothing>:x` (`BattleCallbackData::refusal`). Data
without the mark is the button that accepts.

* **A press is decided first and carried out after.** Who pressed is checked before the lock, so a
  stranger's press doesn't hold it. Then the offer's state is loaded, and `decide` picks one
  `OfferPress` from it and the button, with no database or Telegram.
* **Both buttons take one lock**, keyed by what they share (`offer_key`), so an offer can't be fought
  and called off at once.
* **A refused message is remembered for `PVP_LOCK_TIME`** (`BattleLocks::remember_refusal`). A screen
  that hasn't updated yet still shows "Attack!", and that press must not fight a withdrawn offer: it
  gets `already_refused`, counted as `withdrawn`. The key is the message and not the offer, because
  Telegram caches the inline results and may post the same data again as a new offer.
* **A fought battle can't be called off.** If its result couldn't be shown (see below), either button
  shows it.
* **A refusal Telegram won't show didn't happen.** After a flood wait on the edit the offer still has
  its buttons, so it stands, and the user is told to wait.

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
