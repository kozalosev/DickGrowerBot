use teloxide::macros::BotCommands;
use domain_types::literal;
use crate::domain::primitives::Username;
use super::BotNames;

#[derive(BotCommands, Debug, PartialEq)]
#[command(rename_rule = "lowercase")]
enum Command {
    Grow,
    Pvp(String),
}

#[test]
fn a_bare_command_is_ours() {
    assert_eq!(names().parse("/grow"), Some(Command::Grow));
    assert_eq!(names().parse("/pvp 10"), Some(Command::Pvp("10".to_owned())));
}

#[test]
fn a_command_to_any_of_our_names_is_ours_in_any_case() {
    assert_eq!(names().parse("/grow@DickGrowerBot"), Some(Command::Grow));
    assert_eq!(names().parse("/grow@dickgrowergame"), Some(Command::Grow));
    assert_eq!(names().parse("/pvp@mydick 10"), Some(Command::Pvp("10".to_owned())));
}

#[test]
fn a_command_to_another_bot_is_not_ours() {
    assert_eq!(names().parse::<Command>("/grow@SomeOtherBot"), None);
    assert_eq!(names().parse::<Command>("/grow@"), None);
}

#[test]
fn only_the_primary_name_is_known_without_others() {
    let names = BotNames::new(literal!(Username = "DickGrowerBot"), []);
    assert_eq!(names.parse("/grow@DickGrowerBot"), Some(Command::Grow));
    assert_eq!(names.parse::<Command>("/grow@DickGrowerGame"), None);
}

#[test]
fn the_names_are_deduplicated_regardless_of_case() {
    let names = BotNames::new(
        literal!(Username = "DickGrowerBot"),
        [literal!(Username = "dickgrowerbot"), literal!(Username = "DickGrowerGame")],
    );
    assert_eq!(names.to_string(), "@DickGrowerBot, @DickGrowerGame");
}

fn names() -> BotNames {
    BotNames::new(
        literal!(Username = "DickGrowerBot"),
        [
            literal!(Username = "DickGrowerBot"),
            literal!(Username = "DickGrowerGame"),
            literal!(Username = "mydick"),
        ],
    )
}
