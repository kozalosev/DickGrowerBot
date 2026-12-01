---
paths:
  - "src/handlers/ochko/**"
  - "src/domain/objects/ochko.rs"
---

## The 21 table

`/ochko 10` opens a table for a 10 cm stake in the chat. A forum topic can have its own table,
and the lengths still belong to the whole chat. After a minute the table deals automatically
with two or more players. The host can start early once another player joins.

A 36-card deck seats up to 18 players. Seats and cards are shuffled, and each player gets two
face-up cards. The bot advances at 21 or over, when a player stands, or after a minute with no
answer. If the deck runs out, the hands stand as dealt. A starting pair of aces counts as 21.
The highest score up to 21 wins. With several winners, each gets their stake back and an equal
share of the losses. Any extra whole centimeters go to the first winners in shuffled seat order.
If everyone goes over 21, all lengths stay the same.

Each table owns its deadline, bounded callback inbox, and photo message. The bot checks the
message id, seat, and move revision before applying a move. Tables live in the bot process.
A restart closes them. The centimeters move at the end, in a single database transaction that
checks all stakes under row locks. If someone has spent their stake before the result, the
round is canceled and the transaction rolls back.
