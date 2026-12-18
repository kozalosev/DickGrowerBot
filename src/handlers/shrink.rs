
use anyhow::anyhow;
use autometrics::autometrics;
use chrono::NaiveDate;
use derive_more::Display;
use rust_i18n::t;
use teloxide::types::{CallbackQuery, InlineKeyboardButton, InlineKeyboardMarkup};
use crate::errors::unreachable::is_failure;
use crate::config::{AppConfig, MessageGroup, ThrottledBot};
use crate::domain::primitives::{CharCount, LanguageCode, Limit, Offset, Page};
use crate::domain::primitives::chat::{ChatIdKind, InternalChatId};
use crate::handlers::{answer_callback_feature_disabled, send_error_callback_answer, FromRefs, HandlerDeps, HandlerResult};
use crate::handlers::utils::{callbacks, days_word_ru, PageTurn};
use crate::handlers::utils::callbacks::{CallbackDataWithPrefix, InvalidCallbackData, InvalidCallbackDataBuilder};
use crate::handlers::mentions::MentionsCallbackData;
use crate::repo::{AdjacentDates, RecentShrink, Repositories};

pub(crate) struct ShrinksPage {
    pub lines: String,
    pub(crate) has_more_pages: bool,
}

#[derive(Display, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ShrinkView {
    /// The proactive midnight broadcast — pinned to the exact day it was sent, forever. Never
    /// shows day-navigation: a notification is about one day by definition.
    #[display("b")]
    Broadcast,
    /// The inline `shrinks` command — opens on the most recent date with data and can page along
    /// both axes: users (within a date) and days (unbounded — jumps to whichever adjacent date
    /// actually has data, however far back that is).
    #[display("r")]
    Recent,
}

impl ShrinkView {
    fn template_prefix(self) -> &'static str {
        match self {
            ShrinkView::Broadcast => "commands.shrink.notification",
            ShrinkView::Recent => "commands.shrink.recent",
        }
    }
}

/// Callback payload of a shrink list's "prev/next page" and "prev/next day" buttons. Wire format:
/// `shrink:<b|r>:<yyyy-mm-dd>:<page>`. Carrying the date (rather than a relative day window) is
/// what makes the broadcast immune to drift: a notification's buttons always re-render the day it
/// was sent, no matter when they're clicked.
#[derive(Display, Clone, Copy)]
#[display("{view}:{date}:{page}")]
pub(crate) struct ShrinkCallbackData {
    pub view: ShrinkView,
    pub date: NaiveDate,
    pub page: Page,
}

impl CallbackDataWithPrefix for ShrinkCallbackData {
    fn prefix() -> &'static str {
        "shrink"
    }
}

impl TryFrom<String> for ShrinkCallbackData {
    type Error = InvalidCallbackData;

    fn try_from(data: String) -> Result<Self, Self::Error> {
        let err = InvalidCallbackDataBuilder(&data);
        let mut parts = data.as_str().split(':');
        let view = match parts.next().ok_or_else(|| err.missing_part("view"))? {
            "b" => ShrinkView::Broadcast,
            "r" => ShrinkView::Recent,
            _ => return Err(err.split_err()),
        };
        let date = callbacks::parse_part(&mut parts, &err, "date")?;
        let page = callbacks::parse_part(&mut parts, &err, "page")?;
        Ok(Self { view, date, page })
    }
}

