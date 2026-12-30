use super::*;

#[test]
fn pipisa_shows_a_short_name_whole() {
    let p = CompetitorBotKind::Pipisa;
    assert!(p.matches_name("SadBot", "SadBot"));
    assert!(p.matches_name("Alice...", "Alice..."));
    assert!(!p.matches_name("SadBot #incel", "SadBot"));
    assert!(!p.matches_name("Alice", "Bob"));
}

#[test]
fn pipisa_cuts_a_long_name_to_thirteen_characters() {
    let p = CompetitorBotKind::Pipisa;
    assert!(p.matches_name("Leonid SadBot Rust'a'man", "Leonid SadBot🍆..."));
    assert!(p.matches_name("Leonid Kozarin", "Leonid Kozari🤥..."));
    assert!(p.matches_name("Leonid Kozarin", "Leonid Kozari..."));
    assert!(p.matches_name("Hello, world!!", "Hello, world!🍆..."));
}

#[test]
fn pipisa_marks_a_short_name_of_the_first_and_the_last_place() {
    let p = CompetitorBotKind::Pipisa;
    assert!(p.matches_name("Кошка", "Кошка🤥"));
    assert!(p.matches_name("Кошка", "Кошка🍆"));
    assert!(!p.matches_name("Кошка", "Кошка🐱"), "not one of the two marks");
    assert!(!p.matches_name("Собака", "Кошка🤥"));
}

#[test]
fn pipisa_requires_the_cut_and_the_ellipsis() {
    let p = CompetitorBotKind::Pipisa;
    assert!(!p.matches_name("Leonid Kozarin", "Leonid Kozarix..."), "a letter instead of a mark");
    assert!(!p.matches_name("Leonid Kozarin", "Leonid Kozari"), "no ellipsis, a name of its own");
    assert!(!p.matches_name("Leonid Kozarin", "Leonid Kozari🤥"), "no ellipsis");
    assert!(!p.matches_name("Leonid Kozarin", "Leonid Koza🤥..."), "cut at the wrong place");
    assert!(!p.matches_name("Leonid Kozari", "Leonid Kozari🤥..."), "was short enough to be shown whole");
    assert!(!p.matches_name("Alice", "Bob🍆..."));
}

#[test]
fn pipisa_counts_characters_whatever_is_inside_the_name() {
    let p = CompetitorBotKind::Pipisa;
    assert!(p.matches_name("Le🍆o Kozarin Smith", "Le🍆o Kozarin 🤥..."));
    assert!(p.matches_name(
        "👨\u{200d}👩\u{200d}👧 Family Name",
        "👨\u{200d}👩\u{200d}👧 Family 🤥...",
    ));
}

#[test]
fn kraft28_shows_the_first_name() {
    let k = CompetitorBotKind::Kraft28;
    assert!(k.matches_name("Leonid SadBot Rust'a'man", "Leonid"));
    assert!(k.matches_name("Leonid", "Leonid"));
    assert!(k.matches_name("Mary Ann Smith", "Mary Ann"));
    assert!(!k.matches_name("Leonidas", "Leonid"));
    assert!(!k.matches_name("Leonid SadBot", "SadBot"));
}

#[test]
fn competitor_bot_kind_from_str() {
    let check = |variant: &str, kind| {
        let second_variant = variant.strip_prefix('@').expect("no '@' prefix");
        let valid_variants = [variant, second_variant];
        assert!(valid_variants.into_iter()
            .all(|v| v.parse::<CompetitorBotKind>()
                .is_ok_and(|k| k == kind)));

        let invalid_variants = valid_variants.into_iter()
            .map(|v| {
                v.strip_suffix("_bot")
                    .or_else (|| v.strip_suffix("bot"))
                    .expect("no 'bot' suffix")
            });
        assert!(invalid_variants.into_iter()
            .all(|v| v.parse::<CompetitorBotKind>()
                .is_err()));
    } ;

    check("@pipisabot", CompetitorBotKind::Pipisa);
    check("@kraft28_bot", CompetitorBotKind::Kraft28);
}
