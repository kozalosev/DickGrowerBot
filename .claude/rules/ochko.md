---
paths:
  - "src/handlers/ochko/**"
  - "src/domain/objects/ochko.rs"
---

## The 21 table

The group menu advertises `/ochko` in Russian and `/blackjack` in the other locales. Both commands
open the same table, and the effective language of the opening message chooses the display name.
A forum topic can have its own table. Lengths belong to the whole chat. The table deals after a
minute with two or more players. The host can start early once another player joins.

A single 52-card deck seats up to ten players. Even if all ten hands bust at 30 and the dealer
draws to 26, they use less than the 340 points in the deck with aces counted at one. Each player
gets two face-up cards, and the dealer keeps the second card hidden until the players have
finished. Face cards count as ten, and an ace counts as eleven when the hand can take it. The bot
advances at 21 or over, when a player stands, or after a minute with no answer. The dealer stands
on every 17 or higher. A dealer blackjack ends the round as soon as it is dealt.

Each seat settles against the dealer. A win adds the stake, a loss subtracts it, and a push
leaves the length as it was. A natural blackjack beats a drawn 21 and pays three for two in
whole centimeters rounded down.

Each table owns its deadline, bounded callback inbox, and photo message. The bot checks the
message id, seat, and move revision before applying a move. Tables live in the bot process.
A restart closes them. The centimeters move at the end, in a single database transaction that
checks all stakes under row locks. If someone has spent their stake before the result, the
round is canceled and the transaction rolls back.
