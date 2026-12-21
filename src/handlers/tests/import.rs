use super::*;

#[test]
fn parse_top_lines_ignores_blank_lines_and_footer() {
    let text = "Топ 10 игроков 🔝\n\n1|Leonid SadBot🍆... — 3 см.\n\n\nраздача см в канале)";

    let top = parse_top_lines(text);

    assert_eq!(top.len(), 1);
    let user = map_user(top.into_iter().next().unwrap().expect("line should be valid"))
        .expect("captures should map to a user");
    assert_eq!(user.name.value(), "Leonid SadBot🍆...");
    assert_eq!(user.length, 3);
}

#[test]
fn parse_top_lines_reports_invalid_entry_within_the_list() {
    let text = "Топ 10 игроков 🔝\n\n1|Leonid SadBot🍆... — 3 см.\nnot a valid line\n2|Another — 5 см.";

    let top = parse_top_lines(text);

    assert_eq!(top.len(), 3);
    assert!(top[0].is_ok());
    assert_eq!(top[1].as_ref().unwrap_err(), "not a valid line");
    assert!(top[2].is_ok());
}

#[test]
fn two_members_fitting_one_first_name_are_ambiguous() {
    let members = [member(1, "Leonid Smith"), member(2, "Leonid Jones"), member(3, "Alice")];
    let top = vec![user("Leonid"), user("Alice")];
    let result = resolve_users(&CompetitorBotKind::Kraft28, top, &members);
    assert!(matches!(result, Err(ImportError::AmbiguousNames(names)) if names == [DisplayName::from("Leonid")]));
}

#[test]
fn a_name_shown_twice_is_ambiguous_even_with_no_member() {
    let members = [member(1, "Alice")];
    let top = vec![user("Bob"), user("Bob"), user("Alice")];
    let result = resolve_users(&CompetitorBotKind::Kraft28, top, &members);
    assert!(matches!(result, Err(ImportError::AmbiguousNames(names)) if names == [DisplayName::from("Bob")]));
}

#[test]
fn pipisa_finds_cut_names_with_random_emoji() {
    let members = [member(1, "Leonid SadBot Rust'a'man"), member(2, "Leonid Kozarin")];
    let top = vec![user("Leonid SadBot🍆..."), user("Leonid Kozari🤥...")];
    let (found, not_found) = resolve_users(&CompetitorBotKind::Pipisa, top, &members)
        .expect("the names are distinct");
    let found_uids: Vec<UserId> = found.iter().map(|u| u.uid).collect();
    assert_eq!(found_uids, [UserId(1), UserId(2)]);
    assert!(not_found.is_empty());
}

#[test]
fn two_members_with_the_same_beginning_are_ambiguous_for_a_cut_name() {
    let members = [member(1, "Leonid SadBot One"), member(2, "Leonid SadBot Two")];
    let top = vec![user("Leonid SadBot🍆...")];
    let result = resolve_users(&CompetitorBotKind::Pipisa, top, &members);
    assert!(matches!(result, Err(ImportError::AmbiguousNames(_))));
}

#[test]
fn distinct_names_are_split_into_found_and_not_found() {
    let members = [member(1, "Leonid Smith"), member(2, "Alice")];
    let top = vec![user("Leonid"), user("Alice"), user("Bob")];
    let (found, not_found) = resolve_users(&CompetitorBotKind::Kraft28, top, &members)
        .expect("the names are distinct");
    let found_uids: Vec<UserId> = found.iter().map(|u| u.uid).collect();
    assert_eq!(found_uids, [UserId(1), UserId(2)]);
    assert_eq!(found[0].name.value(), "Leonid Smith");
    let not_found: Vec<&str> = not_found.iter().map(|n| n.value()).collect();
    assert_eq!(not_found, ["Bob"]);
}

#[test]
fn parses_kraft28_lines_ending_at_centimetres() {
    let text = "Рейтинг гравців:\n\n1. Alice — 97 см\n2. Bob — 79 см\n3. Carol — 3 см";
    let users = parse_import_users(text).expect("the leaderboard should be recognised");
    assert_eq!(users.len(), 3);
    assert_eq!(users[0].name.value(), "Alice");
    assert_eq!(users[0].length, 97);
    assert_eq!(users[2].length, 3);
}

#[test]
fn a_reply_without_leaderboard_entries_is_an_error() {
    let err = parse_import_users("Рейтинг гравців:\n\nNo entries yet")
        .err().expect("an empty import must be rejected");
    assert!(matches!(err.downcast_ref(), Some(ImportError::NothingFound)));
}

fn member(uid: u64, name: &str) -> ChatMember {
    ChatMember { uid: UserId(uid), full_name: name.to_owned() }
}

fn user(name: &str) -> OriginalUser {
    OriginalUser { name: DisplayName::new(name.to_owned()), length: 1 }
}
