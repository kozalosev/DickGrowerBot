use rand::seq::SliceRandom;

use crate::domain::primitives::{Bet, LengthChange, UserId, Username};

const SUITS: [Suit; 4] = [Suit::Clubs, Suit::Diamonds, Suit::Hearts, Suit::Spades];
const RANKS: [Rank; 13] = [
    Rank::Two,
    Rank::Three,
    Rank::Four,
    Rank::Five,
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
pub const TABLE_CAPACITY: usize = 10;
pub const TARGET: u16 = 21;
const DEALER_MINIMUM: u16 = 17;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suit {
    Clubs,
    Diamonds,
    Hearts,
    Spades,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rank {
    Two,
    Three,
    Four,
    Five,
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
    dealer: Vec<Card>,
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
        score(&self.cards)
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
        Self::deal(players, deck)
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

    pub fn visible_dealer_cards(&self) -> &[Card] {
        if self.current().is_some() {
            &self.dealer[..1]
        } else {
            &self.dealer
        }
    }

    pub fn visible_dealer_score(&self) -> u16 {
        score(self.visible_dealer_cards())
    }

    pub fn play(&mut self, play: Play) {
        let Some(index) = self.current() else { return };
        self.revision += 1;

        match play {
            Play::Hit => self.players[index]
                .cards
                .push(self.deck.pop().expect("a card for the player")),
            Play::Stand => self.current += 1,
        }
        self.advance();
    }

    /// The net change for each seat, against the dealer. A natural pays three for two, rounded
    /// down to whole centimeters. A push leaves the stake with the player.
    pub fn payouts(&self, bet: Bet) -> Vec<LengthChange> {
        let dealer_score = score(&self.dealer);
        let dealer_blackjack = is_blackjack(&self.dealer);
        let bet = i64::from(bet.value());

        self.players
            .iter()
            .map(|player| {
                let score = player.score();
                let change = match (is_blackjack(player.cards()), dealer_blackjack) {
                    (true, true) => 0,
                    (true, false) => bet * 3 / 2,
                    (false, true) => -bet,
                    (false, false) if score > TARGET => -bet,
                    (false, false) if dealer_score > TARGET || score > dealer_score => bet,
                    (false, false) if score == dealer_score => 0,
                    (false, false) => -bet,
                };
                LengthChange::signed(change)
            })
            .collect()
    }

    fn deal(mut players: Vec<Player>, mut deck: Vec<Card>) -> Self {
        let mut dealer = Vec::with_capacity(2);
        for _ in 0..2 {
            for player in &mut players {
                player.cards.push(deck.pop().expect("two cards per seat"));
            }
            dealer.push(deck.pop().expect("two cards for the dealer"));
        }
        let current = if is_blackjack(&dealer) {
            players.len()
        } else {
            0
        };
        let mut round = Self {
            players,
            dealer,
            deck,
            current,
            revision: 0,
        };
        round.advance();
        round
    }

    fn advance(&mut self) {
        while self
            .players
            .get(self.current)
            .is_some_and(|player| player.score() >= TARGET)
        {
            self.current += 1;
        }
        if self.current().is_none() && self.players.iter().any(|player| player.score() <= TARGET) {
            while score(&self.dealer) < DEALER_MINIMUM {
                self.dealer
                    .push(self.deck.pop().expect("a card for the dealer"));
            }
        }
    }
}

impl Rank {
    fn points(self) -> u16 {
        match self {
            Self::Ace => 1,
            Self::Two => 2,
            Self::Three => 3,
            Self::Four => 4,
            Self::Five => 5,
            Self::Six => 6,
            Self::Seven => 7,
            Self::Eight => 8,
            Self::Nine => 9,
            Self::Ten | Self::Jack | Self::Queen | Self::King => 10,
        }
    }
}

fn score(cards: &[Card]) -> u16 {
    let total: u16 = cards.iter().map(|card| card.rank.points()).sum();
    if total + 10 <= TARGET && cards.iter().any(|card| card.rank == Rank::Ace) {
        total + 10
    } else {
        total
    }
}

fn is_blackjack(cards: &[Card]) -> bool {
    cards.len() == 2 && score(cards) == TARGET
}

#[cfg(test)]
mod test {
    use super::*;
    use Rank::*;

    #[test]
    fn a_full_deck_has_every_rank_and_suit_once() {
        let round = Round::new(players(TABLE_CAPACITY));
        let all: Vec<_> = round
            .deck
            .iter()
            .chain(&round.dealer)
            .chain(round.players().iter().flat_map(Player::cards))
            .copied()
            .collect();
        assert_eq!(all.len(), 52);
        for suit in SUITS {
            for rank in RANKS {
                assert_eq!(
                    all.iter()
                        .filter(|card| **card == Card { suit, rank })
                        .count(),
                    1
                );
            }
        }
    }

    #[test]
    fn face_cards_are_tens_and_aces_keep_the_best_non_bust_total() {
        for rank in [Ten, Jack, Queen, King] {
            assert_eq!(score(&cards(&[Ace, rank])), 21);
        }
        assert_eq!(score(&cards(&[Ace, Ace])), 12);
        assert_eq!(score(&cards(&[Ace, Six, Nine])), 16);
        assert_eq!(score(&cards(&[Ace, Ace, Nine, King])), 21);
        assert_eq!(score(&cards(&[Ace, Ten, King, Two])), 23);
    }

    #[test]
    fn the_dealer_hides_a_card_until_the_players_finish_and_stands_on_soft_17() {
        let mut round = deal(&[Ten, Nine, Six, Eight, King, Four, Ace, Two]);
        assert_eq!(round.visible_dealer_cards(), cards(&[Six]));
        assert_eq!(round.visible_dealer_score(), 6);
        round.play(Play::Stand);
        round.play(Play::Stand);
        assert_eq!(round.current(), None);
        assert_eq!(round.visible_dealer_cards(), cards(&[Six, Four, Ace]));
        assert_eq!(round.visible_dealer_score(), 21);
        assert_eq!(round.deck, cards(&[Two]));

        let mut soft_17 = deal(&[Ten, Nine, Ace, Eight, King, Six, King]);
        soft_17.play(Play::Stand);
        soft_17.play(Play::Stand);
        assert_eq!(soft_17.visible_dealer_score(), 17);
        assert_eq!(soft_17.deck, cards(&[King]));
    }

    #[test]
    fn a_dealer_blackjack_ends_the_round_and_pushes_against_a_player_blackjack() {
        let round = deal(&[Ace, Six, Ace, Jack, Ten, Queen]);
        assert_eq!(round.current(), None);
        assert_eq!(round.visible_dealer_cards(), cards(&[Ace, Queen]));
        assert_eq!(payouts(&round), [0, -5]);
    }

    #[test]
    fn a_player_blackjack_pays_three_for_two_and_beats_the_dealers_drawn_21() {
        let mut round = deal(&[Ace, Six, Six, Jack, Ten, Four, Five, Ace]);
        assert_eq!(round.current(), Some(1));
        round.play(Play::Hit);
        assert_eq!(round.players()[1].score(), 21);
        assert_eq!(round.visible_dealer_score(), 21);
        assert_eq!(payouts(&round), [7, 0]);
    }

    #[test]
    fn a_dealer_bust_pays_the_survivors_and_collects_from_busted_players() {
        let mut round = deal(&[Ten, Nine, Ten, Six, King, Six, King, Jack]);
        round.play(Play::Hit);
        assert_eq!(round.players()[0].score(), 26);
        round.play(Play::Stand);
        assert_eq!(round.visible_dealer_score(), 26);
        assert_eq!(payouts(&round), [-5, 5]);
    }

    fn players(count: usize) -> Vec<Player> {
        (1..)
            .take(count)
            .map(|id| Player::new(UserId::new(id), Username::from("player")))
            .collect()
    }

    fn cards(ranks: &[Rank]) -> Vec<Card> {
        ranks
            .iter()
            .map(|&rank| Card {
                suit: Suit::Spades,
                rank,
            })
            .collect()
    }

    fn deal(in_order: &[Rank]) -> Round {
        Round::deal(players(2), cards(in_order).into_iter().rev().collect())
    }

    fn payouts(round: &Round) -> Vec<i64> {
        round
            .payouts(Bet::new(5))
            .into_iter()
            .map(LengthChange::value)
            .collect()
    }
}
