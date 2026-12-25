use chrono::NaiveDate;
use rust_i18n::t;
use teloxide::types::{InlineKeyboardButtonKind, InlineKeyboardMarkup};
use crate::config::AppConfig;
use crate::domain::primitives::{Length, LanguageCode, Limit, Page, UserId, DisplayName};
use crate::repo::{AdjacentDates, RecentShrink};
use super::{build_shrink_keyboard, render_page, render_shrinks_page, ShrinkView};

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

/// A page is fetched with one row more than it shows, and that row only says there is another.
#[test]
fn the_extra_row_means_another_page_and_is_not_shown() {
    let rows = [shrink(1, "Alice", false), shrink(2, "Bob", false), shrink(3, "Carol", false)];
    let page = render_page(&rows, &config(2), &lang(), ShrinkView::Recent);
    assert!(page.has_more_pages);
    assert!(page.lines.contains("Bob"));
    assert!(!page.lines.contains("Carol"));
}

#[test]
fn a_page_without_the_extra_row_is_the_last() {
    let rows = [shrink(1, "Alice", false), shrink(2, "Bob", false)];
    let page = render_page(&rows, &config(2), &lang(), ShrinkView::Recent);
    assert!(!page.has_more_pages);
}

#[test]
fn a_day_without_shrinks_says_so() {
    let page = render_page(&[], &config(2), &lang(), ShrinkView::Recent);
    assert!(!page.has_more_pages);
    assert_eq!(page.lines, t!("commands.shrink.empty", locale = "en"));
}

#[test]
fn a_single_page_of_the_recent_view_has_no_buttons() {
    let keyboard = build_shrink_keyboard(ShrinkView::Recent, date(21), Page::first(), false, None, &lang());
    assert!(keyboard.is_none());
}

#[test]
fn a_middle_page_leads_both_ways_within_its_day() {
    let keyboard = build_shrink_keyboard(ShrinkView::Recent, date(21), Page::new(1), true, None, &lang());
    assert_eq!(callbacks(keyboard), [["shrink:r:2026-12-21:0", "shrink:r:2026-12-21:2"]]);
}

/// The days are a row of their own, and each leads to the first page of its day.
#[test]
fn the_adjacent_days_open_on_their_first_page() {
    let adjacent = AdjacentDates { older: Some(date(18)), newer: None };
    let keyboard = build_shrink_keyboard(ShrinkView::Recent, date(21), Page::new(1), false, Some(adjacent), &lang());
    assert_eq!(callbacks(keyboard), [vec!["shrink:r:2026-12-21:0"], vec!["shrink:r:2026-12-18:0"]]);
}

/// A broadcast always lets a player turn their mention off, even when it has nothing to page.
#[test]
fn a_broadcast_always_has_the_mention_toggle() {
    let keyboard = build_shrink_keyboard(ShrinkView::Broadcast, date(21), Page::first(), false, None, &lang());
    let rows = callbacks(keyboard);
    assert_eq!(rows.len(), 1);
    assert!(!rows[0][0].starts_with("shrink:"), "{} is not the mention toggle", rows[0][0]);
}

fn render(view: ShrinkView) -> String {
    let rows = [shrink(1, "Alice", true), shrink(2, "Bob", false)];
    render_shrinks_page(&rows, &config(10), &lang(), view, false).lines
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

fn config(top_limit: u16) -> AppConfig {
    AppConfig { top_limit: Limit::new(top_limit), ..Default::default() }
}

fn lang() -> LanguageCode {
    LanguageCode::new("en".to_owned())
}

fn date(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, day).expect("a valid date")
}

/// The callback data of every button, row by row.
fn callbacks(keyboard: Option<InlineKeyboardMarkup>) -> Vec<Vec<String>> {
    keyboard.expect("there should be a keyboard")
        .inline_keyboard
        .into_iter()
        .map(|row| row.into_iter()
            .map(|button| match button.kind {
                InlineKeyboardButtonKind::CallbackData(data) => data,
                kind => panic!("not a callback button: {kind:?}"),
            })
            .collect())
        .collect()
}
