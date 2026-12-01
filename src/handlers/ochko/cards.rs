use crate::domain::objects::ochko::{Card, Rank, Round, Suit, TARGET};

const WIDTH: usize = 288;
const SCALE: usize = 3;
const CARD_WIDTH: usize = 22;
const CARD_HEIGHT: usize = 34;
const CARD_STEP: usize = CARD_WIDTH - 3;
const FIRST_CARD_X: usize = 43;
const ROW_HEIGHT: usize = 42;

type Color = [u8; 3];
const INK: Color = [22, 32, 33];
const FELT: Color = [22, 66, 59];
const FELT_INSET: Color = [28, 82, 70];
const GOLD: Color = [225, 174, 94];
const BRASS: Color = [144, 106, 66];
const IVORY: Color = [255, 242, 211];
const PAPER_EDGE: Color = [214, 191, 155];
const RED: Color = [169, 50, 55];
const CORAL: Color = [249, 145, 127];

pub(super) fn lobby() -> Result<Vec<u8>, png::EncodingError> {
    let mut table = Canvas::table(128);
    for (x, y) in [
        (WIDTH / 2 - 50, 37),
        (WIDTH / 2 - 13, 35),
        (WIDTH / 2 - 31, 45),
    ] {
        table.card_frame(x, y, 53, 77);
        table.rect(x + 4, y + 4, 45, 69, INK);
        table.rect(x + 6, y + 6, 41, 65, FELT);
        for dot_y in (y + 10..y + 70).step_by(4) {
            for dot_x in (x + 9 + (dot_y % 8)..x + 46).step_by(8) {
                table.rect(dot_x, dot_y, 1, 1, BRASS);
            }
        }
        table.rect(x + 13, y + 23, 27, 31, INK);
        table.rect(x + 14, y + 24, 25, 29, FELT_INSET);
        table.pattern(x + 16, y + 38, suit_pixels(Suit::Spades), 3, GOLD);
    }
    table.encode()
}

pub(super) fn round(round: &Round) -> Result<Vec<u8>, png::EncodingError> {
    let mut table = Canvas::table(42 + ROW_HEIGHT * (round.players().len() + 1));
    table.hand(
        34,
        "D",
        round.visible_dealer_cards(),
        round.visible_dealer_score(),
        GOLD,
    );
    if round.current().is_some() {
        table.card_back(FIRST_CARD_X + CARD_STEP, 34);
    }
    for (index, player) in round.players().iter().enumerate() {
        let y = 34 + (index + 1) * ROW_HEIGHT;
        let active = round.current() == Some(index);
        let accent = if active { GOLD } else { BRASS };
        table.hand(
            y,
            &(index + 1).to_string(),
            player.cards(),
            player.score(),
            accent,
        );
    }
    table.encode()
}

struct Canvas {
    height: usize,
    pixels: Vec<u8>,
}

impl Canvas {
    fn table(height: usize) -> Self {
        let mut table = Self {
            height,
            pixels: INK.repeat(WIDTH * height * SCALE * SCALE),
        };
        table.rect(2, 2, WIDTH - 4, height - 4, BRASS);
        table.rect(4, 4, WIDTH - 8, height - 8, FELT);
        table.rect(4, 4, WIDTH - 8, 24, FELT_INSET);
        table.rect(4, 27, WIDTH - 8, 1, BRASS);
        table.rect(WIDTH / 2 - 16, 8, 32, 15, INK);
        table.label(WIDTH / 2 - 7, 10, "21", 2, GOLD);

        for x in (10..WIDTH / 2 - 24)
            .chain(WIDTH / 2 + 24..WIDTH - 9)
            .step_by(4)
        {
            let height = if x % 5 == 0 { 8 } else { 4 };
            table.rect(x, 23 - height, 1, height, BRASS);
        }
        table
    }

    fn hand(&mut self, y: usize, label: &str, cards: &[Card], score: u16, accent: Color) {
        self.rect(9, y - 2, WIDTH - 18, ROW_HEIGHT - 3, FELT_INSET);
        self.rect(9, y - 2, 2, ROW_HEIGHT - 3, accent);
        self.rect(15, y + 9, 23, 17, INK);
        self.label(27 - label.len() * 4, y + 12, label, 2, accent);

        for (index, &card) in cards.iter().enumerate() {
            self.card(FIRST_CARD_X + index * CARD_STEP, y, card);
        }
        let score_color = if score > TARGET { CORAL } else { IVORY };
        self.rect(WIDTH - 28, y + 9, 19, 17, INK);
        self.label(WIDTH - 25, y + 12, &format!("{score:02}"), 2, score_color);
    }

