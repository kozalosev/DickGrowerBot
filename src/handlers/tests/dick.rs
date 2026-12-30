use chrono::Utc;
use rust_i18n::t;
use serde_json::json;
use sqlx::{Pool, Postgres};
use teloxide::types::{InlineKeyboardButtonKind, InlineKeyboardMarkup};
use crate::config::{AppConfig, FeatureToggles, IncrementorConfig, MessageGroup};
use crate::domain::primitives::{DaysCount, DisplayName, LanguageCode, Limit, Page};
use crate::domain::primitives::chat::ChatIdPartiality;
use crate::handlers::utils;
use crate::handlers::utils::{days_word_ru, Incrementor};
use crate::handlers::utils::callbacks::build_callback_query;
use crate::repo;
use crate::repo::test::{ban, create_chat, create_dick, create_user, create_user_and_dick_2, fresh_db};
use crate::repo::test::{move_growths_to_yesterday, repos, seed_aged_dick, telegram_user};
use crate::repo::test::{set_length, CHAT_ID, CHAT_ID_KIND, NAME, OPPONENT_NAME, OPPONENT_UID, UID, USER_ID};
use crate::test_bot::{self, Chat, TestBot, GROUP_ID};
use super::{build_pagination_keyboard, grow_impl, requested_page, top_impl, FromRefs, Top};

const GROWTH: i16 = 4;
const OTHER_NAME: &str = "other";

/// A page button under a top posted through inline mode turns the page of that very message, in
/// the chat the message is in.
#[tokio::test]
async fn a_page_of_an_inline_top_is_turned_in_its_message() {
    let config = AppConfig {
        top_limit: Limit::new(1),
        features: FeatureToggles { top_unlimited: true, ..Default::default() },
        ..AppConfig::default()
    };
    let bot = TestBot::start(config).await;
    bot.send(test_bot::message(Chat::Group, "/grow")).await;
    let mut opponent = test_bot::message_json(Chat::Group, "/grow", Utc::now(), OPPONENT_NAME);
    opponent["from"] = test_bot::other_user(OPPONENT_UID, OPPONENT_NAME);
    bot.send(test_bot::update(json!({ "update_id": 2, "message": opponent }))).await;
    set_length(&bot.db, UID, GROUP_ID, 5).await;
    sqlx::query!("UPDATE Chats SET chat_instance = $1 WHERE chat_id = $2", test_bot::CHAT_INSTANCE, GROUP_ID)
        .execute(&bot.db)
        .await.expect("couldn't anchor the chat");

    let answer = bot.send(test_bot::inline_press("top:page:1")).await;
    let mut methods = test_bot::methods(&answer);
    methods.sort_unstable();
    assert_eq!(methods, ["AnswerCallbackQuery", "EditMessageText"]);
    let edit = bot.api.body_of("EditMessageText").expect("the page wasn't edited");
    assert_eq!(edit["inline_message_id"], utils::inline_message_id_of(GROUP_ID));
    let text = edit["text"].as_str().expect("the edit has no text");
    assert!(text.contains(OPPONENT_NAME) && !text.contains(NAME), "not the second page: {text}");
}

#[test]
fn a_button_asks_for_the_page_it_names() {
    let page_of = |data: &str| requested_page(build_callback_query(data.to_owned()));

    assert!(matches!(page_of("top:page:2"), Some(Ok(page)) if page == 2));
    assert!(matches!(page_of("top:page:oops"), Some(Err(_))), "an unreadable page isn't an error");
    assert!(page_of("1:top").is_none(), "another button was taken");
}

/// The first growth of the day is an event; a second one is sent away until tomorrow.
#[tokio::test]
async fn a_dick_grows_once_a_day() {
    let db = fresh_db().await;

    let reply = grow(&db).await;
    assert_eq!(reply.group, MessageGroup::Event);
    let grown = t!("commands.grow.direction.grown", locale = "en");
    let result = t!("commands.grow.result", locale = "en", event = grown, incr = GROWTH, length = GROWTH);
    assert!(reply.text.starts_with(result.as_ref()), "{} isn't a growth", reply.text);

    let reply = grow(&db).await;
    assert_eq!(reply.group, MessageGroup::Notice);
    let tomorrow = t!("commands.grow.tomorrow", locale = "en");
    assert!(reply.text.starts_with(tomorrow.as_ref()), "{} doesn't send them away", reply.text);
}

#[tokio::test]
async fn a_banned_player_is_told_until_when_and_grows_nothing() {
    let db = fresh_db().await;
    create_user(&db).await;
    ban(&db, 7).await;

    let reply = grow(&db).await;
    assert_eq!(reply.group, MessageGroup::Notice);
    let banned = t!("errors.banned", locale = "en", date = "%DATE%");
    let (before_date, _) = banned.split_once("%DATE%").expect("the text names the date");
    assert!(reply.text.starts_with(before_date), "{} isn't the ban", reply.text);
    let top = top(&db, &config(10), Page::first()).await;
    assert_eq!(top.lines, t!("commands.top.empty", locale = "en"));
}

#[tokio::test]
async fn an_empty_top_says_so() {
    let db = fresh_db().await;

    let top = top(&db, &config(10), Page::first()).await;
    assert_eq!(top.lines, t!("commands.top.empty", locale = "en"));
    assert!(!top.has_more_pages);
}

