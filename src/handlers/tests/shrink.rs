use crate::config::AppConfig;
use crate::domain::primitives::{Length, LanguageCode, Limit, UserId, DisplayName};
use crate::repo::RecentShrink;
use super::{render_shrinks_page, ShrinkView};

#[test]
fn only_the_players_who_agreed_are_mentioned() {
    let text = render(ShrinkView::Broadcast);
    assert!(text.contains(r#"<b><a href="tg://user?id=1">"#));
    assert!(!text.contains("tg://user?id=2"));
    assert!(text.contains("Bob"));
}

#[test]
fn the_recent_view_mentions_nobody() {
    let text = render(ShrinkView::Recent);
    assert!(!text.contains("tg://user"));
}

fn render(view: ShrinkView) -> String {
    let config = AppConfig { top_limit: Limit::new(10), ..Default::default() };
    let rows = [shrink(1, "Alice", true), shrink(2, "Bob", false)];
    render_shrinks_page(&rows, &config, &LanguageCode::new("en".to_owned()), view, false).lines
}

fn shrink(uid: u64, name: &str, shrink_mentions_enabled: bool) -> RecentShrink {
    RecentShrink {
        uid: UserId::new(uid),
        owner_name: DisplayName::new(name.to_owned()),
        lost_length: Length::new(3),
        length: Length::new(30),
        shrink_mentions_enabled,
    }
}