    fn card(&mut self, x: usize, y: usize, card: Card) {
        self.card_frame(x, y, CARD_WIDTH, CARD_HEIGHT);
        let color = match card.suit {
            Suit::Diamonds | Suit::Hearts => RED,
            Suit::Clubs | Suit::Spades => INK,
        };
        let rank = match card.rank {
            Rank::Two => "2",
            Rank::Three => "3",
            Rank::Four => "4",
            Rank::Five => "5",
            Rank::Six => "6",
            Rank::Seven => "7",
            Rank::Eight => "8",
            Rank::Nine => "9",
            Rank::Ten => "10",
            Rank::Jack => "J",
            Rank::Queen => "Q",
            Rank::King => "K",
            Rank::Ace => "A",
        };
        self.label(x + 3, y + 3, rank, 2, color);
        self.pattern(x + 4, y + 14, suit_pixels(card.suit), 2, color);
        self.label(
            x + CARD_WIDTH - 3 - (4 * rank.len() - 1),
            y + 28,
            rank,
            1,
            color,
        );
    }

    fn card_back(&mut self, x: usize, y: usize) {
        self.card_frame(x, y, CARD_WIDTH, CARD_HEIGHT);
        self.rect(x + 3, y + 3, CARD_WIDTH - 6, CARD_HEIGHT - 6, INK);
        self.rect(x + 4, y + 4, CARD_WIDTH - 8, CARD_HEIGHT - 8, FELT);
        self.pattern(x + 4, y + 10, suit_pixels(Suit::Spades), 2, GOLD);
    }

    fn card_frame(&mut self, x: usize, y: usize, width: usize, height: usize) {
        self.rect(x + 1, y + 2, width, height, INK);
        self.rect(x, y + 1, width, height - 2, PAPER_EDGE);
        self.rect(x + 1, y, width - 2, height, PAPER_EDGE);
        self.rect(x + 1, y + 1, width - 2, height - 3, IVORY);
    }

    fn label(&mut self, x: usize, y: usize, text: &str, scale: usize, color: Color) {
        for (index, glyph) in text.chars().enumerate() {
            self.pattern(x + index * scale * 4, y, glyph_pixels(glyph), scale, color);
        }
    }

    fn pattern(&mut self, x: usize, y: usize, rows: &[&str], scale: usize, color: Color) {
        for (dy, row) in rows.iter().enumerate() {
            for (dx, pixel) in row.bytes().enumerate() {
                if pixel == b'#' {
                    self.rect(x + dx * scale, y + dy * scale, scale, scale, color);
                }
            }
        }
    }

    fn rect(&mut self, x: usize, y: usize, width: usize, height: usize, color: Color) {
        debug_assert!(x + width <= WIDTH && y + height <= self.height);
        let x = x * SCALE;
        for row in y * SCALE..(y + height) * SCALE {
            let start = (row * WIDTH * SCALE + x) * 3;
            let pixels = &mut self.pixels[start..start + width * SCALE * 3];
            pixels.as_chunks_mut::<3>().0.fill(color);
        }
    }

    fn encode(self) -> Result<Vec<u8>, png::EncodingError> {
        let width = u32::try_from(WIDTH * SCALE).expect("table width fits in u32");
        let height = u32::try_from(self.height * SCALE).expect("table height fits in u32");
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgb);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&self.pixels)?;
        writer.finish()?;
        Ok(bytes)
    }
}

fn suit_pixels(suit: Suit) -> &'static [&'static str; 7] {
    match suit {
        Suit::Clubs => &[
            "...#...", "..###..", "..###..", ".#####.", "#######", ".#.#.#.", "..###..",
        ],
        Suit::Diamonds => &[
            "...#...", "..###..", ".#####.", "#######", ".#####.", "..###..", "...#...",
        ],
        Suit::Hearts => &[
            ".##.##.", "#######", "#######", ".#####.", "..###..", "...#...", ".......",
        ],
        Suit::Spades => &[
            "...#...", "..###..", ".#####.", "#######", "###.###", "...#...", "..###..",
        ],
    }
}

fn glyph_pixels(glyph: char) -> &'static [&'static str; 5] {
    match glyph {
        '0' => &["###", "#.#", "#.#", "#.#", "###"],
        '1' => &[".#.", "##.", ".#.", ".#.", "###"],
        '2' => &["###", "..#", "###", "#..", "###"],
        '3' => &["###", "..#", ".##", "..#", "###"],
        '4' => &["#.#", "#.#", "###", "..#", "..#"],
        '5' => &["###", "#..", "###", "..#", "###"],
        '6' => &["###", "#..", "###", "#.#", "###"],
        '7' => &["###", "..#", ".#.", ".#.", ".#."],
        '8' => &["###", "#.#", "###", "#.#", "###"],
        '9' => &["###", "#.#", "###", "..#", "###"],
        'A' => &[".#.", "#.#", "###", "#.#", "#.#"],
        'D' => &["##.", "#.#", "#.#", "#.#", "##."],
        'J' => &["..#", "..#", "..#", "#.#", ".#."],
        'Q' => &[".#.", "#.#", "#.#", ".#.", "..#"],
        'K' => &["#.#", "#.#", "##.", "#.#", "#.#"],
        _ => unreachable!("only ranks and seat numbers are drawn"),
    }
}