pub(crate) fn render_shrinks_page(
    rows: &[RecentShrink],
    config: &AppConfig,
    lang_code: &LanguageCode,
    view: ShrinkView,
    has_more_pages: bool,
) -> ShrinksPage {
    if rows.is_empty() {
        let lines = t!("commands.shrink.empty", locale = lang_code).into_owned();
        return ShrinksPage { lines, has_more_pages: false };
    }

    let prefix = view.template_prefix();
    let line_key = format!("{prefix}.line");
    let lines = rows.iter()
        .take(usize::from(config.top_limit))
        .map(|s| {
            let name = s.owner_name.escaped();
            let name = if view == ShrinkView::Broadcast && s.shrink_mentions_enabled {
                format!(r#"<a href="tg://user?id={}">{name}</a>"#, s.uid)
            } else {
                name
            };
            t!(&line_key, locale = lang_code, name = name, lost = s.lost_length, length = s.length)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let header_key = format!("{prefix}.header");
    let header = t!(&header_key, locale = lang_code, days = config.regular_shrink.inactivity_days,
        word_days = days_word_ru(config.regular_shrink.inactivity_days));
    ShrinksPage { lines: format!("{header}\n{lines}"), has_more_pages }
}

pub(crate) async fn shrinks_page_impl(
    repos: &Repositories,
    config: &AppConfig,
    chat_id: &ChatIdKind,
    lang_code: &LanguageCode,
    view: ShrinkView,
    date: NaiveDate,
    page: Page,
) -> anyhow::Result<ShrinksPage> {
    let (offset, query_limit) = page_bounds(config, page);
    let shrinks = repos.shrinks
        .get_shrinks_for_date(chat_id, date, offset, query_limit)
        .await?;
    Ok(render_page(&shrinks, config, lang_code, view))
}

/// The same page for a caller that holds the chat's own key rather than its Telegram id.
pub(crate) async fn shrinks_page_for_internal_chat(
    repos: &Repositories,
    config: &AppConfig,
    chat_id: InternalChatId,
    lang_code: &LanguageCode,
    view: ShrinkView,
    date: NaiveDate,
    page: Page,
) -> anyhow::Result<ShrinksPage> {
    let (offset, query_limit) = page_bounds(config, page);
    let shrinks = repos.shrinks
        .get_shrinks_for_internal_chat(chat_id, date, offset, query_limit)
        .await?;
    Ok(render_page(&shrinks, config, lang_code, view))
}

/// Where a page starts, and one row more than it holds — that extra row is how a full page is told
/// from the last one without a second query counting the rest.
fn page_bounds(config: &AppConfig, page: Page) -> (Offset, Limit) {
    (Offset::calculate(page, config.top_limit), config.top_limit + 1)
}

/// Renders what [`page_bounds`] fetched, reading the extra row as "there is more" and leaving it
/// out of the text.
fn render_page(
    shrinks: &[RecentShrink],
    config: &AppConfig,
    lang_code: &LanguageCode,
    view: ShrinkView,
) -> ShrinksPage {
    let has_more_pages = shrinks.len() > usize::from(config.top_limit);
    render_shrinks_page(shrinks, config, lang_code, view, has_more_pages)
}

/// `None` when no button would do anything, so callers never attach an empty or dead row.
///
/// A broadcast always gets the mention toggle.
pub(crate) fn build_shrink_keyboard(
    view: ShrinkView,
    date: NaiveDate,
    page: Page,
    has_more_pages: bool,
    adjacent: Option<AdjacentDates>,
    lang_code: &LanguageCode,
) -> Option<InlineKeyboardMarkup> {
    let callback = |date: NaiveDate, page: Page| ShrinkCallbackData { view, date, page }.to_data_string();

    let mut user_row = Vec::new();
    if page > 0 {
        user_row.push(InlineKeyboardButton::callback("⬅️", callback(date, page - 1)));
    }
    if has_more_pages {
        user_row.push(InlineKeyboardButton::callback("➡️", callback(date, page + 1)));
    }

    let day_row = adjacent.map(|AdjacentDates { older, newer }| {
        let mut row = Vec::new();
        if let Some(d) = older {
            row.push(InlineKeyboardButton::callback(format!("⬅️ {}", d.format("%d %b")), callback(d, Page::first())));
        }
        if let Some(d) = newer {
            row.push(InlineKeyboardButton::callback(format!("{} ➡️", d.format("%d %b")), callback(d, Page::first())));
        }
        row
    }).unwrap_or_default();

    let mentions_row = match view {
        ShrinkView::Broadcast => vec![InlineKeyboardButton::callback(
            t!("commands.shrink.mentions.button", locale = lang_code),
            MentionsCallbackData::ToggleHere.to_data_string())],
        ShrinkView::Recent => Vec::new(),
    };

    let rows: Vec<_> = [user_row, day_row, mentions_row].into_iter().filter(|row| !row.is_empty()).collect();
    (!rows.is_empty()).then(|| InlineKeyboardMarkup::new(rows))
}

/// Opens on the most recent date that has shrinks.
pub(crate) async fn recent_shrinks_impl(
    repos: &Repositories,
    from_refs: FromRefs<'_>,
    config: &AppConfig,
    lang_code: &LanguageCode,
) -> anyhow::Result<(ShrinksPage, Option<InlineKeyboardMarkup>)> {
    let chat_id = from_refs.1.kind();
    let Some(date) = repos.shrinks.get_latest_shrink_date(&chat_id).await? else {
        let lines = t!("commands.shrink.empty", locale = lang_code).into_owned();
        return Ok((ShrinksPage { lines, has_more_pages: false }, None));
    };

    let page = shrinks_page_impl(repos, config, &chat_id, lang_code, ShrinkView::Recent, date, Page::first()).await?;
    let adjacent = repos.shrinks.get_adjacent_shrink_dates(&chat_id, date).await?;
    let keyboard = build_shrink_keyboard(ShrinkView::Recent, date, Page::first(), page.has_more_pages,
                                         Some(adjacent), lang_code);
    Ok((page, keyboard))
}

pub fn callback_filter(query: CallbackQuery) -> bool {
    ShrinkCallbackData::check_prefix(query)
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = ?crate::handlers::cq_chat_id(&q), uid = q.from.id.0, lang_code = tracing::field::Empty))]
pub async fn shrink_callback_handler(
    bot: ThrottledBot,
    q: CallbackQuery,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { repos, config, self_destruction, lang_resolver } = deps;
    let lang_code = lang_resolver.execute().await;
    let edit_msg_req_params = callbacks::get_params_for_message_edit(&q)?;
    if !config.regular_shrink.enabled() {
        return answer_callback_feature_disabled(bot, &q, edit_msg_req_params, lang_code,
            config.edit_flood_wait_budget).await
    }

    let data = ShrinkCallbackData::parse(&q).map_err(|e| anyhow!(e))?;
    let chat_id: ChatIdKind = edit_msg_req_params.clone().into();
    let page = shrinks_page_impl(&repos, &config, &chat_id, &lang_code, data.view, data.date, data.page).await?;

    let adjacent = match data.view {
        ShrinkView::Recent => Some(repos.shrinks.get_adjacent_shrink_dates(&chat_id, data.date).await?),
        ShrinkView::Broadcast => None,
    };
    let keyboard = build_shrink_keyboard(data.view, data.date, data.page, page.has_more_pages, adjacent, &lang_code)
        .unwrap_or_default(); // an explicit empty markup clears any now-dead buttons already on the message

    let char_count = CharCount::of(&page.lines);
    let turn = self_destruction.extend_page(&q, &chat_id, MessageGroup::Report, char_count).await;
    if turn == PageTurn::TooLate {
        return send_error_callback_answer(bot, q, "self_destruction.too_late").await
    }
    callbacks::answer_and_edit_page(&bot, config.edit_flood_wait_budget, &q, &edit_msg_req_params, page.lines, keyboard)
        .await?;
    Ok(())
}

#[cfg(test)]
mod test {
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
}
