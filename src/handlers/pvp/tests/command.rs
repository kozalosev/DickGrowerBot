use teloxide::utils::command::BotCommands;
use crate::domain::primitives::{Bet, LanguageCode};
use crate::handlers::HandlerImplResult;
use super::{BattleArgs, BattleCommands, BetOutOfRange, OpponentRefusal};

#[test]
fn a_bet_and_an_opponent_come_in_either_order() {
    let cases = [
        ("", None, false),
        ("100", Some(100), false),
        (" 100 ", Some(100), false),
        ("@some_player", None, true),
        ("100 @some_player", Some(100), true),
        ("@some_player 100", Some(100), true),
        ("  Leonid Kozarin   100 ", Some(100), true),
        ("100 Leonid Kozarin", Some(100), true),
        ("abc", None, true),
    ];
    for (args, bet, names_someone) in cases {
        let parsed = parse(args);
        assert_eq!(parsed.bet, bet.map(|bet| Ok(Bet::new(bet))), "{args:?}");
        assert_eq!(parsed.names_someone, names_someone, "{args:?}");
    }
}

#[test]
fn a_bet_takes_any_integer_from_zero_to_the_maximum() {
    let cases = [
        ("0", 0),
        ("+5", 5),
        ("007", 7),
        ("4294967295", u32::MAX),
    ];
    for (args, bet) in cases {
        assert_eq!(parse(args).bet, Some(Ok(Bet::new(bet))), "{args:?}");
    }
}

#[test]
fn an_integer_out_of_range_is_a_bet_refused_and_not_a_name() {
    let cases = [
        "4294967296",
        "-5",
        "-0000000000000000000000000000000000000000001",
        "99999999999999999999999999999999999999999999999999",
        "@some_player 4294967296",
        "-1 @some_player",
    ];
    for args in cases {
        let parsed = parse(args);
        assert_eq!(parsed.bet, Some(Err(BetOutOfRange)), "{args:?}");
        assert_eq!(parsed.names_someone, args.contains('@'), "{args:?}");
    }
}

#[test]
fn a_word_that_is_no_integer_stays_text() {
    for args in ["1e3", "1.5", "5cm", "٥"] {
        let parsed = parse(args);
        assert_eq!(parsed.bet, None, "{args:?}");
        assert!(parsed.names_someone, "{args:?}");
    }
}

#[test]
fn a_bet_out_of_range_is_told_the_range() {
    let answer = OpponentRefusal::BetOutOfRange.answer(&LanguageCode::new("en".to_owned()));
    let HandlerImplResult::OnlyText(text) = answer else {
        panic!("a refusal has no keyboard")
    };
    assert!(text.contains("4294967295"), "{text}");
}

#[test]
fn a_battle_command_parses_without_arguments_too() {
    let cmd = BattleCommands::parse("/pvp", "DickGrowerBot")
        .expect("a bare /pvp must parse");
    assert_eq!(cmd.args(), BattleArgs::default());

    let cmd = BattleCommands::parse("/fight@DickGrowerBot @some_player 5", "DickGrowerBot")
        .expect("an alias with both arguments must parse");
    let args = cmd.args();
    assert_eq!(args.bet, Some(Ok(Bet::new(5))));
    assert!(args.names_someone);
}

fn parse(args: &str) -> BattleArgs {
    args.parse().expect("the arguments are never refused")
}
