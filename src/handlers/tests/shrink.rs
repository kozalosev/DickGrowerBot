use chrono::NaiveDate;
use domain_types::literal;
use rust_i18n::t;
use sqlx::{Pool, Postgres};
use teloxide::types::{InlineKeyboardButtonKind, InlineKeyboardMarkup};
use crate::config::AppConfig;
use crate::domain::primitives::{DaysCount, DisplayName, Length, LanguageCode, Limit, Page, Ratio, UserId};
use crate::domain::primitives::chat::{ChatIdKind, ChatIdPartiality, TelegramChatId};
use crate::handlers::FromRefs;
use crate::handlers::utils::callbacks::CallbackDataWithPrefix;
use crate::repo::{AdjacentDates, RecentShrink};
use crate::repo::test::{create_dick, create_user, create_user_and_dick_2, fresh_db, repos, telegram_user};
use crate::repo::test::{CHAT_ID, NAME, UID, USER_ID};
use crate::test_bot::{alerts, body_of, message, methods, press, Chat, TestBot, GROUP_ID};
use super::{build_shrink_keyboard, recent_shrinks_impl, render_page, render_shrinks_page};
use super::{ShrinkCallbackData, ShrinkView};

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

/// A missing text comes back as its key.
#[test]
fn both_views_have_their_texts() {
    for view in [ShrinkView::Broadcast, ShrinkView::Recent] {
        let text = render(view);
        assert!(!text.contains("commands.shrink"), "{view:?}: {text}");
    }
}

/// A page is fetched with one row more than it shows, and that row only says there is another.
/// Without it, the page is the last.
#[test]
fn the_extra_row_means_another_page_and_is_not_shown() {
    let rows = [shrink(1, "Alice", false), shrink(2, "Bob", false), shrink(3, "Carol", false)];
    let page = render_page(&rows, &config(2), &LanguageCode::default(), ShrinkView::Recent);
    assert!(page.has_more_pages);
    assert!(page.lines.contains("Bob"));
    assert!(!page.lines.contains("Carol"));

    let page = render_page(&rows[..2], &config(2), &LanguageCode::default(), ShrinkView::Recent);
    assert!(!page.has_more_pages);
}

#[test]
fn a_day_without_shrinks_says_so() {
    let page = render_page(&[], &config(2), &LanguageCode::default(), ShrinkView::Recent);
    assert!(!page.has_more_pages);
    assert_eq!(page.lines, t!("commands.shrink.empty", locale = "en"));
}

#[test]
fn a_single_page_of_the_recent_view_has_no_buttons() {
    let keyboard = build_shrink_keyboard(ShrinkView::Recent, date(21), Page::first(), false, None, &LanguageCode::default());
    assert!(keyboard.is_none());
}

#[test]
fn a_middle_page_leads_both_ways_within_its_day() {
    let keyboard = build_shrink_keyboard(ShrinkView::Recent, date(21), Page::new(1), true, None, &LanguageCode::default());
    assert_eq!(callbacks(keyboard), [["shrink:r:2026-12-21:0", "shrink:r:2026-12-21:2"]]);
}

/// The days are a row of their own, and each leads to the first page of its day.
#[test]
fn the_adjacent_days_open_on_their_first_page() {
    let adjacent = AdjacentDates { older: Some(date(18)), newer: Some(date(22)) };
    let keyboard = build_shrink_keyboard(ShrinkView::Recent, date(21), Page::new(1), false, Some(adjacent), &LanguageCode::default());
    assert_eq!(callbacks(keyboard), [
        vec!["shrink:r:2026-12-21:0"],
        vec!["shrink:r:2026-12-18:0", "shrink:r:2026-12-22:0"],
    ]);
}

/// A broadcast always lets a player turn their mention off, even when it has nothing to page.
#[test]
fn a_broadcast_always_has_the_mention_toggle() {
    let keyboard = build_shrink_keyboard(ShrinkView::Broadcast, date(21), Page::first(), false, None, &LanguageCode::default());
    let rows = callbacks(keyboard);
    assert_eq!(rows.len(), 1);
    assert!(!rows[0][0].starts_with("shrink:"), "{} is not the mention toggle", rows[0][0]);
}

