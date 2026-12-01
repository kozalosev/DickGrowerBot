use rand::seq::SliceRandom;

use crate::domain::primitives::{Bet, LengthChange, UserId, Username};

const SUITS: [Suit; 4] = [Suit::Clubs, Suit::Diamonds, Suit::Hearts, Suit::Spades];
const RANKS: [Rank; 9] = [
    Rank::Six,
    Rank::Seven,
    Rank::Eight,
    Rank::Nine,
    Rank::Ten,
    Rank::Jack,
    Rank::Queen,
    Rank::King,
    Rank::Ace,
];
pub const TABLE_CAPACITY: usize = SUITS.len() * RANKS.len() / 2;
pub const TARGET: u16 = 21;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suit {
    Clubs,
    Diamonds,
    Hearts,
    Spades,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rank {
    Six,
    Seven,
    Eight,
    Nine,
    Ten,
    Jack,
    Queen,
    King,
    Ace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
    pub suit: Suit,
    pub rank: Rank,
}

pub struct Player {
    pub uid: UserId,
    pub name: Username,
    cards: Vec<Card>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Play {
    Hit,
    Stand,
}

pub struct Round {
    players: Vec<Player>,
    deck: Vec<Card>,
    current: usize,
    revision: u32,
}

impl Player {
    pub fn new(uid: UserId, name: Username) -> Self {
        Self {
            uid,
            name,
            cards: Vec::new(),
        }
    }

    pub fn cards(&self) -> &[Card] {
        &self.cards
    }

    pub fn score(&self) -> u16 {
        if matches!(
            self.cards.as_slice(),
            [
                Card {
                    rank: Rank::Ace,
                    ..
                },
                Card {
                    rank: Rank::Ace,
                    ..
                }
            ]
        ) {
            return TARGET;
        }
        self.cards.iter().map(|card| card.rank.points()).sum()
    }
}

impl Round {
    pub fn new(mut players: Vec<Player>) -> Self {
        assert!((2..=TABLE_CAPACITY).contains(&players.len()));
        let mut rng = rand::rng();
        let mut deck: Vec<_> = SUITS
            .into_iter()
            .flat_map(|suit| RANKS.map(|rank| Card { suit, rank }))
            .collect();
        deck.shuffle(&mut rng);
        players.shuffle(&mut rng);

        for _ in 0..2 {
            for player in &mut players {
                player.cards.push(deck.pop().expect("two cards per seat"));
            }
        }

        let mut round = Self {
            players,
            deck,
            current: 0,
            revision: 0,
        };
        round.advance();
        round
    }

    pub fn players(&self) -> &[Player] {
        &self.players
    }

    pub fn current(&self) -> Option<usize> {
        (self.current < self.players.len()).then_some(self.current)
    }

    pub fn revision(&self) -> u32 {
        self.revision
    }

    pub fn best_score(&self) -> Option<u16> {
        self.players
            .iter()
            .map(Player::score)
            .filter(|&score| score <= TARGET)
            .max()
    }

    pub fn play(&mut self, play: Play) {
        let Some(index) = self.current() else { return };
        self.revision += 1;

        match play {
            Play::Hit => {
                if let Some(card) = self.deck.pop() {
                    self.players[index].cards.push(card);
                }
            }
            Play::Stand => self.current += 1,
        }
        self.advance();
    }

    /// The net change for each seat. Tied winners divide the losses, with any spare whole
    /// centimeters going to the first winners in the shuffled seat order.
    pub fn payouts(&self, bet: Bet) -> Vec<LengthChange> {
        let Some(best) = self.best_score() else {
            return vec![LengthChange::signed(0); self.players.len()];
        };
        let winners = i64::try_from(
            self.players
                .iter()
                .filter(|player| player.score() == best)
                .count(),
        )
        .expect("the number of seats fits in i64");
        let losers =
            i64::try_from(self.players.len()).expect("the number of seats fits in i64") - winners;
        let bet = i64::from(bet.value());
        let (share, mut remainder) = (bet * losers / winners, bet * losers % winners);

        self.players
            .iter()
            .map(|player| {
                if player.score() != best {
                    return LengthChange::signed(-bet);
                }
                let extra = i64::from(remainder > 0);
                remainder -= extra;
                LengthChange::signed(share + extra)
            })
            .collect()
    }

    fn advance(&mut self) {
        if self.deck.is_empty() {
            self.current = self.players.len();
        }
        while self
            .players
            .get(self.current)
            .is_some_and(|player| player.score() >= TARGET)
        {
            self.current += 1;
        }
    }
}

impl Rank {
    fn points(self) -> u16 {
        match self {
            Self::Jack => 2,
            Self::Queen => 3,
            Self::King => 4,
            Self::Six => 6,
            Self::Seven => 7,
            Self::Eight => 8,
            Self::Nine => 9,
            Self::Ten => 10,
            Self::Ace => 11,
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use Rank::*;

    #[test]
    fn scores_court_cards_and_a_starting_pair_of_aces() {
        assert_eq!(player(1, &[Jack, Queen, King, Ace]).score(), 20);
        assert_eq!(player(1, &[Ace, Ace]).score(), TARGET);
        assert_eq!(player(1, &[Jack, Ace, Ace]).score(), 24);
    }

    #[test]
    fn a_hit_to_21_advances_and_a_stand_keeps_the_hand() {
        let mut round = round(&[&[Six, Ten], &[Seven, King], &[Eight, King]]);
        round.deck.push(Card {
            suit: Suit::Hearts,
            rank: Ten,
        });
        round.play(Play::Hit);
        assert_eq!(round.players()[0].score(), 26);
        assert_eq!(round.current(), Some(1));

        round.deck.push(Card {
            suit: Suit::Diamonds,
            rank: Ten,
        });
        round.play(Play::Hit);
        assert_eq!(round.players()[1].score(), TARGET);
        assert_eq!(round.current(), Some(2));
        round.play(Play::Stand);
        assert_eq!(round.players()[2].cards().len(), 2);
        assert_eq!(round.current(), None);
        assert_eq!(round.revision(), 3);
    }

    #[test]
    fn the_last_card_finishes_the_table() {
        let mut round = round(&[&[Six, Seven], &[Eight, Nine]]);
        round.play(Play::Hit);
        assert_eq!(round.current(), None);
        assert_eq!(round.players()[0].score(), 15);
    }

    #[test]
    fn tied_winners_split_the_pot_in_whole_centimeters() {
        let round = round(&[&[Ace, Ten], &[Six, Seven, Eight], &[Nine, Ten]]);
        let changes: Vec<_> = round
            .payouts(Bet::new(5))
            .into_iter()
            .map(LengthChange::value)
            .collect();
        assert_eq!(changes, [3, 2, -5]);
    }

    #[test]
    fn all_bust_or_all_tie_returns_all_stakes() {
        for ranks in [[Ace, Ten, King], [Jack, Ten, King]] {
            let round = round(&[&ranks, &ranks]);
            assert!(
                round
                    .payouts(Bet::new(5))
                    .iter()
                    .all(|change| change.is_zero())
            );
        }
    }

    fn player(uid: u64, ranks: &[Rank]) -> Player {
        let mut player = Player::new(UserId::new(uid), Username::from("player"));
        player.cards = ranks
            .iter()
            .map(|&rank| Card {
                suit: Suit::Spades,
                rank,
            })
            .collect();
        player
    }

    fn round(hands: &[&[Rank]]) -> Round {
        let players = (1..)
            .zip(hands)
            .map(|(id, ranks)| player(id, ranks))
            .collect();
        let deck = vec![Card {
            suit: Suit::Clubs,
            rank: Jack,
        }];
        Round {
            players,
            deck,
            current: 0,
            revision: 0,
        }
    }
}
