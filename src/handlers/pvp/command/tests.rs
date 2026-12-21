use teloxide::utils::command::BotCommands;
use crate::domain::primitives::Bet;
use super::{BattleArgs, BattleCommands};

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
        let parsed: BattleArgs = args.parse().expect("the arguments are never refused");
        assert_eq!(parsed.bet, bet.map(Bet::new), "{args:?}");
        assert_eq!(parsed.names_someone, names_someone, "{args:?}");
    }
}

#[test]
fn a_battle_command_parses_without_arguments_too() {
    let cmd = BattleCommands::parse("/pvp", "DickGrowerBot")
        .expect("a bare /pvp must parse");
    assert_eq!(cmd.args(), BattleArgs::default());

    let cmd = BattleCommands::parse("/fight@DickGrowerBot @some_player 5", "DickGrowerBot")
        .expect("an alias with both arguments must parse");
    let args = cmd.args();
    assert_eq!(args.bet, Some(Bet::new(5)));
    assert!(args.names_someone);
}