/// A button carries its view, its day and its page, and only the two views are read back.
#[test]
fn a_button_reopens_the_day_and_the_page_it_was_made_for() {
    for (view, data) in [(ShrinkView::Broadcast, "b:2026-12-21:3"), (ShrinkView::Recent, "r:2026-12-21:3")] {
        let parsed = ShrinkCallbackData::from_data_string(&format!("shrink:{data}"))
            .expect("couldn't parse the button");
        assert!(parsed.view == view && parsed.date == date(21) && parsed.page == Page::new(3), "{data}");
        assert_eq!(parsed.to_data_string(), format!("shrink:{data}"));
    }
    assert!(ShrinkCallbackData::from_data_string("shrink:x:2026-12-21:3").is_err());
    assert!(ShrinkCallbackData::from_data_string("shrink:r:21.12.2026:3").is_err());
}

/// The recent shrinks show the latest day and a button to the day before it.
#[tokio::test]
async fn the_recent_shrinks_open_on_the_latest_day() {
    let db = fresh_db().await;
    let repos = repos(&db);
    let from = telegram_user(USER_ID, NAME);
    let chat = ChatIdPartiality::Specific(ChatIdKind::ID(TelegramChatId::new(CHAT_ID)));
    let (config, lang) = (config(10), LanguageCode::default());
    let recent = || recent_shrinks_impl(&repos, FromRefs(&from, &chat), &config, &lang);

    let (page, keyboard) = recent()
        .await.expect("couldn't list the shrinks");
    assert_eq!(page.lines, t!("commands.shrink.empty", locale = "en"));
    assert!(keyboard.is_none());

    create_user(&db).await;
    create_dick(&db).await;
    create_user_and_dick_2(&db, &chat, "opponent").await;
    log_shrink(&db, CHAT_ID, UID, date(20)).await;
    log_shrink(&db, CHAT_ID, UID + 1, date(21)).await;

    let (page, keyboard) = recent()
        .await.expect("couldn't list the shrinks");
    assert!(page.lines.contains("opponent"), "{}", page.lines);
    assert!(!page.lines.contains(NAME), "the shrink of the day before is listed: {}", page.lines);
    assert_eq!(callbacks(keyboard), [["shrink:r:2026-12-20:0"]]);
}

/// A button under the list opens the day it names, with buttons to the surrounding days. Once the
/// shrink is switched off, a press takes the buttons away instead.
#[tokio::test]
async fn a_button_opens_the_day_it_names() {
    let mut config = config(10);
    config.regular_shrink.ratio = literal!(Ratio = 0.01);
    config.regular_shrink.inactivity_days = DaysCount::new(7);
    let bot = TestBot::start(config).await;
    bot.send(message(Chat::Group, "/grow")).await;
    for day in [19, 20, 21] {
        log_shrink(&bot.db, GROUP_ID, UID, date(day)).await;
    }

    let answer = bot.send(press(Chat::Group, "shrink:r:2026-12-20:0")).await;
    let edit = body_of(&answer, "EditMessageText")
        .expect("the list wasn't edited");
    let text = edit["text"].as_str().expect("an edit without text");
    assert!(text.contains(NAME) && text.contains("lost <b>3</b> cm"), "{text}");
    let buttons: Vec<_> = edit["reply_markup"]["inline_keyboard"][0].as_array()
        .expect("no buttons")
        .iter()
        .map(|button| button["callback_data"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(buttons, ["shrink:r:2026-12-19:0", "shrink:r:2026-12-21:0"]);

    let bot = TestBot::start(AppConfig::default()).await;
    let answer = bot.send(press(Chat::Group, "shrink:r:2026-12-20:0")).await;
    assert_eq!(alerts(&answer), [t!("errors.feature_disabled", locale = "en").to_string()]);
    assert_eq!(methods(&answer), ["AnswerCallbackQuery", "EditMessageReplyMarkup"]);
}

fn render(view: ShrinkView) -> String {
    let rows = [shrink(1, "Alice", true), shrink(2, "Bob", false)];
    render_shrinks_page(&rows, &config(10), &LanguageCode::default(), view, false).lines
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

/// A shrink of 3 cm of the player in the chat, logged on `day`.
async fn log_shrink(db: &Pool<Postgres>, chat_id: i64, uid: i64, day: NaiveDate) {
    sqlx::query!(
        "INSERT INTO Stale_Dick_Shrinks (chat_id, uid, lost_length, created_at)
            VALUES ((SELECT id FROM Chats WHERE chat_id = $1), $2, 3, $3)",
        chat_id, uid, day)
        .execute(db).await.expect("couldn't log the shrink");
}
