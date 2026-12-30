use crate::domain::primitives::DisplayName;
use super::{BLOCKED_LINK, LTR_MARK};

#[test]
fn test_display_name_escaped() {
    let display_name = DisplayName::from("<3 Tom & Jerry >_<");
    assert_eq!(display_name.escaped(), "\u{200E}&lt;3 Tom &amp; Jerry &gt;_&lt;\u{200E}");
}

#[test]
fn links_with_a_scheme_are_hidden() {
    let display_name = DisplayName::from("Free & https://scam.example/x?a=1 today");
    assert_eq!(display_name.escaped(), ltr(&format!("Free &amp; {BLOCKED_LINK} today")));
}

#[test]
fn links_to_known_domains_are_hidden() {
    let cases = [
        ("Vasya t.me/spam_bot", format!("Vasya {BLOCKED_LINK}")),
        ("buy at Shop.RU!", format!("buy at {BLOCKED_LINK}!")),
        ("сайт.рф", BLOCKED_LINK.to_owned()),
        ("Vasya пример.РУС/x?a&b", format!("Vasya {BLOCKED_LINK}")),
        ("a.b t.me/x c.рф", format!("a.b {BLOCKED_LINK} {BLOCKED_LINK}")),
        ("Join t.me/x now & win", format!("Join {BLOCKED_LINK} now &amp; win")),
        ("Заходи на сайт.рф/игра и <жми>", format!("Заходи на {BLOCKED_LINK} и &lt;жми&gt;")),
        ("Заходи на сайт.рф, жми", format!("Заходи на {BLOCKED_LINK}, жми")),
    ];
    for (name, expected) in cases {
        let display_name = DisplayName::from(name);
        assert_eq!(display_name.escaped(), ltr(&expected), "{name}");
    }
}

#[test]
fn names_with_dots_are_left_alone() {
    for name in ["Mr.Smith", "J.R.R. Tolkien", "v1.2.3", "file.txt", "Иван.Рфович"] {
        let display_name = DisplayName::from(name);
        assert_eq!(display_name.escaped(), ltr(name), "{name}");
    }
}

#[test]
fn invisible_characters_do_not_hide_a_link() {
    let display_name = DisplayName::from("t\u{200B}.me/x");
    assert_eq!(display_name.escaped(), ltr(BLOCKED_LINK));
}

#[test]
fn the_rest_of_the_name_is_still_escaped() {
    let display_name = DisplayName::from("<b>x</b> t.me/x");
    assert_eq!(display_name.escaped(), ltr(&format!("&lt;b&gt;x&lt;/b&gt; {BLOCKED_LINK}")));
}

fn ltr(s: &str) -> String {
    format!("{LTR_MARK}{s}{LTR_MARK}")
}
