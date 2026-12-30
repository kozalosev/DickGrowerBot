use domain_types::literal;
use super::Username;

#[test]
fn a_username_is_shown_with_its_at_sign() {
    let username = literal!(Username = "some_player");
    assert_eq!(username.to_string(), "@some_player");
    assert_eq!(username.value(), "some_player");
}

#[test]
fn a_username_is_taken_with_or_without_its_at_sign() {
    let expected = literal!(Username = "some_player");
    let with_at = Username::new("@some_player".to_owned()).expect("with the @");
    let without_at = Username::new("some_player".to_owned()).expect("without the @");
    let parsed: Username = expected.to_string().parse().expect("what Display wrote");
    assert_eq!(with_at, expected);
    assert_eq!(without_at, expected);
    assert_eq!(parsed, expected);
    assert!(Username::new("@@some_player".to_owned()).is_err(), "only one @ is taken off");
}