#[tokio::test]
async fn the_caller_is_underlined_in_the_top() {
    let db = fresh_db().await;
    seed_two_players(&db).await;

    let top = top(&db, &config(10), Page::first()).await;
    assert!(top.lines.contains(&underlined(NAME)));
    assert!(!top.lines.contains(&underlined(OTHER_NAME)));
}

/// The top is fetched with one row more than a page holds, and that row only says there is more.
#[tokio::test]
async fn the_extra_row_means_another_page_and_is_not_shown() {
    let db = fresh_db().await;
    seed_two_players(&db).await;

    let first = top(&db, &config(1), Page::first()).await;
    assert!(first.has_more_pages);
    assert!(first.lines.contains(OTHER_NAME), "the longer one comes first");
    assert!(!first.lines.contains(&underlined(NAME)));

    let second = top(&db, &config(1), Page::new(1)).await;
    assert!(!second.has_more_pages);
    assert!(second.lines.contains(&underlined(NAME)));
}

/// `[+]` marks whoever may grow today; somebody who already grew gets no mark.
#[tokio::test]
async fn whoever_may_grow_today_is_marked() {
    let db = fresh_db().await;
    seed_two_players(&db).await;
    move_growths_to_yesterday(&db).await;
    let before = top(&db, &config(10), Page::first()).await;
    assert_eq!(marked_lines(&before, " [+]"), 2);

    grow(&db).await;
    let after = top(&db, &config(10), Page::first()).await;
    assert_eq!(marked_lines(&after, " [+]"), 1);
    let caller_line = after.lines.lines()
        .find(|line| line.contains(&underlined(NAME)))
        .expect("the caller is in the top");
    assert!(!caller_line.ends_with(" [+]"), "{caller_line} has grown today");
}

#[tokio::test]
async fn an_inactive_player_is_marked_and_explained() {
    let db = fresh_db().await;
    create_user(&db).await;
    let chat_id = create_chat(&db, CHAT_ID).await;
    seed_aged_dick(&db, chat_id, UID, 10, 30).await;
    let config = config(10);

    let top = top(&db, &config, Page::first()).await;
    assert_eq!(marked_lines(&top, " [~]"), 1);
    let hint = t!("commands.top.ending_inactive", locale = "en",
        days = config.inactivity_days, word_days = days_word_ru(config.inactivity_days));
    assert!(top.lines.ends_with(hint.as_ref()), "{} doesn't explain the mark", top.lines);
}

#[test]
fn the_pagination_leads_only_to_the_pages_that_exist() {
    let cases = [
        ("first", Page::first(), true, vec!["top:page:1"]),
        ("last", Page::new(2), false, vec!["top:page:1"]),
        ("middle", Page::new(2), true, vec!["top:page:1", "top:page:3"]),
    ];
    for (case, page, has_more_pages, expected) in cases {
        let keyboard = build_pagination_keyboard(page, has_more_pages);
        assert_eq!(callbacks(keyboard), expected, "{case}");
    }
}

async fn grow(db: &Pool<Postgres>) -> crate::handlers::TaggedReply {
    let incr = incrementor(db).await;
    let user = telegram_user(USER_ID, NAME);
    let chat_id = ChatIdPartiality::from(CHAT_ID_KIND);
    grow_impl(&repos(db), incr, FromRefs(&user, &chat_id), &LanguageCode::default())
        .await.expect("couldn't grow")
}

async fn top(db: &Pool<Postgres>, config: &AppConfig, page: Page) -> Top {
    let user = telegram_user(USER_ID, NAME);
    let chat_id = ChatIdPartiality::from(CHAT_ID_KIND);
    top_impl(&repos(db), config, FromRefs(&user, &chat_id), &LanguageCode::default(), page)
        .await.expect("couldn't build the top")
}

/// The caller at zero and somebody else, a centimetre longer.
async fn seed_two_players(db: &Pool<Postgres>) {
    create_user(db).await;
    create_dick(db).await;
    create_user_and_dick_2(db, &CHAT_ID_KIND.into(), OTHER_NAME).await;
}

/// An incrementor whose every growth is exactly [`GROWTH`], with no perks.
async fn incrementor(db: &Pool<Postgres>) -> Incrementor {
    let config = IncrementorConfig { growth_range: GROWTH..=GROWTH, ..Default::default() };
    Incrementor::new(config, &repo::PerkStates::new(db.clone()), Vec::new())
        .await.expect("couldn't build the incrementor")
}

/// The name as the top shows the caller's.
fn underlined(name: &str) -> String {
    format!("<u>{}</u>", DisplayName::new(name.to_owned()).escaped())
}

/// How many players' lines end with `mark`. The legend under the top names the marks too.
fn marked_lines(top: &Top, mark: &str) -> usize {
    top.lines.lines()
        .filter(|line| line.ends_with(mark))
        .count()
}

fn config(top_limit: u16) -> AppConfig {
    AppConfig {
        top_limit: Limit::new(top_limit),
        inactivity_days: DaysCount::new(7),
        ..Default::default()
    }
}


fn callbacks(keyboard: InlineKeyboardMarkup) -> Vec<String> {
    keyboard.inline_keyboard
        .into_iter()
        .flatten()
        .map(|button| match button.kind {
            InlineKeyboardButtonKind::CallbackData(data) => data,
            kind => panic!("not a callback button: {kind:?}"),
        })
        .collect()
}
